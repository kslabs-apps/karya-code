//! `karya-connected`, the network program of Connected Computers (`specs/connected-computers.md`). It
//! listens or connects, pairs, knows the other computer by its key, and carries messages between the two
//! apps. It never has the ledger's key.
#![forbid(unsafe_code)]

pub mod jpake;
