//! The colours and sizes of the suite's design rules, light and dark.

use gpui::{Font, FontFallbacks, Hsla, font, rgb};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub bg: Hsla,
    pub surface: Hsla,
    pub raised: Hsla,
    pub text: Hsla,
    pub subtle: Hsla,
    /// Only on `bg` and `surface`.
    pub muted: Hsla,
    pub hairline: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub warning: Hsla,
}

impl Colors {
    pub fn new(dark: bool) -> Colors {
        let c = |hex: u32| Hsla::from(rgb(hex));
        let text = c(if dark { 0xefe9de } else { 0x1f1b16 });
        let (hairline, border) = (text.opacity(0.10), text.opacity(0.22));
        if dark {
            Colors { bg: c(0x161513), surface: c(0x1c1a18), raised: c(0x262421), text, subtle: c(0xaaa398), muted: c(0x8f897f), hairline, border, accent: c(0x5fd4c4), on_accent: c(0x0d201e), warning: c(0xe0a33a) }
        } else {
            Colors { bg: c(0xf7f4ee), surface: c(0xfdfbf7), raised: c(0xefe9df), text, subtle: c(0x5e554a), muted: c(0x6e655a), hairline, border, accent: c(0x0f6b63), on_accent: c(0xffffff), warning: c(0xb45309) }
        }
    }
}

/// Line heights: Hindi needs room above and below, so no text is tighter than 1.4.
pub const BODY_LINE: f32 = 1.55;
pub const COMPACT_LINE: f32 = 1.4;

fn with_hindi(name: &'static str) -> Font {
    let mut f = font(name);
    f.fallbacks = Some(FontFallbacks::from_fonts(
        ["Kohinoor Devanagari", "Devanagari Sangam MN", "Nirmala UI", "Noto Sans Devanagari"].map(String::from).to_vec(),
    ));
    f
}

pub fn ui_font() -> Font {
    with_hindi(if cfg!(windows) { "Segoe UI" } else { ".SystemUIFont" })
}

pub fn code_font() -> Font {
    with_hindi(if cfg!(windows) { "Consolas" } else { "Menlo" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Rgba;

    fn luminance(c: Hsla) -> f32 {
        let Rgba { r, g, b, .. } = c.into();
        let part = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
    }

    #[test]
    fn every_text_can_be_read_where_it_is_used() {
        for dark in [false, true] {
            let c = Colors::new(dark);
            let mut pairs = vec![(c.on_accent, c.accent)];
            for back in [c.bg, c.surface, c.raised] {
                pairs.extend([c.text, c.subtle, c.accent].map(|t| (t, back)));
            }
            // Muted is not for raised surfaces: in the dark theme it is 4.46 there.
            pairs.extend([(c.muted, c.bg), (c.muted, c.surface)]);
            for (front, back) in pairs {
                let (a, b) = (luminance(front), luminance(back));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 4.5, "dark {dark}: {contrast:.2}");
            }
            assert!(c.text != c.bg);
        }
    }
}
