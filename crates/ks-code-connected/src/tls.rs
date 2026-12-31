//! TLS 1.3 between two computers that know each other by their Ed25519 keys. The keys stand there as they
//! are (RFC 7250): no certificate, name, date or authority, so there is nothing else to check and no clock
//! that has to be right. Both sides always show a key and prove that they have it.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ks_code_connected_wire::{Bytes32, Secret, hex, unhex};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, Resumption};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage};
use rustls::sign::CertifiedKey;
use rustls::{AlertDescription, CertificateError, ClientConfig, ClientConnection, Connection, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, ServerConnection, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use crate::frame::{Joiner, frames};

/// What stands before the 32 bytes of an Ed25519 key in its `SubjectPublicKeyInfo` (RFC 8410).
const BEFORE_KEY: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
/// What a connection is for (ALPN). One of these, or there is no connection.
const FOR_LINK_2: &[u8] = b"karya-link-2";
const FOR_LINK: &[u8] = b"karya-link";
const FOR_PAIRING: &[u8] = b"karya-pair";
/// What somebody who is not known yet may send, TLS included.
const UNKNOWN_BYTES: usize = 64 << 10;
/// One message before both sides are known to each other.
const SMALL: usize = 4 << 10;
/// On Windows, `shutdown` alone does not reliably wake a blocked `recv`/`send` on a cloned handle, so
/// blocking waits slice into short intervals and check [`Stopper`].
#[cfg(windows)]
const SLICE: Duration = Duration::from_millis(50);

/// Cancels a blocking [`Session`] read/write from another thread (notably on Windows, where `shutdown`
/// alone may not wake a cloned handle).
pub struct Stopper {
    stop: Arc<AtomicBool>,
    socket: TcpStream,
}

impl Stopper {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

static ED25519: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[webpki::ring::ED25519],
    mapping: &[(SignatureScheme::ED25519, &[webpki::ring::ED25519])],
};

/// Random bytes from the system.
pub fn random<const N: usize>() -> Zeroizing<[u8; N]> {
    let mut bytes = Zeroizing::new([0; N]);
    // Without random numbers nothing here is safe, so the program ends.
    SystemRandom::new().fill(&mut *bytes).expect("the system gives random numbers");
    bytes
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Link,
    Link2,
    Pairing,
}

/// Says whether a key may come in now.
pub type Door = Arc<dyn Fn(&Bytes32) -> bool + Send + Sync>;

/// This computer's own key.
pub struct Own {
    pub key: Bytes32,
    certified: Arc<CertifiedKey>,
    provider: Arc<CryptoProvider>,
}

impl Own {
    /// A new private key, to be kept by the app.
    pub fn generate() -> Secret {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("the system gives random numbers");
        Secret::new(hex(pkcs8.as_ref()))
    }

    pub fn read(secret: &Secret) -> Option<Own> {
        let pkcs8 = Zeroizing::new(unhex(secret.reveal())?);
        // This also checks that the public half belongs to the private one.
        let key = Bytes32(Ed25519KeyPair::from_pkcs8(&pkcs8).ok()?.public_key().as_ref().try_into().ok()?);
        let signs = rustls::crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(&pkcs8[..])).ok()?;
        let shown = CertificateDer::from([&BEFORE_KEY[..], &key.0].concat());
        let provider = CryptoProvider { signature_verification_algorithms: ED25519, ..rustls::crypto::ring::default_provider() };
        Some(Own { key, certified: Arc::new(CertifiedKey::new(vec![shown], signs)), provider: Arc::new(provider) })
    }

    /// For the side that listens. `door` is asked for every key, before anything else is read from it.
    pub fn listening(&self, door: Door) -> Arc<ServerConfig> {
        let mut config = ServerConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("ring has TLS 1.3")
            .with_client_cert_verifier(Arc::new(Keys(door)))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(self.certified.clone())));
        config.alpn_protocols = vec![FOR_LINK_2.into(), FOR_LINK.into(), FOR_PAIRING.into()];
        config.session_storage = Arc::new(NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        config.max_early_data_size = 0;
        Arc::new(config)
    }

    /// For the side that connects. `door` says which key has to be there.
    fn connecting(&self, purpose: Purpose, door: Door) -> Arc<ClientConfig> {
        let mut config = ClientConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("ring has TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Keys(door)))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(self.certified.clone())));
        config.alpn_protocols = match purpose {
            Purpose::Link2 => vec![FOR_LINK_2.into(), FOR_LINK.into()],
            Purpose::Link => vec![FOR_LINK.into()],
            Purpose::Pairing => vec![FOR_PAIRING.into()],
        };
        config.resumption = Resumption::disabled();
        config.enable_early_data = false;
        config.enable_sni = false;
        Arc::new(config)
    }
}

/// The only check there is: the key itself. That the other side has the private half, TLS shows with the
/// signature, which is checked below with this key.
struct Keys(Door);

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys")
    }
}

impl Keys {
    fn look(&self, shown: &CertificateDer<'_>, more: &[CertificateDer<'_>]) -> Result<(), Error> {
        let key = key_of(shown).filter(|_| more.is_empty()).ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if (self.0)(&key) { Ok(()) } else { Err(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)) }
    }
}

/// Only Ed25519, and only written in its one way.
fn key_of(shown: &CertificateDer<'_>) -> Option<Bytes32> {
    shown.strip_prefix(&BEFORE_KEY)?.try_into().ok().map(Bytes32)
}

fn signed(message: &[u8], shown: &CertificateDer<'_>, signature: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
    verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(shown.as_ref()), signature, &ED25519)
}

fn no_tls12() -> Result<HandshakeSignatureValid, Error> {
    Err(Error::General("only TLS 1.3".into()))
}

impl ServerCertVerifier for Keys {
    fn verify_server_cert(&self, shown: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        self.look(shown, more).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }

    fn verify_tls13_signature(&self, message: &[u8], shown: &CertificateDer<'_>, signature: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        signed(message, shown, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ED25519.supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Keys {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(&self, shown: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
        self.look(shown, more).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        no_tls12()
    }

    fn verify_tls13_signature(&self, message: &[u8], shown: &CertificateDer<'_>, signature: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        signed(message, shown, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ED25519.supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Addresses of networks of one's own (excluding Tailscale ranges, which are gated by their own switch).
/// The keys protect; this only keeps a mistyped address, or a port that a router let through, from reaching further.
pub fn is_private(address: IpAddr) -> bool {
    crate::ways::is_private_non_tailscale(address)
}

/// A connection that has an end in time and in bytes, however slowly the other side sends.
struct Timed {
    stream: TcpStream,
    until: Instant,
    left: usize,
    stop: Arc<AtomicBool>,
    nonblocking: bool,
}

impl Timed {
    fn new(stream: TcpStream, until: Instant, left: usize) -> Timed {
        Timed { stream, until, left, stop: Arc::new(AtomicBool::new(false)), nonblocking: false }
    }

    fn stopped(&self) -> io::Result<()> {
        if self.stop.load(Ordering::SeqCst) {
            Err(io::ErrorKind::ConnectionAborted.into())
        } else {
            Ok(())
        }
    }

    fn rest(&self) -> io::Result<Option<Duration>> {
        self.stopped()?;
        match self.until.checked_duration_since(Instant::now()) {
            Some(rest) if !rest.is_zero() => Ok(Some(rest)),
            _ => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stopped()?;
        if self.left == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too much before it is known"));
        }
        let most = buffer.len().min(self.left);
        #[cfg(windows)]
        let n = if self.nonblocking {
            self.rest()?;
            self.stream.read(&mut buffer[..most])?
        } else {
            loop {
                let slice = self.rest()?.map(|r| r.min(SLICE));
                self.stream.set_read_timeout(slice)?;
                match self.stream.read(&mut buffer[..most]) {
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                        self.rest()?;
                    }
                    other => break other?,
                }
            }
        };
        #[cfg(not(windows))]
        let n = {
            self.stream.set_read_timeout(self.rest()?)?;
            self.stream.read(&mut buffer[..most])?
        };
        self.left -= n;
        Ok(n)
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stopped()?;
        #[cfg(windows)]
        if !self.nonblocking {
            return loop {
                let slice = self.rest()?.map(|r| r.min(SLICE));
                self.stream.set_write_timeout(slice)?;
                match self.stream.write(bytes) {
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                        self.rest()?;
                    }
                    other => break other,
                }
            };
        }
        self.stream.set_write_timeout(self.rest()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// A connection from its first byte until it becomes a [link](crate::link) or ends: TLS is done, the other
/// side's key is known, and small messages go to and fro in turn.
pub struct Session {
    connection: Connection,
    socket: Timed,
    joiner: Joiner,
    pub other: Bytes32,
    pub purpose: Purpose,
}

impl Session {
    pub fn accept(stream: TcpStream, config: Arc<ServerConfig>, time: Duration) -> io::Result<Session> {
        let connection = ServerConnection::new(config).map_err(io::Error::other)?;
        Session::begin(stream, connection.into(), time)
    }

    pub fn connect(stream: TcpStream, own: &Own, purpose: Purpose, door: Door, time: Duration) -> io::Result<Session> {
        // Nobody sees or checks the name; rustls wants one.
        let name = ServerName::try_from("karya").expect("it is a name");
        let connection = ClientConnection::new(own.connecting(purpose, door), name).map_err(io::Error::other)?;
        Session::begin(stream, connection.into(), time)
    }

    fn begin(stream: TcpStream, mut connection: Connection, time: Duration) -> io::Result<Session> {
        stream.set_nodelay(true)?;
        let mut socket = Timed::new(stream, Instant::now() + time, UNKNOWN_BYTES);
        while connection.is_handshaking() {
            let done = connection.complete_io(&mut socket);
            if let Err(e) = done {
                leave(&socket.stream);
                return Err(e);
            }
            if done? == (0, 0) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        let strange = || io::Error::new(io::ErrorKind::InvalidData, "no key or no purpose");
        let other = connection.peer_certificates().and_then(|c| key_of(c.first()?)).ok_or_else(strange)?;
        let purpose = match connection.alpn_protocol() {
            Some(FOR_LINK_2) => Purpose::Link2,
            Some(FOR_LINK) => Purpose::Link,
            Some(FOR_PAIRING) => Purpose::Pairing,
            _ => return Err(strange()),
        };
        Ok(Session { connection, socket, joiner: Joiner::default(), other, purpose })
    }

    /// 32 bytes that only the two ends of this session know (RFC 8446, 7.5).
    pub fn binding(&self) -> io::Result<[u8; 32]> {
        self.connection.export_keying_material([0; 32], b"EXPORTER-karya-connected-pairing-1", None).map_err(io::Error::other)
    }

    /// From now on there is this much time left.
    pub fn extend(&mut self, time: Duration) {
        self.socket.until = Instant::now() + time;
    }

    pub fn socket(&self) -> io::Result<TcpStream> {
        self.socket.stream.try_clone()
    }

    pub fn stopper(&self) -> io::Result<Stopper> {
        Ok(Stopper { stop: self.socket.stop.clone(), socket: self.socket.stream.try_clone()? })
    }

    pub fn send<T: Serialize>(&mut self, message: &T) -> io::Result<()> {
        // Pull any already-arrived TLS records (e.g. a fatal alert on Windows) into rustls before writing,
        // so writing into a closing socket does not lose the alert to WSAECONNABORTED.
        if self.socket.stream.set_nonblocking(true).is_ok() {
            self.socket.nonblocking = true;
            let _ = self.connection.read_tls(&mut self.socket);
            self.socket.nonblocking = false;
            let _ = self.socket.stream.set_nonblocking(false);
        }
        // Large enough from the beginning, so that no piece is left behind.
        let mut json = Zeroizing::new(Vec::with_capacity(SMALL));
        serde_json::to_writer(&mut *json, message)?;
        for frame in frames(&json) {
            self.connection.writer().write_all(&Zeroizing::new(frame))?;
        }
        while self.connection.wants_write() {
            self.connection.write_tls(&mut self.socket)?;
        }
        Ok(())
    }

    pub fn receive<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        read(&self.receive_bytes()?)
    }

    /// What has come already; none when there is nothing yet.
    pub fn receive_now<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        self.socket.stream.set_nonblocking(true)?;
        self.socket.nonblocking = true;
        let come = self.receive();
        self.socket.nonblocking = false;
        let _ = self.socket.stream.set_nonblocking(false);
        match come {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            come => come.map(Some),
        }
    }

    pub fn receive_bytes(&mut self) -> io::Result<Zeroizing<Vec<u8>>> {
        loop {
            let message = self.joiner.next(SMALL).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if let Some(message) = message {
                return Ok(Zeroizing::new(message));
            }
            let mut bytes = Zeroizing::new([0; SMALL]);
            match self.connection.reader().read(&mut *bytes) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.joiner.add(&bytes[..n]),
                // TLS has nothing more ready: first process any records pulled in before a send.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let state = self.connection.process_new_packets().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    if state.plaintext_bytes_to_read() > 0 {
                        continue;
                    }
                    if self.connection.read_tls(&mut self.socket)? == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    self.connection.process_new_packets().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Ends it so that the other side still reads the last message.
    pub fn close(mut self) {
        if self.socket.stop.load(Ordering::SeqCst) {
            return;
        }
        self.connection.send_close_notify();
        let _ = self.connection.write_tls(&mut self.socket);
        leave(&self.socket.stream);
    }

    pub(crate) fn into_parts(self) -> (Connection, TcpStream, Joiner) {
        (self.connection, self.socket.stream, self.joiner)
    }
}

pub fn read<T: DeserializeOwned>(json: &[u8]) -> io::Result<T> {
    serde_json::from_slice(json).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a message makes no sense"))
}

/// A socket that is closed with something unread in it throws away what the other side has not read yet, and
/// with that the reason. So this one waits a moment for the other side to go.
fn leave(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let mut socket = Timed::new(match stream.try_clone() { Ok(s) => s, Err(_) => return }, Instant::now() + Duration::from_secs(1), UNKNOWN_BYTES);
    let mut bytes = [0; 4096];
    while matches!(socket.read(&mut bytes), Ok(1..)) {}
}

/// What TLS says was wrong, when it was about a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTrouble {
    /// The other side has another key than the one that has to be there.
    Other,
    /// The other side does not take this computer's key.
    NotTaken,
}

pub fn key_trouble(error: &io::Error) -> Option<KeyTrouble> {
    match error.get_ref()?.downcast_ref::<Error>()? {
        Error::InvalidCertificate(_) => Some(KeyTrouble::Other),
        Error::AlertReceived(AlertDescription::AccessDenied) => Some(KeyTrouble::NotTaken),
        _ => None,
    }
}

#[cfg(test)]
#[path = "tls_test.rs"]
mod tests;
