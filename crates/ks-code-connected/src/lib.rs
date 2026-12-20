//! `karya-connected`, the network program of Connected Computers (`specs/connected-computers.md`). It
//! listens or connects, pairs, knows the other computer by its key, and carries messages between the two
//! apps. It never has the ledger's key.
//!
//! [`jpake`] and [`pairing`]: how two computers come to know each other. [`tls`]: how they know each other
//! again. [`frame`]: where a message begins and ends. [`link`]: one connection. [`node`]: all of them.
#![forbid(unsafe_code)]

pub mod frame;
pub mod jpake;
pub mod link;
pub mod node;
pub mod pairing;
pub mod tls;
