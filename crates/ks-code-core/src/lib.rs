//! The core of Karya Code, with no user interface in it: the thread ledger, the context compiler,
//! the provider interface and the text boundaries. Nothing here knows about `gpui`, so the window
//! can be replaced without it. Nothing here opens a network connection or reads a key. Only `link`
//! has `unsafe`, for OS peer-verification and named-pipe calls that `std` does not offer.
#![deny(unsafe_code)]

pub mod agent_gate;
pub mod attention;
pub mod chain;
pub mod compact;
pub mod connected;
pub mod context;
pub mod context_view;
pub mod deleted_store;
pub mod diff;
pub mod door;
pub mod edit;
pub mod fallback;
pub mod files;
mod git;
pub mod helpers_store;
pub mod html_to_md;
pub mod journal;
pub mod journal_entry;
pub mod ledger;
pub mod link;
pub mod loop_guard;
pub mod lookup;
pub mod mail;
pub mod mcp;
pub mod memory;
pub mod next_message;
pub mod offline_ledger;
pub mod peer_review;
pub mod pictures;
pub mod projects_store;
pub mod provider;
pub mod rules;
pub mod slash;
mod spec_file;
pub mod swarm;
pub mod text;
pub mod tool_summary;
pub mod tools;
pub mod turn;
pub mod ui_settle;
pub mod undo_store;
pub mod utilities;
pub mod workers;
pub mod workspaces;
