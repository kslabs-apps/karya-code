//! Picture attachments (`Spec 09 §2`): validation, base64 encoding, plain ledger markers,
//! sealed storage in `<data>/pictures/`, and request resolution (resending at most the last 2
//! earlier pictures and falling back to a plain missing-file note).
//!
//! Zero new ledger events are introduced: messages hold plain `[Picture N: name]` markers so
//! older versions display them cleanly. Picture blobs are sealed with the ledger's key and bound
//! to each picture's id (`picture:<id>`), and a per-thread index (`picture-index:<thread>`) maps
//! message markers back to stored ids.
//!
//! **Format support:** PNG, JPEG, WebP (verified by magic bytes and, when present, extension).
//! **Limits:** at most 5 pictures per message, 5 MB each (larger images are rejected clearly;
//! no image-resizing crate is added to keep `Cargo.lock` unchanged).

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::Generate;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::compact::write_atomic_0600;
use crate::context::{Part, Request};
use crate::ledger::{Ledger, ModelRef, Role, Seq, ThreadId};
use crate::provider::Model;

/// Subfolder inside the app's data directory holding sealed picture blobs and thread indices.
pub const FOLDER: &str = "pictures";
/// Maximum number of pictures attached to a single message.
pub const MAX_PICTURES_PER_MESSAGE: usize = 5;
/// Maximum allowed raw byte size per picture (5 MB).
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// Maximum number of pictures from *earlier* turns resent as image bytes on follow-up questions.
pub const MAX_RESEND_IMAGES: usize = 2;
/// Magic prefix inside every authenticated picture blob envelope.
const BLOB_MAGIC: &[u8] = b"KSPIC1\0";
/// Maximum sanitized display name length (in Unicode scalar values).
const MAX_NAME_CHARS: usize = 80;

/// Supported image formats (PNG, JPEG, WebP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PictureFormat {
    Png,
    Jpeg,
    Webp,
}

impl PictureFormat {
    pub const fn mime_type(self) -> &'static str {
        match self {
            PictureFormat::Png => "image/png",
            PictureFormat::Jpeg => "image/jpeg",
            PictureFormat::Webp => "image/webp",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            PictureFormat::Png => "png",
            PictureFormat::Jpeg => "jpg",
            PictureFormat::Webp => "webp",
        }
    }

    pub fn from_extension(ext: &str) -> Option<PictureFormat> {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "png" => Some(PictureFormat::Png),
            "jpg" | "jpeg" => Some(PictureFormat::Jpeg),
            "webp" => Some(PictureFormat::Webp),
            _ => None,
        }
    }

    /// Detects PNG, JPEG, or WebP solely from magic bytes.
    pub fn detect_magic(bytes: &[u8]) -> Option<PictureFormat> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            return Some(PictureFormat::Png);
        }
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Some(PictureFormat::Jpeg);
        }
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return Some(PictureFormat::Webp);
        }
        None
    }

    /// Verifies that `bytes` is non-empty, within [`MAX_BYTES`], matches a supported magic
    /// signature, and (when `filename` has an extension) matches that extension.
    pub fn verify(bytes: &[u8], filename: Option<&str>) -> Result<PictureFormat, PictureError> {
        if bytes.is_empty() {
            return Err(PictureError::Empty);
        }
        if bytes.len() > MAX_BYTES {
            return Err(PictureError::TooLarge { size: bytes.len(), max: MAX_BYTES });
        }
        let detected = Self::detect_magic(bytes).ok_or(PictureError::UnsupportedFormat)?;
        if let Some(name) = filename
            && let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str())
        {
            let expected = Self::from_extension(ext).ok_or(PictureError::UnsupportedFormat)?;
            if expected != detected {
                return Err(PictureError::FormatMismatch { expected, detected });
            }
        }
        Ok(detected)
    }
}

/// Errors produced when validating, storing, or loading pictures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureError {
    Empty,
    UnsupportedFormat,
    FormatMismatch { expected: PictureFormat, detected: PictureFormat },
    TooLarge { size: usize, max: usize },
    TooMany { max: usize },
    InvalidId,
    Corrupt,
    Io(String),
    Seal(String),
}

impl PictureError {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn message_key(&self) -> &'static str {
        match self {
            PictureError::Empty => "pictures.error.empty",
            PictureError::UnsupportedFormat => "pictures.error.unsupported",
            PictureError::FormatMismatch { .. } => "pictures.error.format_mismatch",
            PictureError::TooLarge { .. } => "pictures.error.too_large",
            PictureError::TooMany { .. } => "pictures.error.too_many",
            PictureError::InvalidId | PictureError::Corrupt | PictureError::Io(_) | PictureError::Seal(_) => {
                "pictures.error.read_failed"
            }
        }
    }
}

impl fmt::Display for PictureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PictureError::Empty => f.write_str("picture file is empty"),
            PictureError::UnsupportedFormat => f.write_str("only PNG, JPEG, and WebP pictures are supported"),
            PictureError::FormatMismatch { expected, detected } => write!(
                f,
                "picture extension ({}) does not match content ({})",
                expected.extension(),
                detected.extension()
            ),
            PictureError::TooLarge { size, max } => {
                write!(f, "picture is {size} bytes; maximum allowed is {max} bytes (5 MB)")
            }
            PictureError::TooMany { max } => {
                write!(f, "at most {max} pictures may be attached per message")
            }
            PictureError::InvalidId => f.write_str("invalid picture id"),
            PictureError::Corrupt => f.write_str("stored picture could not be unlocked or parsed"),
            PictureError::Io(e) => write!(f, "picture io error: {e}"),
            PictureError::Seal(e) => write!(f, "picture encryption error: {e}"),
        }
    }
}

impl std::error::Error for PictureError {}

/// Metadata stored inside a sealed picture blob and the per-thread index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PictureMeta {
    pub id: String,
    pub name: String,
    pub format: PictureFormat,
    pub size_bytes: usize,
}

/// A picture loaded and unsealed from `<data>/pictures/<id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPicture {
    pub meta: PictureMeta,
    pub bytes: Vec<u8>,
}

/// One entry in `<data>/pictures/index-<thread_id>`, tying a message marker to a stored blob id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedPicture {
    /// Ledger sequence number of the message carrying this marker, when known (used for branch filtering).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<Seq>,
    /// 1-based picture index inside its message (`[Picture N: name]`).
    pub index: usize,
    pub id: String,
    pub name: String,
    pub format: PictureFormat,
    pub size_bytes: usize,
}

/// Sealed per-thread mapping from marker `(index, name)` to stored picture ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PictureIndex {
    #[serde(default)]
    pub entries: Vec<IndexedPicture>,
}

impl PictureIndex {
    /// Finds the newest entry matching `(index, name)`.
    pub fn find(&self, index: usize, name: &str) -> Option<&IndexedPicture> {
        self.entries.iter().rev().find(|e| e.index == index && e.name == name)
    }

    pub fn push(&mut self, index: usize, meta: &PictureMeta) {
        self.push_at(None, index, meta);
    }

    pub fn push_at(&mut self, seq: Option<Seq>, index: usize, meta: &PictureMeta) {
        self.entries.push(IndexedPicture {
            seq,
            index,
            id: meta.id.clone(),
            name: meta.name.clone(),
            format: meta.format,
            size_bytes: meta.size_bytes,
        });
    }
}

/// Sanitizes a picture filename for safe display and marker round-tripping.
/// Strips directories, control/bidi characters, and brackets (`[` / `]`).
pub fn sanitize_name(raw: &str, format: PictureFormat) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '[' | ']' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(MAX_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        format!("picture.{}", format.extension())
    } else {
        trimmed.to_owned()
    }
}

/// Plain marker embedded in ledger messages so older versions display cleanly.
pub fn format_marker(index: usize, name: &str) -> String {
    let clean = name.replace(['[', ']', '\n', '\r'], "").trim().to_owned();
    let shown = if clean.is_empty() { "picture" } else { clean.as_str() };
    format!("[Picture {index}: {shown}]")
}

/// Plain note sent to the model when a referenced picture file is missing or unreadable.
pub fn format_missing_marker(index: usize, name: &str) -> String {
    let clean = name.replace(['[', ']', '\n', '\r'], "").trim().to_owned();
    let shown = if clean.is_empty() { "picture" } else { clean.as_str() };
    format!("[Picture {index}: {shown} — file missing]")
}

/// Appends plain `[Picture N: name]` markers to `message` text.
pub fn append_markers(message: &str, pictures: &[PictureMeta]) -> String {
    if pictures.is_empty() {
        return message.to_owned();
    }
    let markers: Vec<String> = pictures
        .iter()
        .enumerate()
        .map(|(i, p)| format_marker(i + 1, &p.name))
        .collect();
    let block = markers.join("\n");
    let trimmed = message.trim_end();
    if trimmed.is_empty() {
        block
    } else {
        format!("{trimmed}\n\n{block}")
    }
}

/// A parsed `[Picture N: name]` marker inside message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureMarker {
    /// 1-based index from the marker text.
    pub index: usize,
    pub name: String,
    /// Exact matched substring (`[Picture N: name]`).
    pub raw: String,
    /// Byte range inside the source string.
    pub range: std::ops::Range<usize>,
}

/// Parses all valid plain `[Picture N: name]` markers in `text` in source order.
pub fn parse_picture_markers(text: &str) -> Vec<PictureMarker> {
    const PREFIX: &str = "[Picture ";
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find(PREFIX) {
        let start = cursor + rel;
        let after_prefix = start + PREFIX.len();
        let Some(end_rel) = text[after_prefix..].find(']') else {
            break;
        };
        let end = after_prefix + end_rel + 1;
        let inner = &text[after_prefix..after_prefix + end_rel];
        // Advance past '[' if invalid, or past ']' when valid.
        if let Some((num_str, raw_name)) = inner.split_once(": ")
            && !num_str.is_empty()
            && num_str.bytes().all(|b| b.is_ascii_digit())
            && let Ok(index) = num_str.parse::<usize>()
            && index >= 1
            && !raw_name.contains('\n')
            && !raw_name.contains('\r')
            && !raw_name.is_empty()
            // Do not double-parse an already-resolved missing-file note.
            && !raw_name.ends_with(" — file missing")
        {
            out.push(PictureMarker {
                index,
                name: raw_name.to_owned(),
                raw: text[start..end].to_owned(),
                range: start..end,
            });
            cursor = end;
        } else {
            cursor = start + 1;
        }
    }
    out
}

/// Generates a random 128-bit lowercase hex picture id.
pub fn new_id() -> Result<String, PictureError> {
    let bytes: [u8; 16] = <[u8; 16]>::try_generate().map_err(|e| PictureError::Seal(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Path to `<data>/pictures/<id>`, rejecting unsafe ids.
pub fn blob_path(data: &Path, id: &str) -> Result<PathBuf, PictureError> {
    if !is_safe_id(id) {
        return Err(PictureError::InvalidId);
    }
    Ok(data.join(FOLDER).join(id))
}

/// Path to `<data>/pictures/index-<thread_id>`, rejecting unsafe thread ids.
pub fn index_path(data: &Path, thread: &ThreadId) -> Result<PathBuf, PictureError> {
    let id = thread.as_str();
    if !is_safe_id(id) {
        return Err(PictureError::InvalidId);
    }
    Ok(data.join(FOLDER).join(format!("index-{id}")))
}

/// Disjoint AAD key for picture blobs inside `Ledger::close_compact` (real thread ids are hex).
fn blob_seal_id(picture_id: &str) -> ThreadId {
    ThreadId(format!("picture:{picture_id}"))
}

/// Disjoint AAD key for per-thread picture indices inside `Ledger::close_compact`.
fn index_seal_id(thread: &ThreadId) -> ThreadId {
    ThreadId(format!("picture-index:{}", thread.as_str()))
}

fn encode_envelope(meta: &PictureMeta, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, PictureError> {
    let meta_json = serde_json::to_vec(meta).map_err(|e| PictureError::Seal(e.to_string()))?;
    let meta_len = u32::try_from(meta_json.len()).map_err(|_| PictureError::Seal("metadata too large".into()))?;
    let mut out = Zeroizing::new(Vec::with_capacity(BLOB_MAGIC.len() + 4 + meta_json.len() + bytes.len()));
    out.extend_from_slice(BLOB_MAGIC);
    out.extend_from_slice(&meta_len.to_le_bytes());
    out.extend_from_slice(&meta_json);
    out.extend_from_slice(bytes);
    Ok(out)
}

fn decode_envelope(raw: &[u8], expected_id: &str) -> Result<LoadedPicture, PictureError> {
    let rest = raw.strip_prefix(BLOB_MAGIC).ok_or(PictureError::Corrupt)?;
    let (len_bytes, rest) = rest.split_first_chunk::<4>().ok_or(PictureError::Corrupt)?;
    let meta_len = u32::from_le_bytes(*len_bytes) as usize;
    let (meta_json, image_bytes) = rest.split_at_checked(meta_len).ok_or(PictureError::Corrupt)?;
    let meta: PictureMeta = serde_json::from_slice(meta_json).map_err(|_| PictureError::Corrupt)?;
    if meta.id != expected_id || meta.size_bytes != image_bytes.len() {
        return Err(PictureError::Corrupt);
    }
    Ok(LoadedPicture { meta, bytes: image_bytes.to_vec() })
}

/// Validates and seals a picture into `<data>/pictures/<id>` using the ledger's key.
/// Writes atomically with `0600` permissions on Unix (`0700` directory).
pub fn save_picture(
    ledger: &Ledger,
    data: &Path,
    filename: Option<&str>,
    bytes: &[u8],
) -> Result<PictureMeta, PictureError> {
    let format = PictureFormat::verify(bytes, filename)?;
    let id = new_id()?;
    let name = sanitize_name(filename.unwrap_or(""), format);
    let meta = PictureMeta { id: id.clone(), name, format, size_bytes: bytes.len() };
    let envelope = encode_envelope(&meta, bytes)?;
    let sealed = ledger
        .close_compact(&blob_seal_id(&id), &envelope)
        .map_err(|e| PictureError::Seal(e.to_string()))?;
    let path = blob_path(data, &id)?;
    write_atomic_0600(&path, &sealed).map_err(|e| PictureError::Io(e.to_string()))?;
    Ok(meta)
}

/// Validates, seals, and indexes up to [`MAX_PICTURES_PER_MESSAGE`] pictures for a message in `thread`.
pub fn save_message_pictures(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    items: &[(Option<&str>, &[u8])],
) -> Result<Vec<PictureMeta>, PictureError> {
    if items.len() > MAX_PICTURES_PER_MESSAGE {
        return Err(PictureError::TooMany { max: MAX_PICTURES_PER_MESSAGE });
    }
    // Validate every item before writing anything to disk.
    for (filename, bytes) in items {
        PictureFormat::verify(bytes, *filename)?;
    }
    let mut saved = Vec::with_capacity(items.len());
    let mut index = load_index(ledger, data, thread)?;
    for (i, (filename, bytes)) in items.iter().enumerate() {
        let meta = save_picture(ledger, data, *filename, bytes)?;
        index.push(i + 1, &meta);
        saved.push(meta);
    }
    if !saved.is_empty() {
        save_index(ledger, data, thread, &index)?;
    }
    Ok(saved)
}

/// Reads and unseals `<data>/pictures/<id>`. Returns `Ok(None)` when missing on disk.
pub fn load_picture(
    ledger: &Ledger,
    data: &Path,
    id: &str,
) -> Result<Option<LoadedPicture>, PictureError> {
    let path = blob_path(data, id)?;
    let sealed = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(PictureError::Io(e.to_string())),
    };
    let raw = ledger
        .open_compact(&blob_seal_id(id), &sealed)
        .ok_or(PictureError::Corrupt)?;
    decode_envelope(&raw, id).map(Some)
}

/// Loads the sealed per-thread picture index. Returns default empty index when missing.
pub fn load_index(ledger: &Ledger, data: &Path, thread: &ThreadId) -> Result<PictureIndex, PictureError> {
    let path = index_path(data, thread)?;
    let sealed = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(PictureIndex::default()),
        Err(e) => return Err(PictureError::Io(e.to_string())),
    };
    let raw = ledger
        .open_compact(&index_seal_id(thread), &sealed)
        .ok_or(PictureError::Corrupt)?;
    serde_json::from_slice(&raw).map_err(|_| PictureError::Corrupt)
}

/// Writes the sealed per-thread picture index atomically (`0600` on Unix).
pub fn save_index(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    index: &PictureIndex,
) -> Result<(), PictureError> {
    let path = index_path(data, thread)?;
    let raw = Zeroizing::new(serde_json::to_vec(index).map_err(|e| PictureError::Seal(e.to_string()))?);
    let sealed = ledger
        .close_compact(&index_seal_id(thread), &raw)
        .map_err(|e| PictureError::Seal(e.to_string()))?;
    write_atomic_0600(&path, &sealed).map_err(|e| PictureError::Io(e.to_string()))
}

/// Deletes picture blobs referenced exclusively by `thread` and removes `thread`'s index file.
///
/// Ref-count safe across threads and branches: any blob id still referenced by another surviving
/// thread's index file is kept intact. Fails closed on ANY directory or index read error so zero
/// blobs are deleted when references cannot be verified.
pub fn delete_thread_pictures(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
) -> Result<(), PictureError> {
    let index = load_index(ledger, data, thread)?;
    let mut excluding = HashSet::new();
    excluding.insert(thread.clone());
    let still_referenced = collect_referenced_picture_ids_except(ledger, data, &excluding)?;
    for entry in index.entries {
        if still_referenced.contains(&entry.id) {
            continue;
        }
        if let Ok(path) = blob_path(data, &entry.id) {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(PictureError::Io(e.to_string())),
            }
        }
    }
    let idx_path = index_path(data, thread)?;
    match fs::remove_file(&idx_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PictureError::Io(e.to_string())),
    }
}

/// Collects every picture blob id referenced by thread index files in `<data>/pictures/`,
/// excluding threads in `excluding_threads`.
///
/// Fails closed on ANY directory or index read/unseal error so callers never delete a blob
/// whose ownership cannot be proven.
pub fn collect_referenced_picture_ids_except(
    ledger: &Ledger,
    data: &Path,
    excluding_threads: &HashSet<ThreadId>,
) -> Result<HashSet<String>, PictureError> {
    let dir = data.join(FOLDER);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(PictureError::Io(e.to_string())),
    };
    let mut ids = HashSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| PictureError::Io(e.to_string()))?;
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            return Err(PictureError::Corrupt);
        };
        let Some(tid_str) = name.strip_prefix("index-") else {
            continue;
        };
        let tid = ThreadId(tid_str.to_owned());
        if excluding_threads.contains(&tid) {
            continue;
        }
        let idx = load_index(ledger, data, &tid)?;
        for pic in idx.entries {
            ids.insert(pic.id);
        }
    }
    Ok(ids)
}

/// Copies picture index entries from `from_thread` to `to_thread` when branching a thread
/// (sharing sealed blobs under `<data>/pictures/<id>`).
///
/// When `up_to_seq` is `Some(cutoff)`, entries tagged with `seq > cutoff` are omitted;
/// untagged legacy entries (`seq: None`) are preserved conservatively. Returns the number
/// of entries copied.
pub fn copy_thread_picture_index_for_branch(
    ledger: &Ledger,
    data: &Path,
    from_thread: &ThreadId,
    to_thread: &ThreadId,
    up_to_seq: Option<Seq>,
) -> Result<usize, PictureError> {
    if from_thread == to_thread {
        return Ok(0);
    }
    let source = load_index(ledger, data, from_thread)?;
    let filtered: Vec<IndexedPicture> = source
        .entries
        .into_iter()
        .filter(|e| match (up_to_seq, e.seq) {
            (Some(cutoff), Some(s)) => s <= cutoff,
            _ => true,
        })
        .collect();
    if filtered.is_empty() {
        return Ok(0);
    }
    let mut target = load_index(ledger, data, to_thread)?;
    let mut copied = 0usize;
    for entry in filtered {
        if !target.entries.iter().any(|existing| {
            existing.seq == entry.seq && existing.index == entry.index && existing.id == entry.id
        }) {
            target.entries.push(entry);
            copied += 1;
        }
    }
    if copied > 0 {
        save_index(ledger, data, to_thread, &target)?;
    }
    Ok(copied)
}

/// Strips `[Picture N: name]` markers from `message_text` back to clean editable prompt text
/// and loads the referenced picture bytes from `thread`'s sealed picture index so `"Undo from here"`
/// can restore both text and attachments into the composer.
pub fn load_pictures_for_message_edit(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    message_text: &str,
) -> (String, Vec<(String, Vec<u8>)>) {
    let markers = parse_picture_markers(message_text);
    if markers.is_empty() {
        return (message_text.to_owned(), Vec::new());
    }
    let index = load_index(ledger, data, thread).unwrap_or_default();
    let mut loaded = Vec::with_capacity(markers.len());
    for marker in &markers {
        if let Some(entry) = index.find(marker.index, &marker.name)
            && let Ok(Some(pic)) = load_picture(ledger, data, &entry.id)
        {
            loaded.push((pic.meta.name, pic.bytes));
        }
    }

    let mut stripped = String::with_capacity(message_text.len());
    let mut pos = 0usize;
    for marker in &markers {
        stripped.push_str(&message_text[pos..marker.range.start]);
        pos = marker.range.end;
    }
    stripped.push_str(&message_text[pos..]);

    // Clean up blank lines left behind where marker blocks stood, keeping inline text tidy.
    let mut lines: Vec<&str> = stripped
        .lines()
        .map(|l| l.trim_end())
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    let cleaned = if lines.len() == 1 {
        // Collapse double space left by removing an inline marker inside a single line.
        lines[0].split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        let mut out_lines = Vec::with_capacity(lines.len());
        let mut prev_empty = false;
        for line in lines {
            let empty = line.is_empty();
            if empty && prev_empty {
                continue;
            }
            out_lines.push(line);
            prev_empty = empty;
        }
        out_lines.join("\n")
    };
    (cleaned, loaded)
}

/// Resolves plain `[Picture N: name]` markers inside `request.messages` into [`Part::Image`] parts:
/// - **Current question** (last `Role::User` message): attaches all its pictures (up to 5).
/// - **Earlier turns**: resends at most the last [`MAX_RESEND_IMAGES`] (2) pictures; older ones
///   stay as plain text markers to save tokens.
/// - **Missing/unreadable file**: replaces the marker with `[Picture N: name — file missing]`.
/// - **Non-vision model (`!model_sees`)**: leaves plain markers untouched.
pub fn resolve_pictures_for_request(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    request: &mut Request,
    model_sees: bool,
) {
    if !model_sees {
        return;
    }
    let index = load_index(ledger, data, thread).unwrap_or_default();
    resolve_with_loader(request, |marker| {
        let entry = index.find(marker.index, &marker.name)?;
        load_picture(ledger, data, &entry.id).ok().flatten()
    });
}

/// Core pure resolver parameterized by a picture loader (used directly in unit tests).
pub fn resolve_with_loader(
    request: &mut Request,
    mut load: impl FnMut(&PictureMarker) -> Option<LoadedPicture>,
) {
    // Collect `(msg_idx, part_idx, marker)` for every marker in User messages in order.
    let last_user_msg = request.messages.iter().rposition(|m| m.role == Role::User);
    let mut earlier: Vec<(usize, usize, usize)> = Vec::new();
    let mut per_part: Vec<Vec<(usize, usize, PictureMarker)>> = Vec::new();

    for (mi, msg) in request.messages.iter().enumerate() {
        if msg.role != Role::User {
            continue;
        }
        for (pi, part) in msg.parts.iter().enumerate() {
            let Part::Text(text) = part else { continue };
            let markers = parse_picture_markers(text);
            if markers.is_empty() {
                continue;
            }
            let slot = per_part.len();
            let mut list = Vec::with_capacity(markers.len());
            for (k, m) in markers.into_iter().enumerate() {
                if Some(mi) != last_user_msg {
                    earlier.push((slot, k, mi));
                }
                list.push((mi, pi, m));
            }
            per_part.push(list);
        }
    }
    if per_part.is_empty() {
        return;
    }

    // Keep only the last MAX_RESEND_IMAGES markers across earlier user messages.
    let keep_earlier_from = earlier.len().saturating_sub(MAX_RESEND_IMAGES);
    let mut resend_earlier = std::collections::HashSet::new();
    for &(slot, k, _) in &earlier[keep_earlier_from..] {
        resend_earlier.insert((slot, k));
    }

    // Apply edits from back to front per message so part indices stay valid.
    let mut replacements: Vec<(usize, usize, Vec<Part>)> = Vec::new();
    for (slot, items) in per_part.iter().enumerate() {
        let (mi, pi, _) = items[0];
        let Part::Text(orig) = &request.messages[mi].parts[pi] else { continue };
        let is_current = Some(mi) == last_user_msg;
        let mut new_parts = Vec::new();
        let mut pos = 0usize;
        let mut text_buf = String::new();
        let mut current_images = 0usize;

        for (k, (_, _, marker)) in items.iter().enumerate() {
            text_buf.push_str(&orig[pos..marker.range.start]);
            let want_image = if is_current {
                current_images < MAX_PICTURES_PER_MESSAGE
            } else {
                resend_earlier.contains(&(slot, k))
            };
            if want_image {
                match load(marker) {
                    Some(loaded) => {
                        if is_current {
                            current_images += 1;
                        }
                        text_buf.push_str(&marker.raw);
                        new_parts.push(Part::Text(std::mem::take(&mut text_buf)));
                        new_parts.push(Part::Image {
                            name: loaded.meta.name,
                            media_type: loaded.meta.format.mime_type().to_owned(),
                            data_base64: encode_base64(&loaded.bytes),
                        });
                    }
                    None => {
                        text_buf.push_str(&format_missing_marker(marker.index, &marker.name));
                    }
                }
            } else {
                // Earlier picture beyond the last-2 window keeps only its plain marker text.
                text_buf.push_str(&marker.raw);
            }
            pos = marker.range.end;
        }
        text_buf.push_str(&orig[pos..]);
        if !text_buf.is_empty() || new_parts.is_empty() {
            new_parts.push(Part::Text(text_buf));
        }
        replacements.push((mi, pi, new_parts));
    }

    // Splice replacements in reverse `(mi, pi)` order so indices never shift.
    replacements.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
    for (mi, pi, new_parts) in replacements {
        request.messages[mi].parts.splice(pi..=pi, new_parts);
    }
}

/// Returns the first vision-capable model from `models`.
/// Pass `providers.models_usable_first()` so ready providers are preferred.
pub fn suggest_vision_model<'a>(
    models: impl IntoIterator<Item = (ModelRef, &'a Model)>,
) -> Option<(ModelRef, &'a Model)> {
    models.into_iter().find(|(_, m)| m.sees)
}

/// Encodes `input` as standard RFC 4648 base64 (with `=` padding).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decodes standard RFC 4648 base64 (ignoring ASCII whitespace). Returns `None` on invalid input.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for (ci, chunk) in clean.chunks(4).enumerate() {
        let is_last = ci + 1 == clean.len() / 4;
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c = val(chunk[2])?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            break;
        }
        let d = val(chunk[3])?;
        out.push((c << 6) | d);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Message;
    use std::sync::atomic::{AtomicU64, Ordering};

    const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
    const JPEG_BYTES: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    const WEBP_BYTES: &[u8] = b"RIFF\x24\x00\x00\x00WEBPVP8 ";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ks-code-pictures-{label}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_request(messages: Vec<Message>) -> Request {
        Request {
            model: ModelRef::new("claude", "sonnet"),
            max_output: 1000,
            system: String::new(),
            messages,
            folder: None,
            may_change: false,
            connectors: false,
            tools: Vec::new(),
            write_policy: None,
        }
    }

    fn user_msg(text: &str) -> Message {
        Message { role: Role::User, parts: vec![Part::Text(text.into())] }
    }

    fn asst_msg(text: &str) -> Message {
        Message { role: Role::Assistant, parts: vec![Part::Text(text.into())] }
    }

    #[test]
    fn magic_bytes_and_extension_verification() {
        assert_eq!(PictureFormat::detect_magic(PNG_BYTES), Some(PictureFormat::Png));
        assert_eq!(PictureFormat::detect_magic(JPEG_BYTES), Some(PictureFormat::Jpeg));
        assert_eq!(PictureFormat::detect_magic(WEBP_BYTES), Some(PictureFormat::Webp));
        assert_eq!(PictureFormat::detect_magic(b"GIF89a"), None);
        assert_eq!(PictureFormat::detect_magic(b"<svg/>"), None);

        assert_eq!(PictureFormat::verify(PNG_BYTES, Some("shot.png")), Ok(PictureFormat::Png));
        assert_eq!(PictureFormat::verify(JPEG_BYTES, Some("photo.JPG")), Ok(PictureFormat::Jpeg));
        assert_eq!(PictureFormat::verify(JPEG_BYTES, Some("photo.jpeg")), Ok(PictureFormat::Jpeg));
        assert_eq!(PictureFormat::verify(WEBP_BYTES, Some("clip.webp")), Ok(PictureFormat::Webp));
        assert_eq!(PictureFormat::verify(PNG_BYTES, None), Ok(PictureFormat::Png));

        // Extension/magic mismatch rejected.
        assert_eq!(
            PictureFormat::verify(JPEG_BYTES, Some("fake.png")),
            Err(PictureError::FormatMismatch {
                expected: PictureFormat::Png,
                detected: PictureFormat::Jpeg
            })
        );
        // Unsupported extension rejected even with valid magic bytes.
        assert_eq!(
            PictureFormat::verify(PNG_BYTES, Some("sneaky.txt")),
            Err(PictureError::UnsupportedFormat)
        );
        // Empty rejected.
        assert_eq!(PictureFormat::verify(&[], Some("a.png")), Err(PictureError::Empty));
        // Over 5 MB rejected.
        let mut big = PNG_BYTES.to_vec();
        big.resize(MAX_BYTES + 1, 0);
        assert_eq!(
            PictureFormat::verify(&big, Some("big.png")),
            Err(PictureError::TooLarge { size: MAX_BYTES + 1, max: MAX_BYTES })
        );
    }

    #[test]
    fn max_five_pictures_per_message_enforced() {
        let dir = TempDir::new("max5");
        let ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread1".into());
        let six = vec![(Some("a.png"), PNG_BYTES); 6];
        assert_eq!(
            save_message_pictures(&ledger, &dir.0, &thread, &six),
            Err(PictureError::TooMany { max: 5 })
        );
        // Exactly 5 succeeds.
        let five = vec![(Some("a.png"), PNG_BYTES); 5];
        let saved = save_message_pictures(&ledger, &dir.0, &thread, &five).unwrap();
        assert_eq!(saved.len(), 5);
    }

    #[test]
    fn plain_marker_round_trip_and_sanitize() {
        assert_eq!(sanitize_name("../../dir/bad [name].png", PictureFormat::Png), "bad name.png");
        assert_eq!(sanitize_name("", PictureFormat::Webp), "picture.webp");
        let pics = vec![
            PictureMeta { id: "1".into(), name: "ui.png".into(), format: PictureFormat::Png, size_bytes: 16 },
            PictureMeta { id: "2".into(), name: "err.jpg".into(), format: PictureFormat::Jpeg, size_bytes: 10 },
        ];
        let text = append_markers("Check these:", &pics);
        assert_eq!(text, "Check these:\n\n[Picture 1: ui.png]\n[Picture 2: err.jpg]");
        let parsed = parse_picture_markers(&text);
        assert_eq!(parsed.len(), 2);
        assert_eq!((parsed[0].index, parsed[0].name.as_str()), (1, "ui.png"));
        assert_eq!((parsed[1].index, parsed[1].name.as_str()), (2, "err.jpg"));
        // Already-resolved missing marker is not re-parsed.
        assert!(parse_picture_markers(&format_missing_marker(1, "ui.png")).is_empty());
        // Invalid syntax ignored cleanly.
        assert!(parse_picture_markers("[Picture 0: bad] [Picture x: bad] [Picture 1: ]").is_empty());
    }

    #[test]
    fn seal_unseal_privacy_and_wrong_key_or_id_fails() {
        let dir = TempDir::new("seal");
        let ledger = Ledger::in_memory().unwrap();
        let other = Ledger::in_memory().unwrap();
        let secret_marker = b"SUPER_SECRET_PIXELS_12345";
        let mut payload = PNG_BYTES.to_vec();
        payload.extend_from_slice(secret_marker);

        let meta = save_picture(&ledger, &dir.0, Some("secret-shot.png"), &payload).unwrap();
        let path = blob_path(&dir.0, &meta.id).unwrap();
        let on_disk = fs::read(&path).unwrap();
        assert!(!on_disk.windows(secret_marker.len()).any(|w| w == secret_marker), "plaintext leaked");
        assert!(!on_disk.windows(b"secret-shot".len()).any(|w| w == b"secret-shot"), "filename leaked");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // Round-trips with same ledger and id.
        let loaded = load_picture(&ledger, &dir.0, &meta.id).unwrap().unwrap();
        assert_eq!(loaded.meta, meta);
        assert_eq!(loaded.bytes, payload);

        // Wrong ledger key fails.
        assert_eq!(load_picture(&other, &dir.0, &meta.id), Err(PictureError::Corrupt));

        // Swapping file under another id fails AAD verification.
        let other_id = "000000000000000000000000000000ff";
        fs::copy(&path, blob_path(&dir.0, other_id).unwrap()).unwrap();
        assert_eq!(load_picture(&ledger, &dir.0, other_id), Err(PictureError::Corrupt));

        // Path traversal refused.
        assert_eq!(blob_path(&dir.0, "../evil"), Err(PictureError::InvalidId));

        // Missing file returns Ok(None).
        assert_eq!(load_picture(&ledger, &dir.0, "deadbeef"), Ok(None));

        // Domain separation: compact seal cannot open as picture.
        let cross = ledger.close_compact(&ThreadId("thread-x".into()), b"KSPIC1\0").unwrap();
        let cross_id = "crossid";
        fs::write(blob_path(&dir.0, cross_id).unwrap(), cross).unwrap();
        assert_eq!(load_picture(&ledger, &dir.0, cross_id), Err(PictureError::Corrupt));
    }

    #[test]
    fn missing_file_fallback_note_and_last_two_retention() {
        let dir = TempDir::new("resolve");
        let ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread-resolve".into());

        // Turn 1 has 3 pictures, Turn 2 has 1 new picture (4 total).
        let t1_pics = save_message_pictures(
            &ledger,
            &dir.0,
            &thread,
            &[(Some("one.png"), PNG_BYTES), (Some("two.jpg"), JPEG_BYTES), (Some("three.webp"), WEBP_BYTES)],
        )
        .unwrap();
        let t2_pic = save_picture(&ledger, &dir.0, Some("four.png"), PNG_BYTES).unwrap();
        let mut idx = load_index(&ledger, &dir.0, &thread).unwrap();
        idx.push(1, &t2_pic);
        save_index(&ledger, &dir.0, &thread, &idx).unwrap();

        // Delete picture 2 from disk to test missing-file fallback.
        fs::remove_file(blob_path(&dir.0, &t1_pics[1].id).unwrap()).unwrap();

        let mut req = make_request(vec![
            user_msg(&append_markers("First look", &t1_pics)),
            asst_msg("Saw them."),
            user_msg(&append_markers("And now this", &[t2_pic])),
        ]);
        resolve_pictures_for_request(&ledger, &dir.0, &thread, &mut req, true);

        // Earlier turn (msg 0): picture 1 keeps plain marker only (beyond last-2 window);
        // picture 2 is in last-2 window but missing on disk -> missing-file note;
        // picture 3 is in last-2 window and present -> Part::Image.
        let m0_parts = &req.messages[0].parts;
        let m0_images: Vec<&str> = m0_parts
            .iter()
            .filter_map(|p| if let Part::Image { name, .. } = p { Some(name.as_str()) } else { None })
            .collect();
        let m0_text: String = m0_parts
            .iter()
            .filter_map(|p| if let Part::Text(t) = p { Some(t.as_str()) } else { None })
            .collect();
        assert_eq!(m0_images, vec!["three.webp"]);
        assert!(m0_text.contains("[Picture 1: one.png]"), "{m0_text}");
        assert!(m0_text.contains("[Picture 2: two.jpg — file missing]"), "{m0_text}");

        // Current turn (msg 2): picture 4 IS sent as Part::Image.
        let m2_images: Vec<&str> = req.messages[2]
            .parts
            .iter()
            .filter_map(|p| if let Part::Image { name, .. } = p { Some(name.as_str()) } else { None })
            .collect();
        assert_eq!(m2_images, vec!["four.png"]);

        // Non-vision model leaves markers completely untouched.
        let mut plain_req = make_request(vec![user_msg("[Picture 1: one.png]")]);
        resolve_pictures_for_request(&ledger, &dir.0, &thread, &mut plain_req, false);
        assert_eq!(plain_req.messages[0].parts, vec![Part::Text("[Picture 1: one.png]".into())]);

        // Cleanup deletes blobs and index.
        delete_thread_pictures(&ledger, &dir.0, &thread).unwrap();
        assert!(load_index(&ledger, &dir.0, &thread).unwrap().entries.is_empty());
        assert_eq!(load_picture(&ledger, &dir.0, &t1_pics[0].id).unwrap(), None);
    }

    #[test]
    fn branch_shares_blobs_refcount_safe_delete_and_edit_reload() {
        let dir = TempDir::new("branch-refcount");
        let ledger = Ledger::in_memory().unwrap();
        let parent = ThreadId("parent-thread".into());
        let branch = ThreadId("branch-thread".into());

        let meta_early = save_picture(&ledger, &dir.0, Some("early.png"), PNG_BYTES).unwrap();
        let meta_late = save_picture(&ledger, &dir.0, Some("late.jpg"), JPEG_BYTES).unwrap();
        let mut p_idx = PictureIndex::default();
        p_idx.push_at(Some(2), 1, &meta_early);
        p_idx.push_at(Some(10), 1, &meta_late);
        save_index(&ledger, &dir.0, &parent, &p_idx).unwrap();

        // Branch at seq 5: only meta_early copies over; meta_late stays parent-only.
        let copied = copy_thread_picture_index_for_branch(&ledger, &dir.0, &parent, &branch, Some(5)).unwrap();
        assert_eq!(copied, 1);
        let b_idx = load_index(&ledger, &dir.0, &branch).unwrap();
        assert_eq!(b_idx.entries.len(), 1);
        assert_eq!(b_idx.entries[0].id, meta_early.id);

        // Edit reload strips markers cleanly and returns the picture bytes.
        let msg = append_markers("Please check this screenshot", std::slice::from_ref(&meta_early));
        let (clean, reloaded) = load_pictures_for_message_edit(&ledger, &dir.0, &branch, &msg);
        assert_eq!(clean, "Please check this screenshot");
        assert_eq!(reloaded.len(), 1);
        assert_eq!((reloaded[0].0.as_str(), reloaded[0].1.as_slice()), ("early.png", PNG_BYTES));

        // Inline marker and marker-only messages clean up neatly.
        let (inline_clean, _) = load_pictures_for_message_edit(&ledger, &dir.0, &branch, "Before [Picture 1: early.png] after");
        assert_eq!(inline_clean, "Before after");
        let (only_clean, _) = load_pictures_for_message_edit(&ledger, &dir.0, &branch, "[Picture 1: early.png]");
        assert_eq!(only_clean, "");

        // Delete parent thread: shared blob (meta_early) survives for branch; parent-only (meta_late) is deleted.
        delete_thread_pictures(&ledger, &dir.0, &parent).unwrap();
        assert_eq!(load_picture(&ledger, &dir.0, &meta_late.id).unwrap(), None);
        assert!(load_picture(&ledger, &dir.0, &meta_early.id).unwrap().is_some());

        // Delete branch thread: now meta_early has zero references and IS deleted.
        delete_thread_pictures(&ledger, &dir.0, &branch).unwrap();
        assert_eq!(load_picture(&ledger, &dir.0, &meta_early.id).unwrap(), None);

        // Corrupt unrelated index makes delete fail closed (zero blobs deleted).
        let keep_pic = save_picture(&ledger, &dir.0, Some("keep.png"), PNG_BYTES).unwrap();
        let thr_a = ThreadId("thr-a".into());
        let mut idx_a = PictureIndex::default();
        idx_a.push(1, &keep_pic);
        save_index(&ledger, &dir.0, &thr_a, &idx_a).unwrap();
        fs::write(index_path(&dir.0, &ThreadId("corrupt-b".into())).unwrap(), b"NOT-SEALED").unwrap();
        assert_eq!(delete_thread_pictures(&ledger, &dir.0, &thr_a), Err(PictureError::Corrupt));
        assert!(load_picture(&ledger, &dir.0, &keep_pic.id).unwrap().is_some());
    }

    #[test]
    fn base64_rfc4648_vectors() {
        for (plain, enc) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(plain), enc);
            assert_eq!(decode_base64(enc).as_deref(), Some(plain));
        }
        assert!(decode_base64("abc").is_none());
        assert!(decode_base64("ab=c").is_none());
    }
}
