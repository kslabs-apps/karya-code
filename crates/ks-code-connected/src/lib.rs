//! `karya-connected`, the network program of Connected Computers (`specs/connected-computers.md`). It
//! listens or connects, pairs, knows the other computer by its key, and carries messages between the two
//! apps. It never has the ledger's key.
//!
//! [`jpake`] and [`pairing`]: how two computers come to know each other. [`tls`]: how they know each other
//! again. [`frame`]: where a message begins and ends. [`link`]: one connection. [`node`]: all of them.
#![forbid(unsafe_code)]

// A RUSTFLAGS in the environment takes the place of all `rustflags` in .cargo/config.toml, and nobody would see it.
#[cfg(all(target_arch = "x86_64", not(curve25519_dalek_backend = "serial")))]
compile_error!("curve25519-dalek 4.1.3 needs its serial backend here (RUSTSEC-2026-0620): add --cfg curve25519_dalek_backend=\"serial\" to RUSTFLAGS, or to the rustflags of this target in .cargo/config.toml");

pub mod around;
pub mod frame;
pub mod jpake;
pub mod link;
pub mod node;
pub mod pairing;
pub use ks_code_connected_wire::receipts;
pub mod tls;
pub mod ways;
