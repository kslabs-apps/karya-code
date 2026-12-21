//! Native Messaging's framing: four bytes with the length in the computer's own byte order, then that much JSON.

use std::fmt;
use std::io::{self, Read, Write};

/// Chrome ends the connection when a message to it is longer.
pub const MOST_TO_CHROME: usize = 1 << 20;
/// Chrome would send up to 64 MiB. The largest thing that is wanted is a picture of a tab.
pub const MOST_FROM_CHROME: usize = 8 << 20;

/// After any of these nothing more can be read: where the next message begins is not known.
#[derive(Debug)]
pub enum Broken {
    /// The input ended inside a message.
    Cut,
    /// The length that was announced.
    TooLong(usize),
    Io(io::Error),
}

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Broken::Cut => write!(f, "the input ended inside a message"),
            Broken::TooLong(n) => write!(f, "a message of {n} bytes is too long"),
            Broken::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Broken {}

/// The next message, or `None` when the other side closed between two messages. Never more memory than has
/// arrived, whatever length was announced.
pub fn read(from: &mut impl Read) -> Result<Option<Vec<u8>>, Broken> {
    let mut length = Vec::with_capacity(4);
    from.by_ref().take(4).read_to_end(&mut length).map_err(Broken::Io)?;
    let length = match <[u8; 4]>::try_from(length.as_slice()) {
        Ok(bytes) => u32::from_ne_bytes(bytes) as usize,
        Err(_) if length.is_empty() => return Ok(None),
        Err(_) => return Err(Broken::Cut),
    };
    if length > MOST_FROM_CHROME {
        return Err(Broken::TooLong(length));
    }
    let mut body = Vec::new();
    from.by_ref().take(length as u64).read_to_end(&mut body).map_err(Broken::Io)?;
    if body.len() < length { Err(Broken::Cut) } else { Ok(Some(body)) }
}

/// Writes one message. Of one that is too long not a byte is written, so the connection stays good.
pub fn write(to: &mut impl Write, body: &[u8]) -> Result<(), Broken> {
    if body.len() > MOST_TO_CHROME {
        return Err(Broken::TooLong(body.len()));
    }
    let length = (body.len() as u32).to_ne_bytes();
    to.write_all(&length).and_then(|()| to.write_all(body)).and_then(|()| to.flush()).map_err(Broken::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32).to_ne_bytes(), body].concat()
    }

    /// Gives one byte at a time, as a slow pipe may.
    struct Slow<'a>(&'a [u8]);
    impl Read for Slow<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let n = self.0.len().min(into.len()).min(1);
            into[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn messages_come_back_as_they_were_also_in_pieces() {
        let mut sent = Vec::new();
        for body in ["{}", "", "{\"a\":\"क्षत्रिय\"}"] {
            write(&mut sent, body.as_bytes()).unwrap();
        }
        let mut input = Slow(&sent);
        for body in ["{}", "", "{\"a\":\"क्षत्रिय\"}"] {
            assert_eq!(read(&mut input).unwrap().unwrap(), body.as_bytes());
        }
        assert!(read(&mut input).unwrap().is_none() && read(&mut input).unwrap().is_none());
    }

    #[test]
    fn an_input_that_ends_inside_a_message_is_broken() {
        let whole = framed(b"{\"a\":1}");
        for end in 1..whole.len() {
            assert!(matches!(read(&mut &whole[..end]), Err(Broken::Cut)), "{end}");
        }
    }

    #[test]
    fn what_is_too_long_is_refused_before_it_is_read_or_written() {
        let mut most = framed(&vec![b' '; MOST_FROM_CHROME]);
        assert_eq!(read(&mut most.as_slice()).unwrap().unwrap().len(), MOST_FROM_CHROME);
        most[..4].copy_from_slice(&(MOST_FROM_CHROME as u32 + 1).to_ne_bytes());
        let mut rest = most.as_slice();
        assert!(matches!(read(&mut rest), Err(Broken::TooLong(_))) && rest.len() == MOST_FROM_CHROME);
        assert!(matches!(read(&mut u32::MAX.to_ne_bytes().as_slice()), Err(Broken::TooLong(_))));
        let mut out = Vec::new();
        assert!(matches!(write(&mut out, &vec![b' '; MOST_TO_CHROME + 1]), Err(Broken::TooLong(_))) && out.is_empty());
        write(&mut out, &vec![b' '; MOST_TO_CHROME]).unwrap();
        assert_eq!(out.len(), MOST_TO_CHROME + 4);
    }
}
