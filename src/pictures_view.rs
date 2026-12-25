//! Composer UI helpers for picture attachments (`Spec 09 §2`):
//! pending thumbnail strip, remove `×` buttons, `"Add picture"` trigger,
//! `"Model cannot see pictures"` banner with a one-click vision model switch,
//! and clipboard/file-drop extraction helpers using standard GPUI 0.3.0 APIs.
//!
//! No `src/shell.rs` or `src/field.rs` edits live here; integration uses the
//! public types and render functions exported by this module.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, ClipboardEntry, ClipboardItem, Div, ElementId, Image, ImageFormat, InteractiveElement,
    ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    img, px,
};
use ks_code_core::ledger::ModelRef;
use ks_code_core::pictures::{
    MAX_BYTES, MAX_PICTURES_PER_MESSAGE, PictureError, PictureFormat, sanitize_name,
};

use crate::strings::{Language, Texts};
use crate::theme::Colors;

/// A validated picture staged in the composer before sending.
#[derive(Clone, Debug)]
pub struct PendingPicture {
    pub name: String,
    pub format: PictureFormat,
    pub bytes: Vec<u8>,
    pub thumbnail: Arc<Image>,
}

/// Converts a core [`PictureFormat`] to GPUI's [`ImageFormat`].
pub const fn to_gpui_format(format: PictureFormat) -> ImageFormat {
    match format {
        PictureFormat::Png => ImageFormat::Png,
        PictureFormat::Jpeg => ImageFormat::Jpeg,
        PictureFormat::Webp => ImageFormat::Webp,
    }
}

/// Converts a GPUI [`ImageFormat`] to core [`PictureFormat`] when supported.
pub const fn from_gpui_format(format: ImageFormat) -> Option<PictureFormat> {
    match format {
        ImageFormat::Png => Some(PictureFormat::Png),
        ImageFormat::Jpeg => Some(PictureFormat::Jpeg),
        ImageFormat::Webp => Some(PictureFormat::Webp),
        _ => None,
    }
}

/// Holds up to [`MAX_PICTURES_PER_MESSAGE`] pictures staged for the next composer message.
#[derive(Clone, Debug, Default)]
pub struct PendingPictures {
    items: Vec<PendingPicture>,
    last_error: Option<PictureError>,
}

impl PendingPictures {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[PendingPicture] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn last_error(&self) -> Option<&PictureError> {
        self.last_error.as_ref()
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub fn set_error(&mut self, err: PictureError) {
        self.last_error = Some(err);
    }

    /// Validates and appends a picture if under the 5-picture cap and 5 MB limit.
    pub fn add(&mut self, filename: Option<&str>, bytes: Vec<u8>) -> Result<(), PictureError> {
        if self.items.len() >= MAX_PICTURES_PER_MESSAGE {
            let err = PictureError::TooMany { max: MAX_PICTURES_PER_MESSAGE };
            self.last_error = Some(err.clone());
            return Err(err);
        }
        let format = match PictureFormat::verify(&bytes, filename) {
            Ok(f) => f,
            Err(err) => {
                self.last_error = Some(err.clone());
                return Err(err);
            }
        };
        let name = sanitize_name(filename.unwrap_or(""), format);
        let thumbnail = Arc::new(Image::from_bytes(to_gpui_format(format), bytes.clone()));
        self.items.push(PendingPicture { name, format, bytes, thumbnail });
        self.last_error = None;
        Ok(())
    }

    /// Adds pictures read from dropped or picked file paths, stopping at the first error or cap.
    pub fn add_paths(&mut self, paths: &[PathBuf]) -> usize {
        let mut added = 0usize;
        for result in read_dropped_paths(paths) {
            match result {
                Ok((name, _fmt, bytes)) => match self.add(Some(&name), bytes) {
                    Ok(()) => added += 1,
                    Err(_) => break,
                },
                Err(err) => {
                    self.last_error = Some(err);
                    if added == 0 {
                        break;
                    }
                }
            }
        }
        added
    }

    /// Removes the picture at `index`, returning `true` if removed.
    pub fn remove(&mut self, index: usize) -> bool {
        if index < self.items.len() {
            self.items.remove(index);
            self.last_error = None;
            true
        } else {
            false
        }
    }

    /// Clears all staged pictures and any inline error.
    pub fn clear(&mut self) {
        self.items.clear();
        self.last_error = None;
    }

    /// Borrows staged items in the shape expected by `ks_code_core::pictures::save_message_pictures`.
    pub fn as_save_slice(&self) -> Vec<(Option<&str>, &[u8])> {
        self.items
            .iter()
            .map(|p| (Some(p.name.as_str()), p.bytes.as_slice()))
            .collect()
    }
}

/// Maximum raw BMP clipboard/file size accepted before decoding to PNG (64 MB covers 5K screenshots).
const MAX_RAW_BMP_BYTES: usize = 64 * 1024 * 1024;

/// Decodes BMP image bytes (e.g. Windows Print Screen clipboard) and re-encodes as PNG,
/// verifying the resulting PNG stays within [`MAX_BYTES`] (5 MB).
pub fn encode_bmp_to_png(bmp_bytes: &[u8]) -> Result<Vec<u8>, PictureError> {
    if bmp_bytes.is_empty() {
        return Err(PictureError::Empty);
    }
    if bmp_bytes.len() > MAX_RAW_BMP_BYTES {
        return Err(PictureError::TooLarge {
            size: bmp_bytes.len(),
            max: MAX_RAW_BMP_BYTES,
        });
    }
    let decoded = image::load_from_memory_with_format(bmp_bytes, image::ImageFormat::Bmp)
        .map_err(|_| PictureError::Corrupt)?;
    let mut png_bytes = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .map_err(|_| PictureError::Corrupt)?;
    PictureFormat::verify(&png_bytes, None)?;
    Ok(png_bytes)
}

fn is_picture_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp"))
}

fn decode_file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .or_else(|| uri.strip_prefix("FILE://"))?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    // Percent-decode UTF-8 sequences cleanly.
    let raw = path_part.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hi = (raw[i + 1] as char).to_digit(16);
            let lo = (raw[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    // Handle Windows file:///C:/... URIs by dropping the leading '/'.
    let normalized = if decoded.len() >= 3
        && decoded.as_bytes()[0] == b'/'
        && decoded.as_bytes()[1].is_ascii_alphabetic()
        && decoded.as_bytes()[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(normalized))
}

fn is_absolute_path_text(line: &str) -> bool {
    line.starts_with('/')
        || line.starts_with("\\\\")
        || (line.len() >= 3
            && line.as_bytes()[0].is_ascii_alphabetic()
            && line.as_bytes()[1] == b':'
            && matches!(line.as_bytes()[2], b'\\' | b'/'))
}

fn is_pure_image_path_text(text: &str, item: &ClipboardItem) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return false;
    }
    let external_paths: Vec<&Path> = item
        .entries()
        .iter()
        .filter_map(|e| {
            if let ClipboardEntry::ExternalPaths(p) = e {
                Some(p.0.iter().map(PathBuf::as_path))
            } else {
                None
            }
        })
        .flatten()
        .collect();
    lines.iter().all(|line| {
        if let Some(p) = decode_file_uri_to_path(line) {
            return is_picture_extension(&p);
        }
        if is_absolute_path_text(line) {
            return is_picture_extension(Path::new(line));
        }
        // Match plain filename/path only when it explicitly corresponds to an ExternalPaths picture entry.
        let line_path = Path::new(line);
        is_picture_extension(line_path)
            && external_paths
                .iter()
                .any(|ep| ep == &line_path || ep.file_name() == line_path.file_name())
    })
}

/// Raw validated image tuple returned from clipboard or dropped file paths.
pub type ExtractedPicture = (String, PictureFormat, Vec<u8>);

/// Extracts a supported image (PNG, JPEG, WebP; or BMP converted to PNG) from a clipboard item.
///
/// Returns `Ok(None)` so `Field` pastes text cleanly when:
/// - the clipboard holds text alongside a picture (e.g. copied Excel/Word cells), or
/// - the clipboard holds a non-picture file path / `file://` URI (e.g. `.rs`, `.txt`, `.pdf`).
///
/// Only returns `Err(...)` for actual pictures that are too large or corrupt.
pub fn extract_image_from_clipboard(
    item: &ClipboardItem,
) -> Result<Option<ExtractedPicture>, PictureError> {
    // Point 7(a)/(c): check actual ClipboardEntry::String entries (NOT ClipboardItem::text(),
    // which concatenates multiple ExternalPaths with no separator). If there is non-empty text
    // that is NOT purely an image path/URI, prefer pasting text instead of losing it to a picture.
    let string_text: String = item
        .entries()
        .iter()
        .filter_map(|e| {
            if let ClipboardEntry::String(s) = e {
                Some(s.text().as_str())
            } else {
                None
            }
        })
        .collect();
    if !string_text.trim().is_empty() && !is_pure_image_path_text(&string_text, item) {
        return Ok(None);
    }

    for entry in item.entries() {
        if let ClipboardEntry::Image(image) = entry {
            // Point 7(b): convert Windows Print Screen BMP clipboard images to PNG.
            if image.format == ImageFormat::Bmp || image.bytes.starts_with(b"BM") {
                let png_bytes = encode_bmp_to_png(&image.bytes)?;
                return Ok(Some(("clipboard.png".into(), PictureFormat::Png, png_bytes)));
            }
            let Some(format) = from_gpui_format(image.format) else {
                return Err(PictureError::UnsupportedFormat);
            };
            let verified = PictureFormat::verify(&image.bytes, None)?;
            if verified != format {
                return Err(PictureError::FormatMismatch {
                    expected: format,
                    detected: verified,
                });
            }
            let name = format!("clipboard.{}", verified.extension());
            return Ok(Some((name, verified, image.bytes.clone())));
        }
    }

    // Point 7(c): copied non-picture files return Ok(None) so the path pastes as text.
    for entry in item.entries() {
        if let ClipboardEntry::ExternalPaths(paths) = entry {
            for path in &paths.0 {
                if !is_picture_extension(path) {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if ext == "bmp" {
                    let meta = fs::metadata(path).map_err(|e| PictureError::Io(e.to_string()))?;
                    if !meta.is_file() {
                        continue;
                    }
                    if meta.len() == 0 {
                        return Err(PictureError::Empty);
                    }
                    if meta.len() > MAX_RAW_BMP_BYTES as u64 {
                        return Err(PictureError::TooLarge {
                            size: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                            max: MAX_RAW_BMP_BYTES,
                        });
                    }
                    let raw = fs::read(path).map_err(|e| PictureError::Io(e.to_string()))?;
                    let png_bytes = encode_bmp_to_png(&raw)?;
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("picture");
                    let name = sanitize_name(&format!("{stem}.png"), PictureFormat::Png);
                    return Ok(Some((name, PictureFormat::Png, png_bytes)));
                }
                return read_one_path(path).map(Some);
            }
        }
    }
    Ok(None)
}

/// Reads and validates dropped (or picked) image file paths.
/// Checks file size *before* loading bytes into memory so huge files never blow RAM.
pub fn read_dropped_paths(paths: &[PathBuf]) -> Vec<Result<ExtractedPicture, PictureError>> {
    paths.iter().map(|p| read_one_path(p)).collect()
}

fn read_one_path(path: &Path) -> Result<ExtractedPicture, PictureError> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_default();
    let meta = fs::metadata(path).map_err(|e| PictureError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(PictureError::UnsupportedFormat);
    }
    if meta.len() == 0 {
        return Err(PictureError::Empty);
    }
    if meta.len() > MAX_BYTES as u64 {
        let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        return Err(PictureError::TooLarge { size, max: MAX_BYTES });
    }
    let bytes = fs::read(path).map_err(|e| PictureError::Io(e.to_string()))?;
    let format = PictureFormat::verify(&bytes, Some(&filename))?;
    let name = sanitize_name(&filename, format);
    Ok((name, format, bytes))
}

/// Formats a byte count cleanly (`"14 KB"`, `"2.4 MB"`).
pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        let tenths = (bytes as u64 * 10).div_ceil(1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

/// Renders the composer attachment strip: pending thumbnails with remove `×` buttons,
/// the `"Add picture"` button (while under the 5-picture cap), and any inline error note.
pub fn render_attachment_strip<FR, FA>(
    pending: &PendingPictures,
    l: Language,
    c: Colors,
    on_remove: FR,
    on_add: FA,
) -> Stateful<Div>
where
    FR: Fn(usize, &mut Window, &mut App) + Clone + 'static,
    FA: Fn(&mut Window, &mut App) + Clone + 'static,
{
    let mut row = div()
        .id("pictures-strip")
        .role(Role::Region)
        .aria_label(l.t("pictures.strip_aria"))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2();

    for (idx, pic) in pending.items().iter().enumerate() {
        let remove_cb = on_remove.clone();
        let name: SharedString = pic.name.clone().into();
        let size: SharedString = format_size(pic.bytes.len()).into();
        let remove_aria = l.with("pictures.remove_aria", "name", &pic.name);
        row = row.child(
            div()
                .id(ElementId::Name(format!("picture-chip-{idx}").into()))
                .flex()
                .items_center()
                .gap_2()
                .pl_1()
                .pr_2()
                .py_1()
                .rounded(px(8.))
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .child(
                    img(pic.thumbnail.clone())
                        .w(px(36.))
                        .h(px(36.))
                        .rounded(px(6.))
                        .flex_none(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .max_w(px(140.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c.text)
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(c.subtle)
                                .child(size),
                        ),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("picture-remove-{idx}").into()))
                        .role(Role::Button)
                        .aria_label(remove_aria)
                        .px_1()
                        .rounded(px(4.))
                        .text_size(px(14.))
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| remove_cb(idx, window, cx))
                        .child("×"),
                ),
        );
    }

    if pending.len() < MAX_PICTURES_PER_MESSAGE {
        let add_cb = on_add;
        row = row.child(
            div()
                .id("pictures-add")
                .role(Role::Button)
                .aria_label(l.t("pictures.add_aria"))
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .text_size(px(12.))
                .text_color(c.text)
                .cursor_pointer()
                .on_click(move |_, window, cx| add_cb(window, cx))
                .child(l.t("pictures.add")),
        );
    }

    let mut wrap = div()
        .id("pictures-strip-wrap")
        .flex()
        .flex_col()
        .gap_1()
        .child(row);

    if let Some(err) = pending.last_error() {
        wrap = wrap.child(
            div()
                .id("pictures-error")
                .role(Role::Alert)
                .text_size(px(12.))
                .text_color(c.warning)
                .child(l.t(err.message_key())),
        );
    }

    wrap
}

/// Renders a warning banner above the composer when pictures are attached but the active model
/// has `sees == false`. Offers a one-click switch to `suggestion` when available.
pub fn render_cannot_see_banner<FS>(
    has_pictures: bool,
    current_model_sees: bool,
    suggestion: Option<(ModelRef, String)>,
    l: Language,
    c: Colors,
    on_switch: FS,
) -> Option<Stateful<Div>>
where
    FS: Fn(ModelRef, &mut Window, &mut App) + Clone + 'static,
{
    if !has_pictures || current_model_sees {
        return None;
    }
    let mut banner = div()
        .id("pictures-cannot-see")
        .role(Role::Alert)
        .aria_label(l.t("pictures.model_cannot_see"))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(c.warning)
        .bg(c.raised)
        .child(
            div()
                .text_size(px(12.))
                .text_color(c.text)
                .child(l.t("pictures.model_cannot_see")),
        );

    match suggestion {
        Some((model_ref, label)) => {
            let btn_label = l.with("pictures.switch_model", "model", &label);
            banner = banner.child(
                div()
                    .id("pictures-switch-vision-model")
                    .role(Role::Button)
                    .aria_label(btn_label.clone())
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .bg(c.accent)
                    .text_size(px(12.))
                    .text_color(c.on_accent)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| on_switch(model_ref.clone(), window, cx))
                    .child(btn_label),
            );
        }
        None => {
            banner = banner.child(
                div()
                    .text_size(px(12.))
                    .text_color(c.subtle)
                    .child(l.t("pictures.no_vision_model")),
            );
        }
    }
    Some(banner)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_BYTES: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
    ];
    const JPEG_BYTES: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

    #[test]
    fn pending_pictures_enforces_cap_and_remove() {
        let mut pending = PendingPictures::new();
        for i in 0..5 {
            pending.add(Some(&format!("shot-{i}.png")), PNG_BYTES.to_vec()).unwrap();
        }
        assert_eq!(pending.len(), 5);
        assert_eq!(
            pending.add(Some("extra.png"), PNG_BYTES.to_vec()),
            Err(PictureError::TooMany { max: 5 })
        );
        assert!(pending.last_error().is_some());
        assert!(pending.remove(2));
        assert_eq!(pending.len(), 4);
        assert!(pending.last_error().is_none());
        pending.add(Some("ok.jpg"), JPEG_BYTES.to_vec()).unwrap();
        assert_eq!(pending.len(), 5);
        pending.clear();
        assert!(pending.is_empty());
    }

    #[test]
    fn clipboard_extracts_image_and_ignores_plain_text() {
        let text_item = ClipboardItem::new_string("hello".into());
        assert_eq!(extract_image_from_clipboard(&text_item), Ok(None));

        let img = Image::from_bytes(ImageFormat::Png, PNG_BYTES.to_vec());
        let img_item = ClipboardItem::new_image(&img);
        let (name, fmt, bytes) = extract_image_from_clipboard(&img_item).unwrap().unwrap();
        assert_eq!((name.as_str(), fmt, bytes.as_slice()), ("clipboard.png", PictureFormat::Png, PNG_BYTES));

        let gif = Image::from_bytes(ImageFormat::Gif, b"GIF89a".to_vec());
        assert_eq!(
            extract_image_from_clipboard(&ClipboardItem::new_image(&gif)),
            Err(PictureError::UnsupportedFormat)
        );
    }

    #[test]
    fn read_dropped_paths_validates_extension_magic_and_size() {
        let dir = std::env::temp_dir().join(format!("ks-pictures-view-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let good = dir.join("ok.png");
        fs::write(&good, PNG_BYTES).unwrap();
        let bad_ext = dir.join("bad.png");
        fs::write(&bad_ext, JPEG_BYTES).unwrap();
        let big = dir.join("big.png");
        fs::write(&big, vec![0u8; MAX_BYTES + 1]).unwrap();

        let res = read_dropped_paths(&[good, bad_ext, big]);
        assert!(matches!(&res[0], Ok((n, PictureFormat::Png, _)) if n == "ok.png"));
        assert!(matches!(res[1], Err(PictureError::FormatMismatch { .. })));
        assert!(matches!(res[2], Err(PictureError::TooLarge { .. })));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_prefers_text_over_image_for_excel_and_word() {
        let img = Image::from_bytes(ImageFormat::Png, PNG_BYTES.to_vec());
        // Simulates Excel/Word putting both text cells and a raster snapshot on the clipboard.
        let mut entries = ClipboardItem::new_string("A1\tB1\n1\t2".into()).entries;
        entries.push(ClipboardEntry::Image(img.clone()));
        let combined = ClipboardItem { entries };
        assert_eq!(extract_image_from_clipboard(&combined), Ok(None));

        // Plain image file URI paired with image still extracts the picture.
        let mut uri_entries = ClipboardItem::new_string("file:///tmp/my%20shot.png".into()).entries;
        uri_entries.push(ClipboardEntry::Image(img));
        let uri_item = ClipboardItem { entries: uri_entries };
        let got = extract_image_from_clipboard(&uri_item).unwrap().unwrap();
        assert_eq!(got.1, PictureFormat::Png);
    }

    #[test]
    fn clipboard_converts_bmp_to_png() {
        // Minimal valid 2x2 24-bit uncompressed BMP (14-byte file header + 40-byte DIB + 16-byte rows).
        let mut bmp = Vec::new();
        let file_size: u32 = 14 + 40 + 16;
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes()); // reserved
        bmp.extend_from_slice(&54u32.to_le_bytes()); // pixel offset
        // BITMAPINFOHEADER
        bmp.extend_from_slice(&40u32.to_le_bytes()); // header size
        bmp.extend_from_slice(&2i32.to_le_bytes()); // width
        bmp.extend_from_slice(&2i32.to_le_bytes()); // height
        bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
        bmp.extend_from_slice(&24u16.to_le_bytes()); // bpp
        bmp.extend_from_slice(&0u32.to_le_bytes()); // compression (BI_RGB)
        bmp.extend_from_slice(&16u32.to_le_bytes()); // image size
        bmp.extend_from_slice(&[0u8; 16]); // ppm + colors
        // 2 rows x (2 pixels * 3 bytes + 2 bytes padding = 8 bytes)
        bmp.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);

        let item = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Bmp, bmp));
        let (name, fmt, png_bytes) = extract_image_from_clipboard(&item).unwrap().unwrap();
        assert_eq!(name, "clipboard.png");
        assert_eq!(fmt, PictureFormat::Png);
        assert_eq!(PictureFormat::detect_magic(&png_bytes), Some(PictureFormat::Png));
    }

    #[test]
    fn clipboard_ignores_non_picture_files_and_errors_on_oversized_picture() {
        let dir = std::env::temp_dir().join(format!("ks-pictures-clip-7c-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let code_file = dir.join("main.rs");
        fs::write(&code_file, b"fn main() {}").unwrap();
        let txt_uri = ClipboardItem::new_string("file:///tmp/notes.txt".into());
        assert_eq!(extract_image_from_clipboard(&txt_uri), Ok(None));

        let non_pic = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                [code_file.clone()].into_iter().collect(),
            ))],
        };
        assert_eq!(extract_image_from_clipboard(&non_pic), Ok(None));

        // Non-picture followed by valid picture extracts the picture.
        let good_pic = dir.join("shot.png");
        fs::write(&good_pic, PNG_BYTES).unwrap();
        let mixed = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                [code_file, good_pic].into_iter().collect(),
            ))],
        };
        let (name, fmt, _) = extract_image_from_clipboard(&mixed).unwrap().unwrap();
        assert_eq!((name.as_str(), fmt), ("shot.png", PictureFormat::Png));

        // Oversized real picture still returns TooLarge error.
        let huge_pic = dir.join("huge.png");
        fs::write(&huge_pic, vec![0u8; MAX_BYTES + 1]).unwrap();
        let huge_item = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                [huge_pic].into_iter().collect(),
            ))],
        };
        assert!(matches!(
            extract_image_from_clipboard(&huge_item),
            Err(PictureError::TooLarge { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_size_displays_clean_units() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1025), "2 KB");
        assert_eq!(format_size(2 * 1024 * 1024), "2.0 MB");
    }
}
