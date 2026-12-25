//! Composer UI helpers for picture attachments (`Spec 09 §2`):
//! pending thumbnail strip, remove `×` buttons, `"Add picture"` trigger,
//! `"Model cannot see pictures"` banner with a one-click vision model switch,
//! and clipboard/file-drop extraction helpers using standard GPUI 0.3.0 APIs.
//!
//! No `src/shell.rs` or `src/field.rs` edits live here; integration uses the
//! public types and render functions exported by this module.

use std::fs;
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

/// Raw validated image tuple returned from clipboard or dropped file paths.
pub type ExtractedPicture = (String, PictureFormat, Vec<u8>);

/// Extracts a supported image (PNG, JPEG, WebP) from a clipboard item, if present.
/// Returns `Ok(None)` when the clipboard holds only text (so normal paste proceeds unchanged).
pub fn extract_image_from_clipboard(
    item: &ClipboardItem,
) -> Result<Option<ExtractedPicture>, PictureError> {
    for entry in item.entries() {
        if let ClipboardEntry::Image(image) = entry {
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
    for entry in item.entries() {
        if let ClipboardEntry::ExternalPaths(paths) = entry
            && let Some(first) = read_dropped_paths(&paths.0).into_iter().next()
        {
            return first.map(Some);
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
    fn format_size_displays_clean_units() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1025), "2 KB");
        assert_eq!(format_size(2 * 1024 * 1024), "2.0 MB");
    }
}
