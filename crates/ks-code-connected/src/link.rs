//! One connection between two computers that know each other: whole messages in both directions at once.
//! A thread reads, another one writes; only the second puts anything on the wire, so TLS's records keep
//! their order.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

use ks_code_connected_wire::{LARGEST_MESSAGE, MOST_WAITING, Message, Trouble};
use rustls::Connection;

use crate::frame::frames_packed;
use crate::tls::Session;

enum Item {
    Message { number: u64, json: Vec<u8> },
    /// TLS itself has something to send.
    Flush,
}

/// What others have of a running link.
#[derive(Clone)]
pub struct Link {
    queue: Sender<Item>,
    waiting: Arc<AtomicUsize>,
    end: Arc<End>,
}

struct End {
    socket: TcpStream,
    over: AtomicBool,
    /// No lock, so that a link can be ended from anywhere.
    why: OnceLock<Trouble>,
}

impl End {
    /// The first reason counts.
    fn end(&self, why: Trouble) {
        let _ = self.why.set(why);
        self.over.store(true, Ordering::SeqCst);
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

impl Link {
    /// False: it is not sent, as there is no connection any more, or too much is waiting, which ends it.
    pub fn send(&self, number: u64, json: Vec<u8>) -> bool {
        if self.end.over.load(Ordering::SeqCst) {
            return false;
        }
        let size = json.len();
        if self.waiting.fetch_add(size, Ordering::SeqCst) + size > MOST_WAITING {
            self.end(Trouble::TooMuchWaiting);
            return false;
        }
        self.queue.send(Item::Message { number, json }).is_ok()
    }

    pub fn end(&self, why: Trouble) {
        self.end.end(why);
    }
}

/// What a link tells.
pub trait Hears: Send + Sync {
    fn got(&self, message: Message);
    fn sent(&self, number: u64, out: bool);
}

/// How often a link shows that it is there, and how long it waits for the other side to.
#[derive(Debug, Clone, Copy)]
pub struct Beat {
    pub every: Duration,
    pub gone: Duration,
}

/// A link that does not run yet, so that it can be made known first.
pub struct Ready {
    session: Session,
    queue: Receiver<Item>,
    link: Link,
    pack: bool,
}

impl Ready {
    pub fn new(session: Session) -> io::Result<Ready> {
        Ready::with_pack(session, false)
    }

    pub fn with_pack(session: Session, pack: bool) -> io::Result<Ready> {
        let (send, queue) = channel();
        let end = Arc::new(End { socket: session.socket()?, over: AtomicBool::new(false), why: OnceLock::new() });
        Ok(Ready { session, queue, link: Link { queue: send, waiting: Arc::default(), end }, pack })
    }

    pub fn link(&self) -> Link {
        self.link.clone()
    }

    /// Runs until the connection ends. The queue ends when the last [`Link`] of it is let go of, so `done` has
    /// to let go of the known one; what then still waits was not sent.
    pub fn run(self, beat: Beat, hears: &dyn Hears, done: impl FnOnce(Trouble)) {
        let Ready { session, queue, link, pack } = self;
        let (connection, socket, mut joiner) = session.into_parts();
        let Link { queue: flush, waiting, end } = link;
        let connection = Mutex::new(connection);
        thread::scope(|scope| {
            let (connection, end, waiting) = (&connection, &end, &waiting);
            let out = socket.try_clone();
            scope.spawn(move || {
                let trouble = match out {
                    Ok(out) => write_all(connection, out, &queue, beat, waiting, end, hears, pack),
                    Err(_) => Trouble::Lost,
                };
                end.end(trouble);
                for item in queue {
                    if let Item::Message { number, .. } = item {
                        hears.sent(number, false);
                    }
                }
            });
            let why = read_all(connection, socket, &mut joiner, beat, &flush, end, hears, pack);
            end.end(why);
            drop(flush);
            done(*end.why.get().unwrap_or(&why));
        });
    }
}

#[cfg(windows)]
fn write_interruptible(socket: &mut TcpStream, mut bytes: &[u8], limit: Duration, end: &End) -> io::Result<()> {
    let deadline = Instant::now() + limit;
    let slice = Duration::from_millis(50);
    while !bytes.is_empty() {
        if end.over.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let Some(rest) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        socket.set_write_timeout(Some(rest.min(slice)))?;
        match socket.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_all(connection: &Mutex<Connection>, mut socket: TcpStream, queue: &Receiver<Item>, beat: Beat, waiting: &AtomicUsize, end: &End, hears: &dyn Hears, pack: bool) -> Trouble {
    #[cfg(not(windows))]
    if socket.set_write_timeout(Some(beat.gone)).is_err() {
        return Trouble::Lost;
    }
    connection.lock().unwrap().set_buffer_limit(None);
    let mut put = |frame: &[u8]| -> io::Result<()> {
        let mut bytes = Vec::with_capacity(frame.len() + 1024);
        {
            let mut connection = connection.lock().unwrap();
            connection.writer().write_all(frame)?;
            while connection.wants_write() {
                connection.write_tls(&mut bytes)?;
            }
        }
        #[cfg(windows)]
        return write_interruptible(&mut socket, &bytes, beat.gone, end);
        #[cfg(not(windows))]
        socket.write_all(&bytes)
    };
    loop {
        let next = queue.recv_timeout(beat.every);
        if end.over.load(Ordering::SeqCst) {
            if let Ok(Item::Message { number, .. }) = next {
                hears.sent(number, false);
            }
            return Trouble::Lost;
        }
        let out = match next {
            Ok(Item::Message { number, json }) => {
                let out = frames_packed(&json, pack).try_for_each(|frame| put(&frame));
                waiting.fetch_sub(json.len(), Ordering::SeqCst);
                hears.sent(number, out.is_ok());
                out
            }
            Ok(Item::Flush) => put(&[]),
            Err(RecvTimeoutError::Timeout) => frames_packed(&[], false).try_for_each(|frame| put(&frame)),
            Err(RecvTimeoutError::Disconnected) => return Trouble::Lost,
        };
        if out.is_err() {
            return Trouble::Lost;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_all(connection: &Mutex<Connection>, mut socket: TcpStream, joiner: &mut crate::frame::Joiner, beat: Beat, flush: &Sender<Item>, end: &End, hears: &dyn Hears, pack: bool) -> Trouble {
    #[cfg(windows)]
    let (slice, mut deadline) = (Duration::from_millis(100).min(beat.gone), Instant::now() + beat.gone);
    #[cfg(windows)]
    if socket.set_read_timeout(Some(slice)).is_err() {
        return Trouble::Lost;
    }
    #[cfg(not(windows))]
    if socket.set_read_timeout(Some(beat.gone)).is_err() {
        return Trouble::Lost;
    }
    let mut bytes = vec![0; 64 << 10];
    let mut plain = vec![0; 64 << 10];
    // What came together with the last message of the greeting is in TLS's own memory already.
    let mut n = 0;
    loop {
        let mut rest = &bytes[..n];
        let mut over = false;
        loop {
            let mut connection = connection.lock().unwrap();
            if !rest.is_empty() {
                match connection.read_tls(&mut rest) {
                    // It said goodbye: TLS takes nothing more, whatever comes.
                    Ok(0) => over = true,
                    Ok(_) => {}
                    Err(_) => return Trouble::Broken,
                }
            }
            let Ok(state) = connection.process_new_packets() else { return Trouble::Broken };
            while state.plaintext_bytes_to_read() > 0 {
                match connection.reader().read(&mut plain) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => joiner.add(&plain[..n]),
                }
            }
            over |= state.peer_has_closed();
            if connection.wants_write() {
                let _ = flush.send(Item::Flush);
            }
            if over || rest.is_empty() {
                break;
            }
        }
        loop {
            match joiner.next_packed(LARGEST_MESSAGE, pack) {
                Ok(None) => break,
                Ok(Some(json)) => match Message::read(&json) {
                    Ok(_) if end.over.load(Ordering::SeqCst) => return Trouble::Lost,
                    Ok(message) => hears.got(message),
                    Err(_) => return Trouble::Broken,
                },
                Err(_) => return Trouble::Broken,
            }
        }
        if over {
            return Trouble::Lost;
        }
        #[cfg(windows)]
        {
            n = loop {
                if end.over.load(Ordering::SeqCst) {
                    return Trouble::Lost;
                }
                match socket.read(&mut bytes) {
                    Ok(0) => return Trouble::Lost,
                    Ok(n) => {
                        deadline = Instant::now() + beat.gone;
                        break n;
                    }
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                        if end.over.load(Ordering::SeqCst) || Instant::now() >= deadline {
                            return Trouble::Lost;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => break 0,
                    Err(_) => return Trouble::Lost,
                }
            };
        }
        #[cfg(not(windows))]
        {
            n = match socket.read(&mut bytes) {
                Ok(0) => return Trouble::Lost,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => 0,
                Err(_) => return Trouble::Lost,
            };
        }
    }
}

#[cfg(test)]
#[path = "link_test.rs"]
mod tests;
