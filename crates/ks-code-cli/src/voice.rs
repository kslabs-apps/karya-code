//! What the app keeps for dictation (`specs/karya-voice.md`): the person's choices, and the dictionary, which
//! lies in the app's folder encrypted with the ledger's key.

use std::io;
use std::path::{Path, PathBuf};

use ks_code_core::connected::{WordEntry, WordGone};
use ks_code_core::ledger::Ledger;
use ks_code_voice_wire::exchange::{Refused, Tally};
use ks_code_voice_wire::model::Model;
use ks_code_voice_wire::protocol::Language;
use ks_code_voice_wire::words::{Entry, Gone, Words};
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

/// What this computer gives the computers it is paired with of its dictionary (CD-141,
/// `specs/connected-computers.md#the-dictionary-of-dictation`). Open, as it goes only through their pinned TLS
/// connection; each of them seals it again with its own key.
pub fn words_to_send(words: &Words) -> (Vec<WordEntry>, Vec<WordGone>) {
    let entries = words.entries().iter().map(|e| WordEntry { heard: e.heard.clone(), word: e.word.clone(), times: e.times, stamp: e.stamp() }).collect();
    let gone = words.gone().iter().map(|g| WordGone { heard: g.heard.clone(), word: g.word.clone(), stamp: g.at }).collect();
    (entries, gone)
}

/// Merges a paired computer's dictionary into this one's and seals the result with this ledger's key. `Some`: the
/// dictionary changed, and is to be told to the paired computers again. `None`: nothing was written, because
/// nothing changed, dictation is not installed here, or the person wants the dictionary to stay as it is.
///
/// A dictionary here that does not open (another ledger's, damaged, or its key not given yet) is an error, and
/// is never written over: what came is dropped, and comes again at the next connection.
pub fn take_words(ledger: &Ledger, data: &Path, voice: Voice, entries: Vec<WordEntry>, gone: Vec<WordGone>) -> io::Result<Option<Words>> {
    if !voice.installed || voice.no_learning {
        return Ok(None);
    }
    let mut all = words(ledger, data)?;
    let entries = entries.into_iter().map(|e| Entry::new(e.heard, e.word, e.times, e.stamp));
    let gone = gone.into_iter().map(|g| Gone { heard: g.heard, word: g.word, at: g.stamp });
    if !all.merge(entries, gone) {
        return Ok(None);
    }
    keep_words(ledger, data, &all)?;
    Ok(Some(all))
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

    // issue: CD-141
    #[test]
    fn a_dictionary_from_another_computer_is_merged_and_sealed_with_this_ones_key() {
        let dir = std::env::temp_dir().join(format!("ks-code-voice-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let [mac_data, pc_data] = ["mac", "pc"].map(|n| dir.join(n));
        for d in [&mac_data, &pc_data] {
            std::fs::create_dir_all(d).unwrap();
        }
        let (mac, pc) = (Ledger::open(&mac_data, &Key::generate().unwrap()).unwrap(), Ledger::open(&pc_data, &Key::generate().unwrap()).unwrap());
        let on = Voice { installed: true, ..Voice::default() };
        let mut theirs = Words::default();
        assert!(theirs.add("सुमित") && theirs.add("Karya"));
        keep_words(&pc, &pc_data, &theirs).unwrap();
        let mut ours = Words::default();
        assert!(ours.add("Karya") && ours.add("rustls"));
        keep_words(&mac, &mac_data, &ours).unwrap();

        let (entries, gone) = words_to_send(&words(&pc, &pc_data).unwrap());
        let merged = take_words(&mac, &mac_data, on, entries.clone(), gone.clone()).unwrap().expect("it changed");
        assert_eq!(merged.own(), vec!["Karya", "rustls", "सुमित"]);
        assert_eq!(words(&mac, &mac_data).unwrap(), merged, "sealed with the Mac's own key");
        assert!(words(&pc, &mac_data).is_err(), "not with the other's");
        assert_eq!(take_words(&mac, &mac_data, on, entries.clone(), gone.clone()).unwrap(), None, "twice changes nothing");

        // Not installed, or to stay as it is: nothing is written, no folder made.
        let fresh = dir.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let other = Ledger::open(&fresh, &Key::generate().unwrap()).unwrap();
        assert_eq!(take_words(&other, &fresh, Voice::default(), entries.clone(), gone.clone()).unwrap(), None);
        assert_eq!(take_words(&mac, &mac_data, Voice { no_learning: true, ..on }, entries.clone(), vec![]).unwrap(), None);
        assert!(!folder(&fresh).exists());

        // A dictionary that does not open here is never written over.
        let locked = std::fs::read(file(&mac_data)).unwrap();
        assert!(take_words(&pc, &mac_data, on, entries.clone(), gone.clone()).is_err(), "another ledger's");
        assert_eq!(std::fs::read(file(&mac_data)).unwrap(), locked);
        std::fs::write(file(&mac_data), &locked[..locked.len() - 1]).unwrap();
        assert!(take_words(&mac, &mac_data, on, entries, gone).is_err());
        assert_eq!(std::fs::read(file(&mac_data)).unwrap(), &locked[..locked.len() - 1], "left as it was");
        drop((mac, pc, other));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
