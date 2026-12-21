//! The soft tone when listening begins and ends (1.3.0, CD-122), made here from two notes: no sound file. The
//! program plays it through the system's output, so the system's volume and its mute count as for any other sound.
//! The one at the start ends before the microphone opens, so it is never heard as speech.

/// Samples a second of the tone: every output takes it.
pub const RATE: u32 = 44_100;
/// The loudest it gets, of the whole range: about -20 dB, quieter than the system's own alerts.
const LOUDEST: f32 = 0.1;
/// Each note, in seconds; the second begins while the first fades.
const NOTE: f32 = 0.075;
const STEP: f32 = 0.06;
/// The rise at the start of a note, against a click.
const RISE: f32 = 0.006;
/// D5 and A5: a fifth, rising when it begins and falling when it ends.
const LOW: f32 = 587.33;
const HIGH: f32 = 880.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chime {
    Start,
    End,
}

impl Chime {
    /// One channel, [`RATE`] samples a second.
    pub fn sound(self) -> Vec<i16> {
        let notes = match self {
            Chime::Start => [LOW, HIGH],
            Chime::End => [HIGH, LOW],
        };
        let length = ((STEP + NOTE) * RATE as f32) as usize;
        let mut sound = vec![0f32; length];
        for (n, pitch) in notes.into_iter().enumerate() {
            let from = (n as f32 * STEP * RATE as f32) as usize;
            let samples = (NOTE * RATE as f32) as usize;
            for i in 0..samples.min(length - from) {
                let t = i as f32 / RATE as f32;
                // Up quickly, then down as a struck bell, to nothing at the note's end.
                let rise = (t / RISE).min(1.0);
                let fall = (1.0 - t / NOTE).max(0.0).powi(2);
                sound[from + i] += (std::f32::consts::TAU * pitch * t).sin() * rise * fall * LOUDEST;
            }
        }
        sound.into_iter().map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).collect()
    }

    /// How long it plays.
    pub fn length(self) -> std::time::Duration {
        std::time::Duration::from_secs_f32(self.sound().len() as f32 / RATE as f32)
    }
}

#[cfg(test)]
#[path = "chime_test.rs"]
mod tests;
