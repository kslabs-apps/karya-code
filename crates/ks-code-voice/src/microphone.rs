//! The computer's microphone, through the plain C functions of each system. Both give one channel at 16 kHz by
//! themselves. This belongs to the program and not to the library, so that the app never links to it.

#[cfg(target_os = "macos")]
#[path = "microphone/mac.rs"]
mod system;
#[cfg(windows)]
#[path = "microphone/windows.rs"]
mod system;

pub use system::System;

/// Samples in one piece: a twentieth of a second.
const PIECE: usize = ks_code_voice::program::RATE / 20;
const PIECES: usize = 4;
