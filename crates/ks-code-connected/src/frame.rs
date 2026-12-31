//! Where a message begins and ends: 4 bytes, the highest first, then so many bytes.
//! Bit 31 says that the message goes on in the next frame.
//! Bit 30 says that the frame is packed with raw deflate (only on `karya-link-2` when both sides agreed
//! `pack`, and only when larger than [`PACK_MIN`] and strictly smaller packed).
//! A message of no bytes is a sign of life and is given to nobody.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use ks_code_connected_wire::Invalid;
use zeroize::Zeroize;

/// The most bytes in one frame (unpacked).
pub const LARGEST_FRAME: usize = 1 << 20;
/// Frames larger than this are packed when `pack` is agreed and packing makes them smaller.
pub const PACK_MIN: usize = 16 << 10;
const MORE: u32 = 1 << 31;
const PACKED: u32 = 1 << 30;
const HEAD: usize = 4;

fn pack_raw(part: &[u8]) -> Option<Vec<u8>> {
    if part.len() <= PACK_MIN {
        return None;
    }
    let mut comp = Compress::new(Compression::fast(), false);
    let mut out = Vec::with_capacity(part.len());
    loop {
        if out.len() >= part.len() {
            return None; // not smaller packed
        }
        let before_in = comp.total_in() as usize;
        let status = comp.compress_vec(&part[before_in..], &mut out, FlushCompress::Finish).ok()?;
        match status {
            Status::StreamEnd => return (out.len() < part.len()).then_some(out),
            Status::Ok | Status::BufError => {
                if out.len() >= part.len() {
                    return None;
                }
                let room = part.len() - out.len();
                out.reserve(room.clamp(1, 16 << 10));
                if out.capacity() == out.len() {
                    return None;
                }
            }
        }
    }
}

/// Unpacks a raw deflate frame strictly bounded by `cap` bytes.
/// Rejects trailing bytes behind the deflate stream, truncated data, and expansion beyond `cap`.
fn unpack_raw(part: &[u8], cap: usize) -> Result<Vec<u8>, Invalid> {
    if part.is_empty() {
        return Err(Invalid("a packed frame is empty"));
    }
    let mut decomp = Decompress::new(false);
    let mut out = Vec::with_capacity(part.len().saturating_mul(2).min(cap).max(1024));
    let mut chunk = [0u8; 16 << 10];
    let mut probe = [0u8; 1];
    loop {
        let consumed = decomp.total_in() as usize;
        let remaining = cap - out.len();
        if remaining == 0 {
            // Strictly verify the stream ends cleanly right at `cap` without emitting even 1 more byte.
            let before_in = decomp.total_in();
            let before_out = decomp.total_out();
            let status = decomp.decompress(&part[consumed..], &mut probe, FlushDecompress::None).map_err(|_| Invalid("a packed frame is broken"))?;
            if decomp.total_out() > before_out {
                return Err(Invalid("a packed frame is too large"));
            }
            if status == Status::StreamEnd {
                if decomp.total_in() as usize != part.len() {
                    return Err(Invalid("trailing bytes after packed frame"));
                }
                return Ok(out);
            }
            if decomp.total_in() == before_in {
                return Err(Invalid("a packed frame is truncated"));
            }
            continue;
        }
        let max_out = remaining.min(chunk.len());
        let before_in = decomp.total_in();
        let before_out = decomp.total_out();
        let status = decomp.decompress(&part[consumed..], &mut chunk[..max_out], FlushDecompress::None).map_err(|_| Invalid("a packed frame is broken"))?;
        let produced = (decomp.total_out() - before_out) as usize;
        if produced > 0 {
            out.extend_from_slice(&chunk[..produced]);
        }
        match status {
            Status::StreamEnd => {
                if decomp.total_in() as usize != part.len() {
                    return Err(Invalid("trailing bytes after packed frame"));
                }
                return Ok(out);
            }
            Status::Ok | Status::BufError => {
                if decomp.total_in() == before_in && produced == 0 {
                    return Err(Invalid("a packed frame is truncated"));
                }
            }
        }
    }
}

/// The unpacked frames of a message, each ready to be sent. Used for greetings, pairing and v1 links.
pub fn frames(message: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    frames_packed(message, false)
}

/// The frames of a message, optionally raw-deflate packing frames larger than [`PACK_MIN`] when smaller.
pub fn frames_packed(message: &[u8], pack: bool) -> impl Iterator<Item = Vec<u8>> + '_ {
    let count = message.len().div_ceil(LARGEST_FRAME).max(1);
    (0..count).map(move |n| {
        let part = &message[n * LARGEST_FRAME..message.len().min((n + 1) * LARGEST_FRAME)];
        let more = if n + 1 < count { MORE } else { 0 };
        let packed = if pack { pack_raw(part) } else { None };
        let (flag, payload) = match &packed {
            Some(bytes) => (PACKED, bytes.as_slice()),
            None => (0, part),
        };
        let head = u32::try_from(payload.len()).expect("a frame is small") | more | flag;
        [&head.to_be_bytes()[..], payload].concat()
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

    /// The next whole unpacked message; packed frames are refused.
    pub fn next(&mut self, limit: usize) -> Result<Option<Vec<u8>>, Invalid> {
        self.next_packed(limit, false)
    }

    /// The next whole message; none until more bytes come. One that says it is larger than `limit` is an
    /// error before its bytes are here. When `allow_pack` is true, raw-deflate packed frames are accepted with
    /// strict per-frame ([`LARGEST_FRAME`]) and per-message (`limit`) decompression caps.
    pub fn next_packed(&mut self, limit: usize, allow_pack: bool) -> Result<Option<Vec<u8>>, Invalid> {
        loop {
            let rest = &self.raw[self.done..];
            let Some((head, rest)) = rest.split_first_chunk::<HEAD>() else { return Ok(None) };
            let head = u32::from_be_bytes(*head);
            let more = head & MORE != 0;
            let packed = head & PACKED != 0;
            let length = (head & !(MORE | PACKED)) as usize;
            if packed && !allow_pack {
                return Err(Invalid("packing is not agreed"));
            }
            if length > LARGEST_FRAME {
                return Err(Invalid("a message is too large"));
            }
            // Otherwise frames of nothing could go on for ever.
            if (more || packed) && length == 0 {
                return Err(Invalid("an empty part"));
            }
            if !packed && self.message.len() + length > limit {
                return Err(Invalid("a message is too large"));
            }
            let Some(part) = rest.get(..length) else { return Ok(None) };
            if packed {
                let cap = LARGEST_FRAME.min(limit.saturating_sub(self.message.len()));
                let mut unpacked = unpack_raw(part, cap)?;
                if more && unpacked.is_empty() {
                    return Err(Invalid("an empty part"));
                }
                self.message.append(&mut unpacked);
                unpacked.zeroize();
            } else {
                self.message.extend_from_slice(part);
            }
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

    #[test]
    fn packed_frames_round_trip_and_respect_limits_and_errors() {
        let big = b"connected ledger thread warning unused variable ".repeat(2000);
        let packed_frames: Vec<Vec<u8>> = frames_packed(&big, true).collect();
        assert_eq!(packed_frames.len(), 1);
        assert!(packed_frames[0].len() < big.len() / 4, "expected strong compression");
        let head = u32::from_be_bytes(packed_frames[0][..4].try_into().unwrap());
        assert_ne!(head & PACKED, 0);

        // Refused when packing was not agreed.
        let mut j = Joiner::default();
        j.add(&packed_frames[0]);
        assert!(j.next(big.len()).is_err());

        // Accepted when agreed.
        let mut j = Joiner::default();
        j.add(&packed_frames[0]);
        assert_eq!(j.next_packed(big.len(), true).unwrap().as_deref(), Some(big.as_slice()));

        // Small frame (<= 16 KB) is never packed.
        let small = vec![b'a'; PACK_MIN];
        let small_frame = frames_packed(&small, true).next().unwrap();
        let small_head = u32::from_be_bytes(small_frame[..4].try_into().unwrap());
        assert_eq!(small_head & PACKED, 0);

        // Zip bomb capped strictly at `limit`.
        let mut j = Joiner::default();
        j.add(&packed_frames[0]);
        assert!(j.next_packed(big.len() - 1, true).is_err());

        // Trailing garbage after deflate stream is rejected.
        let mut with_tail = packed_frames[0][4..].to_vec();
        with_tail.push(0x42);
        let tail_head = (with_tail.len() as u32) | PACKED;
        let mut j = Joiner::default();
        j.add(&[&tail_head.to_be_bytes()[..], &with_tail].concat());
        assert!(j.next_packed(big.len() * 2, true).is_err());

        // Truncated deflate stream is rejected.
        let truncated = &packed_frames[0][4..packed_frames[0].len() - 2];
        let trunc_head = (truncated.len() as u32) | PACKED;
        let mut j = Joiner::default();
        j.add(&[&trunc_head.to_be_bytes()[..], truncated].concat());
        assert!(j.next_packed(big.len() * 2, true).is_err());

        // Empty packed frame rejected immediately.
        let mut j = Joiner::default();
        j.add(&PACKED.to_be_bytes());
        assert!(j.next_packed(1024, true).is_err());

        // Raw frame > LARGEST_FRAME (1 MB) compressed into a single frame is rejected at cap.
        let bomb = vec![0u8; LARGEST_FRAME + 1];
        let bomb_packed = pack_raw(&bomb).unwrap();
        let bomb_head = (bomb_packed.len() as u32) | PACKED;
        let mut j = Joiner::default();
        j.add(&[&bomb_head.to_be_bytes()[..], &bomb_packed].concat());
        assert!(j.next_packed(LARGEST_FRAME * 2, true).is_err());

        // Exact LARGEST_FRAME unpacked succeeds.
        let exact = vec![0u8; LARGEST_FRAME];
        let exact_frame = frames_packed(&exact, true).next().unwrap();
        let mut j = Joiner::default();
        j.add(&exact_frame);
        assert_eq!(j.next_packed(LARGEST_FRAME, true).unwrap().unwrap().len(), LARGEST_FRAME);
    }
}
