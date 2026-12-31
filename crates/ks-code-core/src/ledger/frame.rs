//! How an event of version 2 is written before it is encrypted (`specs/ledger.md`, "The format of an event").
//!
//! What a tool was given and what it answered are nearly everything a ledger holds, and nobody needs them until
//! somebody looks at their thread. So they are compressed, and stand behind a small head that is read without them:
//!
//! ```text
//! kind (1 byte)  0: any event         text(TOML of the whole event)
//!                1: a tool is called  word(thread) word(call) word(name)    text(input)
//!                2: it has ended      word(thread) word(call) word(status)  text(output)
//! word: its length in bytes (4 bytes, the lowest first), UTF-8
//! text: how it is kept (1 byte; 0: as it is, 1: deflate), its length in bytes (8 bytes, the lowest first), and the
//!       kept bytes up to the end of the record
//! ```
//!
//! Nothing here has to defend itself against a stranger: the record was authenticated as a whole before one byte of it
//! is looked at. It is strict all the same: what is not exactly this is an error, never a guess.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use super::event::{CallId, Event, ThreadId, ToolStatus};

const WHOLE: u8 = 0;
const CALLED: u8 = 1;
const FINISHED: u8 = 2;

const AS_IT_IS: u8 = 0;
const DEFLATE: u8 = 1;

/// A shorter text is kept as it is.
const WORTH_IT: usize = 256;
/// The most that is ever unpacked. A longer text is written as it is, so nothing that was written is refused later.
pub(super) const MOST_UNPACKED: usize = 64 << 20;
const LEVEL: u32 = 6;

type Read<T> = Result<T, String>;

fn put_word(out: &mut Vec<u8>, word: &str) -> Read<()> {
    out.extend(u32::try_from(word.len()).map_err(|_| "a name is too long")?.to_le_bytes());
    out.extend(word.as_bytes());
    Ok(())
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    let packed = pack(text);
    out.push(if packed.is_some() { DEFLATE } else { AS_IT_IS });
    out.extend((text.len() as u64).to_le_bytes());
    out.extend(packed.as_deref().unwrap_or(text.as_bytes()));
}

/// The text compressed; none when that is not worth it. What was packed is unpacked again and compared: the ledger is
/// the only copy, and this costs far less than writing to the disk.
fn pack(text: &str) -> Option<Vec<u8>> {
    if !(WORTH_IT..=MOST_UNPACKED).contains(&text.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() - 1); // no room for one that does not shrink
    let end = Compress::new(Compression::new(LEVEL), false).compress_vec(text.as_bytes(), &mut out, FlushCompress::Finish);
    (matches!(end, Ok(Status::StreamEnd)) && out.len() < text.len() && unpack(&out, text.len()).is_ok_and(|back| back == text.as_bytes())).then_some(out)
}

/// Exactly `length` bytes, or an error. There is never room for more, whatever `packed` would become.
fn unpack(packed: &[u8], length: usize) -> Read<Vec<u8>> {
    if length > MOST_UNPACKED {
        return Err("a text is longer than it may be".into());
    }
    let mut out = Vec::new();
    // No deflate stream becomes more than 1032 times as long, so a false length gets no memory.
    out.try_reserve_exact(length.min(packed.len().saturating_mul(1032))).map_err(|e| e.to_string())?;
    let mut stream = Decompress::new(false);
    let end = stream.decompress_vec(packed, &mut out, FlushDecompress::Finish).map_err(|e| e.to_string())?;
    if end != Status::StreamEnd || out.len() != length || stream.total_in() != packed.len() as u64 {
        return Err("a text has not the length it should have".into());
    }
    Ok(out)
}

/// The rest of a record that is read from its beginning.
struct Rest<'a>(&'a [u8]);

impl<'a> Rest<'a> {
    fn take(&mut self, n: usize) -> Read<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n).ok_or("it ends too early")?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Read<u8> {
        Ok(self.take(1)?[0])
    }

    fn word(&mut self) -> Read<String> {
        let length = u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| "it ends too early")?);
        utf8(self.take(length as usize)?.to_vec())
    }

    /// The text at the end; when it is not `wanted`, an empty one without looking at it.
    fn text(mut self, wanted: bool) -> Read<String> {
        if !wanted {
            return Ok(String::new());
        }
        let how = self.byte()?;
        let length = u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| "it ends too early")?);
        let length = usize::try_from(length).map_err(|_| "a text is longer than it may be")?;
        utf8(match how {
            AS_IT_IS if length == self.0.len() => self.0.to_vec(),
            AS_IT_IS => return Err("a text has not the length it should have".into()),
            DEFLATE => unpack(self.0, length)?,
            other => return Err(format!("a text is kept in the way {other}, which is not known")),
        })
    }
}

fn utf8(bytes: Vec<u8>) -> Read<String> {
    String::from_utf8(bytes).map_err(|_| "it is no text".into())
}

pub(super) fn write(event: &Event) -> Read<Vec<u8>> {
    let mut out = Vec::new();
    match event {
        Event::ToolCalled { thread, call, name, input } => {
            out.push(CALLED);
            for word in [thread.as_str(), call.as_str(), name] {
                put_word(&mut out, word)?;
            }
            put_text(&mut out, input);
        }
        Event::ToolFinished { thread, call, status, output } => {
            out.push(FINISHED);
            for word in [thread.as_str(), call.as_str(), status.word()] {
                put_word(&mut out, word)?;
            }
            put_text(&mut out, output);
        }
        other => {
            out.push(WHOLE);
            put_text(&mut out, &other.to_toml()?);
        }
    }
    Ok(out)
}

/// Reads an event. Without `bodies` what a tool was given and what it answered are left empty, and are not unpacked.
pub(super) fn read(record: &[u8], bodies: bool) -> Read<Event> {
    let mut rest = Rest(record);
    match rest.byte()? {
        WHOLE => match Event::from_toml(&rest.text(true)?)? {
            Event::ToolCalled { .. } | Event::ToolFinished { .. } => Err("a tool call is written in another way".into()),
            event => Ok(event),
        },
        CALLED => Ok(Event::ToolCalled { thread: ThreadId(rest.word()?), call: CallId(rest.word()?), name: rest.word()?, input: rest.text(bodies)? }),
        FINISHED => {
            let (thread, call, status) = (ThreadId(rest.word()?), CallId(rest.word()?), rest.word()?);
            let status = ToolStatus::from_word(&status).ok_or("a tool ended in a way that is not known")?;
            Ok(Event::ToolFinished { thread, call, status, output: rest.text(bodies)? })
        }
        other => Err(format!("an event of the kind {other} is not known")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn called(input: &str) -> Event {
        Event::ToolCalled { thread: ThreadId("t".into()), call: CallId("c".into()), name: "read".into(), input: input.into() }
    }

    /// Where the text begins in the record of `called`.
    const HEAD: usize = 1 + 4 + 1 + 4 + 1 + 4 + 4;

    #[test]
    fn a_text_is_compressed_when_that_makes_it_shorter() {
        let noise: String = {
            let mut dice = super::super::tests::Dice(7);
            (0..5000).map(|_| char::from_u32(0x4E00 + dice.roll(20_000) as u32).unwrap()).collect()
        };
        for (text, how) in [("", AS_IT_IS), (&"a".repeat(WORTH_IT - 1), AS_IT_IS), (&"a".repeat(WORTH_IT), DEFLATE), (&"लंबा पाठ\n".repeat(9000), DEFLATE)] {
            let record = write(&called(text)).unwrap();
            assert_eq!((record[HEAD], read(&record, true).unwrap()), (how, called(text)), "{} bytes", text.len());
            assert!(how == AS_IT_IS || record.len() < text.len() / 2 + HEAD + 9);
            assert_eq!(read(&record, false).unwrap(), called(""), "the head alone");
        }
        // Text that does not get shorter: characters at random from a file that is compressed already.
        let packed: String = pack(&noise).unwrap().iter().map(|b| char::from(b & 0x7F)).collect();
        let packed: String = pack(&packed).unwrap_or(packed.into_bytes()).iter().map(|b| char::from(*b)).collect();
        let record = write(&called(&packed)).unwrap();
        assert!(record.len() <= HEAD + 9 + packed.len());
        assert_eq!(read(&record, true).unwrap(), called(&packed));
    }

    #[test]
    fn a_text_that_shrinks_by_nothing_is_kept_as_it_is() {
        // Every byte value of seven bits at random: deflate saves at most one bit in eight, so some short ones do not shrink.
        let mut dice = super::super::tests::Dice(3);
        let mut kept = 0;
        for n in WORTH_IT..WORTH_IT + 200 {
            let text: String = (0..n).map(|_| char::from(dice.roll(128) as u8)).collect();
            let record = write(&called(&text)).unwrap();
            kept += usize::from(record[HEAD] == AS_IT_IS);
            assert_eq!(read(&record, true).unwrap(), called(&text));
        }
        assert!(kept > 0, "none was kept as it is");
    }

    #[test]
    fn a_bomb_gets_no_more_room_than_it_may() {
        let bomb = |real: usize| {
            let zeros = vec![b'0'; real];
            let mut out = Vec::with_capacity(real / 500 + 1000);
            assert_eq!(Compress::new(Compression::new(9), false).compress_vec(&zeros, &mut out, FlushCompress::Finish).unwrap(), Status::StreamEnd);
            out
        };
        let packed = bomb(MOST_UNPACKED + 1);
        assert!(packed.len() < 70_000);
        assert!(unpack(&packed, MOST_UNPACKED + 1).unwrap_err().contains("longer than it may be"));
        assert!(unpack(&packed, usize::MAX).is_err());
        // One that says it is small, and one that says it is large.
        for says in [0, 1, 1000, MOST_UNPACKED] {
            assert!(unpack(&packed, says).is_err(), "{says}");
        }
        assert!(unpack(&bomb(1000), MOST_UNPACKED).unwrap_err().contains("length"));
        assert_eq!(unpack(&bomb(1000), 1000).unwrap().len(), 1000);
        // A longer text is not compressed, so it can always be read again.
        let long = "0".repeat(MOST_UNPACKED + 1);
        let record = write(&called(&long)).unwrap();
        assert!(record[HEAD] == AS_IT_IS && read(&record, true).unwrap() == called(&long));
    }

    #[test]
    fn what_is_not_exactly_the_format_is_an_error() {
        let text = "some text that comes again and again. ".repeat(20);
        let good = write(&called(&text)).unwrap();
        for cut in 0..good.len() {
            assert!(read(&good[..cut], true).is_err(), "cut to {cut}");
        }
        for (at, byte) in [(0, 3), (0, 255), (HEAD, 2), (HEAD + 1, good[HEAD + 1] ^ 1), (HEAD + 8, 1)] {
            let mut bad = good.clone();
            bad[at] = byte;
            assert!(read(&bad, true).is_err(), "byte {at}");
        }
        let longer = [&good[..], b"x"].concat();
        assert!(read(&longer, true).is_err() && read(&[&write(&called("short")).unwrap()[..], b"x"].concat(), true).is_err());
        // A tool call has one way to be written.
        let mut whole = vec![WHOLE];
        put_text(&mut whole, &called("x").to_toml().unwrap());
        assert!(read(&whole, true).unwrap_err().contains("another way"));
    }
}
