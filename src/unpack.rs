//! Takes an extension's archive apart (`specs/extensions.md`): a plain `tar` without compression, as
//! `scripts/pack-extensions.mjs` makes it. Only folders and files with simple names, only into a new folder that is
//! made here. Nothing that is there is opened or written over, so there is no link that could lead elsewhere.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

const BLOCK: usize = 512;
/// Together, and how many. Larger than any extension of ours.
pub const MOST_BYTES: u64 = 64 << 20;
const MOST_ENTRIES: usize = 1000;
const DEEPEST: usize = 8;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// The parts of a name that is a plain way down: no root, no "..", nothing that a system reads in its own way.
fn parts(name: &str) -> Option<Vec<&str>> {
    let good = |p: &&str| {
        let first = p.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
        // Windows takes these for a device, also with an ending.
        let device = matches!(&*first, "con" | "prn" | "aux" | "nul") || (first.len() == 4 && (first.starts_with("com") || first.starts_with("lpt")) && first.ends_with(|c: char| c.is_ascii_digit()));
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b" ._-()".contains(&b)) && !p.starts_with(' ') && !p.ends_with(['.', ' ']) && !device
    };
    let all: Vec<&str> = name.strip_suffix('/').unwrap_or(name).split('/').collect();
    (all.len() <= DEEPEST && all.iter().all(good)).then_some(all)
}

/// A number as tar writes it: digits from 0 to 7, then spaces or zeros.
fn number(field: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(field).ok()?.trim_matches(['\0', ' ']);
    if text.is_empty() || !text.bytes().all(|b| (b'0'..=b'7').contains(&b)) { None } else { u64::from_str_radix(text, 8).ok() }
}

fn word(field: &[u8]) -> Option<&str> {
    std::str::from_utf8(field.split(|b| *b == 0).next()?).ok()
}

/// `to` must not be there yet. After an error it is there in parts, and whoever asked removes it.
pub fn unpack(archive: &Path, to: &Path) -> io::Result<()> {
    let mut from = io::BufReader::new(File::open(archive)?);
    std::fs::create_dir(to)?;
    let (mut bytes, mut head) = (0, [0; BLOCK]);
    for _ in 0..=MOST_ENTRIES {
        from.read_exact(&mut head)?;
        if head.iter().all(|b| *b == 0) {
            return Ok(());
        }
        // The sum of all bytes, with spaces where the sum itself stands.
        let sum: u64 = head.iter().enumerate().map(|(at, b)| if (148..156).contains(&at) { 32 } else { u64::from(*b) }).sum();
        if number(&head[148..156]) != Some(sum) || &head[257..262] != b"ustar" {
            return Err(bad("the archive is damaged"));
        }
        let (name, before) = (word(&head[..100]), word(&head[345..500]));
        let (name, before, size, mode) = match (name, before, number(&head[124..136]), number(&head[100..108])) {
            (Some(name), Some(before), Some(size), Some(mode)) => (name, before, size, mode),
            _ => return Err(bad("the archive is damaged")),
        };
        let whole = if before.is_empty() { name.to_owned() } else { format!("{before}/{name}") };
        let path = parts(&whole).ok_or_else(|| bad("a name in the archive is not allowed"))?.iter().fold(to.to_owned(), |p, part| p.join(part));
        match head[156] {
            b'5' if size == 0 => std::fs::create_dir(&path)?,
            b'0' => {
                bytes += size;
                if bytes > MOST_BYTES {
                    return Err(bad("the archive is too large"));
                }
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, if mode & 0o100 == 0 { 0o600 } else { 0o700 });
                #[cfg(not(unix))]
                let _ = mode;
                let mut file = options.open(&path)?;
                if io::copy(&mut from.by_ref().take(size), &mut file)? != size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                let rest = size.next_multiple_of(BLOCK as u64) - size;
                from.read_exact(&mut head[..rest as usize])?;
            }
            // Links, devices and everything else.
            _ => return Err(bad("the archive has something else than files and folders")),
        }
    }
    Err(bad("the archive has too many files"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One entry as tar writes it.
    pub(crate) fn entry(name: &str, kind: u8, mode: u32, content: &[u8]) -> Vec<u8> {
        let mut head = vec![0; BLOCK];
        head[..name.len()].copy_from_slice(name.as_bytes());
        head[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
        head[124..135].copy_from_slice(format!("{:011o}", content.len()).as_bytes());
        head[148..156].fill(b' ');
        head[156] = kind;
        head[257..265].copy_from_slice(b"ustar\x0000");
        let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
        head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        head.extend(content);
        head.resize(head.len().next_multiple_of(BLOCK), 0);
        head
    }

    pub(crate) fn archive(entries: &[(&str, u8, u32, &[u8])]) -> Vec<u8> {
        entries.iter().flat_map(|(n, k, m, c)| entry(n, *k, *m, c)).chain([0; 2 * BLOCK]).collect()
    }

    #[test]
    fn only_files_and_folders_come_out_and_only_into_the_new_folder() {
        let dir = std::env::temp_dir().join(format!("ks-code-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, to) = (dir.join("a.tar"), dir.join("to"));
        let take = |bytes: &[u8]| {
            let _ = std::fs::remove_dir_all(&to);
            std::fs::write(&file, bytes).unwrap();
            unpack(&file, &to)
        };
        let long = vec![7; 1300];
        let good = archive(&[("_locales/", b'5', 0o755, b""), ("_locales/hi", b'0', 0o644, b"x"), ("A (b).app", b'0', 0o755, &long), ("empty", b'0', 0o644, b"")]);
        take(&good).unwrap();
        assert_eq!((std::fs::read(to.join("A (b).app")).unwrap(), std::fs::read(to.join("_locales").join("hi")).unwrap()), (long, b"x".to_vec()));
        assert!(to.join("empty").is_file());
        #[cfg(unix)]
        {
            let mode = |name: &str| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(to.join(name)).unwrap().permissions()) & 0o777;
            assert_eq!((mode("A (b).app"), mode("empty")), (0o700, 0o600));
        }
        assert!(unpack(&file, &to).is_err(), "the folder is there already");

        for name in ["../out", "/out", "a/../../out", "a\\out", "C:out", "", "./a", "a//b", "nul", "Aux.txt", "com1", "a.", "a ", "एक", "a:b", "1/2/3/4/5/6/7/8/9"] {
            assert!(take(&archive(&[(name, b'0', 0o644, b"x")])).is_err(), "{name}");
        }
        for kind in [b'1', b'2', b'3', b'4', b'6', b'x', b'g', b'L', 0] {
            assert!(take(&archive(&[("a", kind, 0o644, b"")])).is_err(), "{kind}");
        }
        assert!(take(&archive(&[("a", b'0', 0o644, b"x"), ("a", b'0', 0o644, b"y")])).is_err(), "nothing is written over");
        let mut changed = good.clone();
        changed[0] = b'x';
        assert!(take(&changed).is_err());
        for cut in [0, 100, 600, 1600, good.len() - 2 * BLOCK] {
            assert!(take(&good[..cut]).is_err(), "{cut}");
        }
        let mut huge = entry("a", b'0', 0o644, b"");
        huge[124..135].copy_from_slice(b"77777777777");
        huge[148..156].fill(b' ');
        let sum: u32 = huge.iter().map(|b| u32::from(*b)).sum();
        huge[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        assert_eq!(take(&huge).unwrap_err().to_string(), "the archive is too large");
        let many: Vec<u8> = (0..=MOST_ENTRIES).flat_map(|n| entry(&format!("f{n}"), b'0', 0o644, b"")).chain([0; 1024]).collect();
        assert!(take(&many).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing beside the folder");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
