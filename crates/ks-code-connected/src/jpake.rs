//! J-PAKE (RFC 8236) with Schnorr proofs (RFC 8235) over ristretto255 (RFC 9496): two sides that typed the
//! same PIN get the same strong key, and somebody who takes part without it learns from each run only
//! whether one guess was right.
//!
//! Written by hand: there is no audited J-PAKE for Rust. The group itself is `curve25519-dalek`'s. **Not for
//! a release before somebody else has reviewed it** (`specs/connected-computers-review.md`).
//!
//! What differs from the RFCs, which leave these open:
//! - Each value that is hashed has its length before it (4 bytes, the highest first; RFC 8235, 2.3).
//! - A proof also covers [`LABEL`] and the TLS session (`OtherInfo`), so it is worth nothing in another one.
//! - The confirmation (RFC 8236, 5, `KC_1_U`) also covers the second round and the session.
//! - ristretto255 has prime order, and its decoding refuses everything that is no element, so there is no
//!   cofactor to look at. The neutral element is refused wherever one comes from outside.
//!
//! What is secret is wiped after use. `ring` has no way to wipe its hashes and keys, so they are written over
//! ([`over`]); copies that it or the compiler makes on the way stay until the stack is used again.

use curve25519_dalek::constants::RISTRETTO_BASEPOINT_POINT as G;
use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use ks_code_connected_wire::Bytes32;
use ring::{digest, hmac};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const LABEL: &[u8] = b"karya-connected jpake 1";

/// The other side sent something that an honest one never sends. The run is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cheated;

/// Random bytes for one secret number.
pub type Random<'a> = &'a mut dyn FnMut(&mut [u8; 64]);

/// That its sender knows the secret number behind a point (RFC 8235, 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    v: Bytes32,
    r: Bytes32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round1 {
    g1: Bytes32,
    g2: Bytes32,
    p1: Proof,
    p2: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round2 {
    a: Bytes32,
    p: Proof,
}

/// Who takes part, and where: the same on both sides, only `me` and `other` the other way round.
#[derive(Clone)]
pub struct Place {
    pub me: Vec<u8>,
    pub other: Vec<u8>,
    /// Keying material of the TLS session that carries this.
    pub session: [u8; 32],
}

/// One side before it has heard anything.
pub struct First {
    place: Place,
    s: Zeroizing<Scalar>,
    x2: Zeroizing<Scalar>,
    g1: RistrettoPoint,
    g2: RistrettoPoint,
}

/// One side after the first round.
pub struct Second {
    place: Place,
    x2: Zeroizing<Scalar>,
    x2s: Zeroizing<Scalar>,
    mine: [RistrettoPoint; 3],
    theirs: [RistrettoPoint; 2],
}

/// What each side sends to show that it has the same key.
pub struct Confirmations {
    pub mine: Bytes32,
    key: Zeroizing<[u8; 32]>,
    theirs: Vec<u8>,
}

impl Confirmations {
    /// In constant time. `false`: another PIN, or somebody in between.
    pub fn is_theirs(&self, received: &Bytes32) -> bool {
        let mut key = hmac::Key::new(hmac::HMAC_SHA256, &*self.key);
        let right = hmac::verify(&key, &self.theirs, &received.0).is_ok();
        over(&mut key, hmac::Key::new(hmac::HMAC_SHA256, &[]));
        right
    }
}

impl First {
    pub fn new(pin: &str, place: Place, random: Random<'_>) -> Result<(First, Round1), Cheated> {
        // Somebody who sends back what was sent to them would otherwise be a side of their own.
        if place.me == place.other {
            return Err(Cheated);
        }
        let s = Zeroizing::new(number(&[LABEL, b"pin", pin.as_bytes()]));
        let (x1, x2) = (secret(random), secret(random));
        if *s == Scalar::ZERO {
            return Err(Cheated);
        }
        let (g1, g2) = (RistrettoPoint::mul_base(&x1), RistrettoPoint::mul_base(&x2));
        let round = Round1 { g1: write(&g1), g2: write(&g2), p1: prove(&G, &x1, &g1, &place, random), p2: prove(&G, &x2, &g2, &place, random) };
        Ok((First { place, s, x2, g1, g2 }, round))
    }

    /// Checks the other side's first round and makes this one's second.
    pub fn hear(self, theirs: &Round1, random: Random<'_>) -> Result<(Second, Round2), Cheated> {
        let (g3, g4) = (read(&theirs.g1)?, read(&theirs.g2)?);
        verify(&G, &g3, &theirs.p1, &self.place)?;
        verify(&G, &g4, &theirs.p2, &self.place)?;
        let base = not_neutral(self.g1 + g3 + g4)?;
        let x2s = Zeroizing::new(*self.x2 * *self.s);
        let a = base * *x2s;
        let round = Round2 { a: write(&a), p: prove(&base, &x2s, &a, &self.place, random) };
        Ok((Second { place: self.place, x2: self.x2, x2s, mine: [self.g1, self.g2, a], theirs: [g3, g4] }, round))
    }
}

impl Second {
    /// Checks the other side's second round. Whether it had the same PIN only its confirmation tells.
    pub fn hear(self, theirs: &Round2) -> Result<Confirmations, Cheated> {
        let ([g1, g2, a], [g3, g4]) = (self.mine, self.theirs);
        let b = read(&theirs.a)?;
        verify(&not_neutral(g1 + g2 + g3)?, &b, &theirs.p, &self.place)?;
        let shared = not_neutral((b - g4 * *self.x2s) * *self.x2)?;
        let bytes = Zeroizing::new(shared.compress().to_bytes());
        // HKDF (RFC 5869) with the label as salt and one block of output.
        let key = mac(&*mac(LABEL, &*bytes), b"JPAKE_KC\x01");
        let Place { me, other, session } = &self.place;
        let text = |from: &[u8], to: &[u8], own: [&RistrettoPoint; 2], their: [&RistrettoPoint; 2], second: [&RistrettoPoint; 2]| {
            let points: Vec<[u8; 32]> = own.into_iter().chain(their).chain(second).map(|p| p.compress().to_bytes()).collect();
            let mut parts: Vec<&[u8]> = vec![b"KC_1_U", from, to];
            parts.extend(points.iter().map(|p| &p[..]));
            parts.push(session);
            joined(&parts)
        };
        let mine = text(me, other, [&g1, &g2], [&g3, &g4], [&a, &b]);
        let theirs = text(other, me, [&g3, &g4], [&g1, &g2], [&b, &a]);
        let mine = Bytes32(*mac(&*key, &mine));
        Ok(Confirmations { mine, key, theirs })
    }
}

fn write(point: &RistrettoPoint) -> Bytes32 {
    Bytes32(point.compress().to_bytes())
}

fn read(bytes: &Bytes32) -> Result<RistrettoPoint, Cheated> {
    CompressedRistretto(bytes.0).decompress().ok_or(Cheated).and_then(not_neutral)
}

fn not_neutral(point: RistrettoPoint) -> Result<RistrettoPoint, Cheated> {
    if point.is_identity() { Err(Cheated) } else { Ok(point) }
}

/// A secret number from 1 to the order of the group less 1. 512 bits leave no bias that matters.
fn secret(random: Random<'_>) -> Zeroizing<Scalar> {
    loop {
        let mut bytes = Zeroizing::new([0; 64]);
        random(&mut bytes);
        let number = Zeroizing::new(Scalar::from_bytes_mod_order_wide(&bytes));
        if *number != Scalar::ZERO {
            return number;
        }
    }
}

/// The parts one after the other, each with its length before it, so that no border can move.
fn joined(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend(u32::try_from(part.len()).expect("parts are short").to_be_bytes());
        out.extend(*part);
    }
    out
}

/// SHA-512 over the parts, as a number.
fn number(parts: &[&[u8]]) -> Scalar {
    let text = Zeroizing::new(joined(parts));
    let mut hash = digest::digest(&digest::SHA512, &text);
    let bytes = Zeroizing::new(<[u8; 64]>::try_from(hash.as_ref()).expect("SHA-512 has 64 bytes"));
    over(&mut hash, digest::digest(&digest::SHA512, &[]));
    Scalar::from_bytes_mod_order_wide(&bytes)
}

/// HMAC-SHA256.
fn mac(key: &[u8], text: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut tag = hmac::sign(&key, text);
    let bytes = Zeroizing::new(tag.as_ref().try_into().expect("SHA-256 has 32 bytes"));
    over(&mut key, hmac::Key::new(hmac::HMAC_SHA256, &[]));
    let blank = hmac::sign(&key, &[]);
    over(&mut tag, blank);
    bytes
}

/// Puts something harmless in the place of a secret, also when nobody reads it afterwards.
fn over<T>(secret: &mut T, harmless: T) {
    *secret = harmless;
    std::hint::black_box(secret);
}

fn challenge(base: &RistrettoPoint, v: &Bytes32, point: &RistrettoPoint, prover: &[u8], session: &[u8; 32]) -> Scalar {
    number(&[&write(base).0, &v.0, &write(point).0, prover, LABEL, session])
}

fn prove(base: &RistrettoPoint, x: &Scalar, point: &RistrettoPoint, place: &Place, random: Random<'_>) -> Proof {
    let once = secret(random);
    let v = write(&(base * *once));
    let c = challenge(base, &v, point, &place.me, &place.session);
    Proof { v, r: Bytes32((*once - c * x).to_bytes()) }
}

/// Always as the other side's: what this side sent itself does not pass.
fn verify(base: &RistrettoPoint, point: &RistrettoPoint, proof: &Proof, place: &Place) -> Result<(), Cheated> {
    let r = Option::<Scalar>::from(Scalar::from_canonical_bytes(proof.r.0)).ok_or(Cheated)?;
    let v = CompressedRistretto(proof.v.0).decompress().ok_or(Cheated)?;
    let c = challenge(base, &proof.v, point, &place.other, &place.session);
    if base * r + point * c == v { Ok(()) } else { Err(Cheated) }
}

#[cfg(test)]
#[path = "jpake_test.rs"]
mod tests;
