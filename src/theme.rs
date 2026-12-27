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
    /// Diff & status colours (Spec 42 win 12).
    pub added: Hsla,
    pub added_bg: Hsla,
    pub removed: Hsla,
    pub removed_bg: Hsla,
    /// Five quiet code syntax colours (Spec 42 win 2).
    pub syn_kw: Hsla,
    pub syn_str: Hsla,
    pub syn_num: Hsla,
    pub syn_com: Hsla,
    pub syn_name: Hsla,
}

impl Colors {
    pub fn new(dark: bool) -> Colors {
        let c = |hex: u32| Hsla::from(rgb(hex));
        let text = c(if dark { 0xefe9de } else { 0x1f1b16 });
        let (hairline, border) = (text.opacity(0.10), text.opacity(0.22));
        if dark {
            let added = c(0x62c490);
            let removed = c(0xe87a70);
            Colors {
                bg: c(0x161513),
                surface: c(0x1c1a18),
                raised: c(0x262421),
                text,
                subtle: c(0xaaa398),
                muted: c(0x8f897f),
                hairline,
                border,
                accent: c(0x5fd4c4),
                on_accent: c(0x0d201e),
                warning: c(0xe0a33a),
                added,
                added_bg: added.opacity(0.14),
                removed,
                removed_bg: removed.opacity(0.14),
                syn_kw: c(0xc695d6),
                syn_str: c(0x87c79a),
                syn_num: c(0xe0a66e),
                syn_com: c(0x8f897f),
                syn_name: c(0x7ab8db),
            }
        } else {
            let added = c(0x1a6b42);
            let removed = c(0xa33329);
            Colors {
                bg: c(0xf7f4ee),
                surface: c(0xfdfbf7),
                raised: c(0xefe9df),
                text,
                subtle: c(0x5e554a),
                muted: c(0x6e655a),
                hairline,
                border,
                accent: c(0x0f6b63),
                on_accent: c(0xffffff),
                warning: c(0xb45309),
                added,
                added_bg: added.opacity(0.11),
                removed,
                removed_bg: removed.opacity(0.11),
                syn_kw: c(0x7c3b80),
                syn_str: c(0x1f6b47),
                syn_num: c(0x9a4f12),
                syn_com: c(0x6e655a),
                syn_name: c(0x1d557a),
            }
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
            // Diff & syntax tokens on surface must stay readable (>= 4.5:1).
            pairs.extend([
                (c.added, c.surface),
                (c.removed, c.surface),
                (c.syn_kw, c.surface),
                (c.syn_str, c.surface),
                (c.syn_num, c.surface),
                (c.syn_com, c.surface),
                (c.syn_name, c.surface),
            ]);
            for (front, back) in pairs {
                let (a, b) = (luminance(front), luminance(back));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 4.5, "dark {dark}: {contrast:.2}");
            }
            assert!(c.text != c.bg);
        }
    }
}
