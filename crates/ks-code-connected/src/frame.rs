//! Where a message begins and ends: 4 bytes, the highest first, then so many bytes. The top bit says that
//! the message goes on in the next frame. A message of no bytes is a sign of life and is given to nobody.

use ks_code_connected_wire::Invalid;
use zeroize::Zeroize;

/// The most bytes in one frame.
pub const LARGEST_FRAME: usize = 1 << 20;
const MORE: u32 = 1 << 31;
const HEAD: usize = 4;

/// The frames of a message, each ready to be sent.
pub fn frames(message: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let count = message.len().div_ceil(LARGEST_FRAME).max(1);
    (0..count).map(move |n| {
        let part = &message[n * LARGEST_FRAME..message.len().min((n + 1) * LARGEST_FRAME)];
        let more = if n + 1 < count { MORE } else { 0 };
        let head = u32::try_from(part.len()).expect("a frame is small") | more;
        [&head.to_be_bytes()[..], part].concat()
    })
}

/// Puts messages together from bytes as they come. A token may be among them, so it wipes what it is done with.
#[derive(Default)]
pub struct Joiner {
    raw: Vec<u8>,
    /// How much of `raw` is done with.
    done: usize,
    message: Vec<u8>,
}

impl Drop for Joiner {
    fn drop(&mut self) {
        self.raw.zeroize();
        self.message.zeroize();
    }
}

impl Joiner {
    pub fn add(&mut self, bytes: &[u8]) {
        if self.done == self.raw.len() {
            self.raw.zeroize();
            self.done = 0;
        }
        self.raw.drain(..std::mem::take(&mut self.done));
        self.raw.extend_from_slice(bytes);
    }

    /// The next whole message; none until more bytes come. One that says it is larger than `limit` is an
    /// error before its bytes are here.
    pub fn next(&mut self, limit: usize) -> Result<Option<Vec<u8>>, Invalid> {
        loop {
            let rest = &self.raw[self.done..];
            let Some((head, rest)) = rest.split_first_chunk::<HEAD>() else { return Ok(None) };
            let head = u32::from_be_bytes(*head);
            let (more, length) = (head & MORE != 0, (head & !MORE) as usize);
            if length > LARGEST_FRAME || self.message.len() + length > limit {
                return Err(Invalid("a message is too large"));
            }
            // Otherwise frames of nothing could go on for ever.
            if more && length == 0 {
                return Err(Invalid("an empty part"));
            }
            let Some(part) = rest.get(..length) else { return Ok(None) };
            self.message.extend_from_slice(part);
            self.done += HEAD + length;
            if !more && !self.message.is_empty() {
                return Ok(Some(std::mem::take(&mut self.message)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(joiner: &mut Joiner, limit: usize) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| joiner.next(limit).unwrap()).collect()
    }

    #[test]
    fn messages_come_out_as_they_went_in_whatever_the_pieces() {
        let messages = [vec![1], vec![2; 10], vec![3; 70_000], vec![4; LARGEST_FRAME], vec![5; LARGEST_FRAME * 2 + 1]];
        let bytes: Vec<u8> = messages.iter().flat_map(|m| frames(m).chain(frames(&[]))).flatten().collect();
        for piece in [1021, 65_536, bytes.len()] {
            let (mut joiner, mut out) = (Joiner::default(), Vec::new());
            for part in bytes.chunks(piece) {
                joiner.add(part);
                out.extend(all(&mut joiner, LARGEST_FRAME * 3));
            }
            assert!(out == messages, "{piece}");
        }
        let (mut joiner, mut out) = (Joiner::default(), Vec::new());
        for byte in frames(b"one").chain(frames(b"two")).flatten() {
            joiner.add(&[byte]);
            out.extend(all(&mut joiner, 3));
        }
        assert_eq!(out, [b"one", b"two"]);
    }

    #[test]
    fn what_is_too_large_is_refused_by_its_head_alone() {
        let refused = |bytes: &[u8], limit| {
            let mut joiner = Joiner::default();
            joiner.add(bytes);
            joiner.next(limit).is_err()
        };
        assert!(refused(&11u32.to_be_bytes(), 10));
        assert!(!refused(&10u32.to_be_bytes(), 10));
        assert!(refused(&(LARGEST_FRAME as u32 + 1).to_be_bytes(), usize::MAX));
        assert!(refused(&u32::MAX.to_be_bytes(), usize::MAX));
        assert!(refused(&MORE.to_be_bytes(), 10), "an empty part");
        let part = |n: u32| [&(n | MORE).to_be_bytes()[..], &vec![0; n as usize]].concat();
        assert!(refused(&[part(6), part(6)].concat(), 10), "parts together");
    }

    #[test]
    fn signs_of_life_take_no_room() {
        let mut joiner = Joiner::default();
        for _ in 0..1000 {
            joiner.add(&[0; 400]);
            assert_eq!(joiner.next(10), Ok(None));
        }
        assert!(joiner.raw.len() <= 400);
    }
}
