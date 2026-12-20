//! Sound from a file, for tests: WAV with one channel at 16 kHz, 16 bit whole numbers or 32 bit floats.

use std::io;
use std::path::Path;

use crate::program::{RATE, Sound};

pub fn read(path: &Path) -> io::Result<Sound> {
    parse(&std::fs::read(path)?).ok_or_else(|| io::Error::other("no WAV file with one channel at 16 kHz"))
}

fn parse(file: &[u8]) -> Option<Sound> {
    let rest = file.strip_prefix(b"RIFF")?.get(4..)?.strip_prefix(b"WAVE")?;
    let (mut rest, mut kind) = (rest, None);
    loop {
        let (head, after) = rest.split_first_chunk::<8>()?;
        let size = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
        let body = &after[..size.min(after.len())];
        match &head[..4] {
            b"fmt " => {
                let number = |at: usize| Some(u16::from_le_bytes(body.get(at..at + 2)?.try_into().ok()?));
                let rate = u32::from_le_bytes(body.get(4..8)?.try_into().ok()?);
                // 0xFFFE says that the kind stands further behind.
                let sort = if number(0)? == 0xFFFE { number(24)? } else { number(0)? };
                if number(2)? != 1 || rate as usize != RATE {
                    return None;
                }
                kind = Some((sort, number(14)?));
            }
            b"data" => {
                return match kind? {
                    (1, 16) => Some(body.as_chunks().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect::<Vec<_>>().into()),
                    (3, 32) => Some(body.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect::<Vec<_>>().into()),
                    _ => None,
                };
            }
            _ => {}
        }
        // A part with an odd size has one byte behind it.
        rest = after.get(size + size % 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_one_kind_is_read() {
        let file = |sort: u16, channels: u16, rate: u32, bits: u16, data: &[u8]| {
            let mut f = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
            f.extend([sort.to_le_bytes(), channels.to_le_bytes()].concat());
            f.extend([rate.to_le_bytes(), [0; 4]].concat());
            f.extend([[0, 0], bits.to_le_bytes()].concat());
            f.extend(b"data");
            f.extend((data.len() as u32).to_le_bytes());
            f.extend(data);
            f
        };
        assert_eq!(**parse(&file(1, 1, 16000, 16, &[0, 0, 0, 0x40, 0, 0x80])).unwrap(), [0.0, 0.5, -1.0]);
        assert_eq!(**parse(&file(3, 1, 16000, 32, &0.25f32.to_le_bytes())).unwrap(), [0.25]);
        for wrong in [file(1, 2, 16000, 16, &[0; 4]), file(1, 1, 44100, 16, &[0; 4]), file(1, 1, 16000, 8, &[0; 4]), b"RIFF".to_vec(), vec![]] {
            assert!(parse(&wrong).is_none());
        }
        let good = file(1, 1, 16000, 16, &[0; 4]);
        for end in 0..good.len() {
            let _ = parse(&good[..end]);
        }
    }
}
