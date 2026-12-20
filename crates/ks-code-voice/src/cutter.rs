//! Cuts what the microphone gives into parts at the pauses, so that text comes while the person still speaks and
//! silence never reaches the engine, which would make up words for it.

use zeroize::Zeroizing;

use crate::protocol::Why;

/// Samples in a second.
pub const RATE: usize = 16_000;
/// What the detector looks at in one step: 32 ms.
pub const FRAME: usize = 512;

const fn frames(ms: usize) -> usize {
    ms * RATE / 1000 / FRAME
}

const BEFORE: usize = frames(320);
const PAUSE: usize = frames(700);
/// The engine works on 30 s at a time.
const PART: usize = frames(28_000);
const SILENCE: usize = frames(30_000);
const ALL: usize = frames(300_000);

/// Speech begins above the first and goes on above the second.
const BEGINS: f32 = 0.5;
const STAYS: f32 = 0.35;

pub type Sound = Zeroizing<Vec<f32>>;

pub struct Cutter {
    /// Less than a frame.
    rest: Sound,
    part: Sound,
    speaking: bool,
    /// Frames without speech, up to now.
    quiet: usize,
    all: usize,
}

impl Default for Cutter {
    fn default() -> Cutter {
        // Room for the longest part from the start: a vector that grows leaves copies behind.
        Cutter { rest: Zeroizing::new(Vec::with_capacity(FRAME)), part: room(), speaking: false, quiet: 0, all: 0 }
    }
}

impl Cutter {
    /// Takes sound in and gives the parts that ended in it, and why listening has to end, if it does.
    pub fn push(&mut self, sound: &[f32], mut speech: impl FnMut(&[f32]) -> f32) -> (Vec<Sound>, Option<Why>) {
        let mut parts = Vec::new();
        let mut sound = sound;
        while !sound.is_empty() {
            let (now, later) = sound.split_at(sound.len().min(FRAME - self.rest.len()));
            self.rest.extend_from_slice(now);
            sound = later;
            if self.rest.len() < FRAME {
                break;
            }
            let likely = speech(&self.rest);
            self.part.extend_from_slice(&self.rest);
            self.rest.clear();
            self.all += 1;
            if likely >= if self.speaking { STAYS } else { BEGINS } {
                (self.speaking, self.quiet) = (true, 0);
            } else {
                self.quiet += 1;
            }
            if !self.speaking {
                // The beginning of a word is often too soft for the detector, so a little from before is kept.
                let over = self.part.len().saturating_sub(BEFORE * FRAME);
                self.part.drain(..over);
            } else if self.quiet >= PAUSE || self.part.len() >= PART * FRAME {
                parts.extend(self.take());
            }
            if self.all >= ALL || self.quiet >= SILENCE {
                parts.extend(self.take());
                return (parts, Some(if self.all >= ALL { Why::Limit } else { Why::Silence }));
            }
        }
        (parts, None)
    }

    /// The part that is not at its end yet; none when nobody spoke.
    pub fn take(&mut self) -> Option<Sound> {
        let part = std::mem::replace(&mut self.part, room());
        std::mem::take(&mut self.speaking).then_some(part)
    }
}

fn room() -> Sound {
    Zeroizing::new(Vec::with_capacity((PART + 1) * FRAME))
}
