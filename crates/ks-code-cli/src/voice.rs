//! What the app keeps for dictation (`specs/karya-voice.md`): the person's choices, and the dictionary, which
//! lies in the app's folder encrypted with the ledger's key.

use std::io;
use std::path::{Path, PathBuf};

use ks_code_core::ledger::Ledger;
use ks_code_voice_wire::exchange::{Refused, Tally};
use ks_code_voice_wire::model::Model;
use ks_code_voice_wire::protocol::Language;
use ks_code_voice_wire::words::Words;
use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    /// The person installed it. Nothing is there before that.
    pub installed: bool,
    pub off: bool,
    pub language: Language,
    pub model: Model,
    /// The dictionary stays as it is.
    pub no_learning: bool,
    /// No soft tone when listening begins and ends. The tone is on unless the person turns it off (1.3.0).
    pub no_chime: bool,
    /// Just installed: Settings show the card that helps to set it up, once, until the person closes it.
    pub first_run: bool,
}

impl Voice {
    pub fn is_on(self) -> bool {
        self.installed && !self.off
    }
}

/// The program, its models and the dictionary, for an app with this data folder.
pub fn folder(data: &Path) -> PathBuf {
    data.join("voice")
}

fn file(data: &Path) -> PathBuf {
    folder(data).join("words")
}

/// The dictionary, empty when there is none. An error when it does not open: then nothing may be written over it.
pub fn words(ledger: &Ledger, data: &Path) -> io::Result<Words> {
    let sealed = match std::fs::read(file(data)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Words::default()),
        sealed => sealed?,
    };
    let text = ledger.open_words(&sealed).ok_or_else(|| io::Error::other("the dictionary was changed, or is of another ledger"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

pub fn keep_words(ledger: &Ledger, data: &Path, words: &Words) -> io::Result<()> {
    let text = zeroize::Zeroizing::new(serde_json::to_vec(words).map_err(io::Error::other)?);
    let sealed = ledger.close_words(&text).map_err(io::Error::other)?;
    std::fs::create_dir_all(folder(data))?;
    let path = file(data);
    write_atomic(&path, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// The file `karya-voice-words.v1.json` of the dictionary. An error when the dictionary does not open.
pub fn export_words(ledger: &Ledger, data: &Path) -> io::Result<String> {
    Ok(words(ledger, data)?.export())
}

/// What importing this file would do, without doing it. The outer error: the dictionary does not open.
pub fn try_import(ledger: &Ledger, data: &Path, file: &[u8]) -> io::Result<Result<Tally, Refused>> {
    Ok(words(ledger, data)?.import(file))
}

/// Imports the file into the dictionary and keeps it, encrypted, in one atomic write. The dictionary is read again
/// here, so what changed since the preview counts. One that does not open is never written over.
pub fn import_words(ledger: &Ledger, data: &Path, file: &[u8]) -> io::Result<Result<Tally, Refused>> {
    let mut all = words(ledger, data)?;
    let tally = all.import(file);
    if tally.is_ok_and(|t| t.new > 0) {
        keep_words(ledger, data, &all)?;
    }
    Ok(tally)
}

/// Removes the dictionary alone.
pub fn forget_words(data: &Path) -> io::Result<()> {
    gone(std::fs::remove_file(file(data)))
}

/// Uninstalls: everything of it goes, the dictionary too.
pub fn forget(data: &Path) -> io::Result<()> {
    gone(std::fs::remove_dir_all(folder(data)))
}

fn gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use ks_code_core::ledger::Key;

    use super::*;

    #[test]
    fn the_dictionary_is_encrypted_and_belongs_to_one_ledger() {
        let dir = std::env::temp_dir().join(format!("ks-code-voice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let [data, other] = ["a", "b"].map(|n| dir.join(n));
        for d in [&data, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ledger = Ledger::open(&data, &Key::generate().unwrap()).unwrap();
        let mut all = words(&ledger, &data).unwrap();
        assert_eq!(all, Words::default());
        all.learn("ask kubernetis सुमीत now", "ask Kubernetes सुमित now");
        assert!(!all.entries().is_empty());
        keep_words(&ledger, &data, &all).unwrap();
        assert_eq!(words(&ledger, &data).unwrap(), all);

        let kept = std::fs::read(file(&data)).unwrap();
        for word in ["ubernet", "सुमि", "heard"] {
            let wide: Vec<u8> = word.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(!kept.windows(word.len()).any(|w| w == word.as_bytes()) && !kept.windows(wide.len()).any(|w| w == wide), "{word}");
        }
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(file(&data)).unwrap().permissions()) & 0o777, 0o600);

        let foreign = Ledger::open(&other, &Key::generate().unwrap()).unwrap();
        assert!(words(&foreign, &data).is_err());
        for damaged in [&kept[..kept.len() - 1], &[&kept[..], &[0]].concat(), &[]] {
            std::fs::write(file(&data), damaged).unwrap();
            assert!(words(&ledger, &data).is_err());
        }
        std::fs::write(file(&data), &kept).unwrap();

        // issue: CD-123
        // Export and import: what the file brings is shown first, then kept encrypted; a locked one is never written.
        let exported = export_words(&ledger, &data).unwrap();
        assert!(exported.contains("Kubernetes") && !exported.contains("used"));
        forget_words(&data).unwrap();
        let tally = try_import(&ledger, &data, exported.as_bytes()).unwrap().unwrap();
        assert!(tally.new > 0 && tally.duplicates == 0);
        assert!(!file(&data).exists(), "a preview writes nothing");
        assert_eq!(import_words(&ledger, &data, exported.as_bytes()).unwrap().unwrap(), tally);
        assert_eq!(words(&ledger, &data).unwrap().export(), exported);
        let sealed = std::fs::read(file(&data)).unwrap();
        assert!(!sealed.windows(10).any(|w| w == b"Kubernetes"), "kept encrypted");
        assert_eq!(import_words(&ledger, &data, b"{}").unwrap(), Err(Refused::NotOurs));
        let locked = [&sealed[..], &[0]].concat();
        std::fs::write(file(&data), &locked).unwrap();
        assert!(import_words(&ledger, &data, exported.as_bytes()).is_err() && try_import(&ledger, &data, exported.as_bytes()).is_err() && export_words(&ledger, &data).is_err());
        assert_eq!(std::fs::read(file(&data)).unwrap(), locked, "a dictionary that does not open is never written over");
        std::fs::write(file(&data), &kept).unwrap();
        forget_words(&data).unwrap();
        assert_eq!(words(&ledger, &data).unwrap(), Words::default());
        keep_words(&ledger, &data, &all).unwrap();
        forget(&data).unwrap();
        forget(&data).unwrap();
        forget_words(&data).unwrap();
        assert!(!folder(&data).exists() && data.exists());
        drop((ledger, foreign));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
