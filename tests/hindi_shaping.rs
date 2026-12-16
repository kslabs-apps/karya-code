//! How the system's Hindi fonts are shaped, wrapped and drawn (`specs/spike-gpui-devanagari.md`),
//! without a window.
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Instant;

use gpui::{
    DevicePixels, Font, FontFallbacks, FontRun, Hsla, LineFragment, Pixels, PlatformTextSystem,
    Point, RenderGlyphParams, SharedString, TextRun, TextSystem, WindowTextSystem, black, font,
    px,
};
use ks_code_core::text::{
    D56_PROBE_CASES, contains_devanagari, grapheme_boundary_offsets, recommended_line_height,
    snap_to_grapheme_boundary,
};

#[derive(Debug, Clone)]
pub struct CursorCheck {
    pub boundary_byte: usize,
    pub x_px: f32,
    pub roundtrip_closest_byte: usize,
    pub roundtrip_on_grapheme_boundary: bool,
    pub snapped_roundtrip_byte: usize,
}

#[derive(Debug, Clone)]
pub struct ProbeCaseResult {
    pub id: String,
    pub text: String,
    pub scalar_count: usize,
    pub grapheme_count: usize,
    pub glyph_count: usize,
    pub run_count: usize,
    pub notdef_glyph_count: usize,
    pub has_reordered_indices: bool,
    pub glyph_indices: Vec<usize>,
    pub glyph_ids: Vec<u32>,
    pub shaped_width_px: f32,
    pub wrap_120_lines: usize,
    pub shape_text_wrap_bytes: Vec<usize>,
    pub shape_text_wraps_valid_graphemes: bool,
    pub line_wrapper_wrap_bytes: Vec<usize>,
    pub line_wrapper_wraps_valid_graphemes: bool,
    pub rasterized_glyphs: usize,
    pub nonblank_raster_glyphs: usize,
    pub x_for_index_monotonic: bool,
    pub cursor_checks: Vec<CursorCheck>,
    pub recommended_line_height: f32,
}

#[derive(Debug, Clone)]
pub struct ProbeSummary {
    pub platform: &'static str,
    pub devanagari_fonts_found: Vec<String>,
    pub total_shape_time_ms: f64,
    pub cases: Vec<ProbeCaseResult>,
    pub all_non_tofu: bool,
    pub all_line_wrapper_wraps_valid: bool,
    pub all_shape_text_wraps_valid: bool,
    pub all_cursor_x_monotonic: bool,
    pub any_mid_grapheme_roundtrip: bool,
    pub all_snapped_roundtrips_valid: bool,
}

pub fn devanagari_fallback_fonts() -> FontFallbacks {
    FontFallbacks::from_fonts(vec![
        "Kohinoor Devanagari".to_string(),
        "Devanagari Sangam MN".to_string(),
        "ITF Devanagari".to_string(),
        "Nirmala UI".to_string(),
        "Noto Sans Devanagari".to_string(),
    ])
}

pub fn spike_ui_font() -> Font {
    let mut f = font(".SystemUIFont");
    f.fallbacks = Some(devanagari_fallback_fonts());
    f
}

pub fn spike_mono_font() -> Font {
    let primary = if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    };
    let mut f = font(primary);
    f.fallbacks = Some(devanagari_fallback_fonts());
    f
}

pub fn run_probe(platform_text: Arc<dyn PlatformTextSystem>) -> ProbeSummary {
    let text_system = Arc::new(TextSystem::new(platform_text.clone()));
    let window_text = WindowTextSystem::new(text_system.clone());

    let all_fonts = text_system.all_font_names();
    let devanagari_fonts_found: Vec<String> = all_fonts
        .into_iter()
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("devanagari")
                || lower.contains("kohinoor")
                || lower.contains("nirmala")
                || lower.contains("mangal")
                || lower.contains("noto sans")
        })
        .collect();

    let ui_font = spike_ui_font();
    let mono_font = spike_mono_font();
    let font_size: Pixels = px(16.0);
    let color: Hsla = black();

    let start = Instant::now();
    let mut cases = Vec::with_capacity(D56_PROBE_CASES.len());

    for case in D56_PROBE_CASES {
        let chosen_font = if case.id == "mixed-code-comment" {
            mono_font.clone()
        } else {
            ui_font.clone()
        };

        let text_shared = SharedString::from(case.text);
        let run = TextRun {
            len: case.text.len(),
            font: chosen_font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let shaped = window_text.shape_line(
            text_shared.clone(),
            font_size,
            std::slice::from_ref(&run),
            None,
        );

        let mut glyph_indices = Vec::new();
        let mut glyph_ids = Vec::new();
        let mut notdef_glyph_count = 0usize;
        let mut has_reordered_indices = false;
        let mut prev_idx: Option<usize> = None;
        let mut rasterized_glyphs = 0usize;
        let mut nonblank_raster_glyphs = 0usize;

        for shaped_run in &shaped.runs {
            for glyph in shaped_run.glyphs.iter() {
                if let Some(prev) = prev_idx
                    && glyph.index < prev
                {
                    has_reordered_indices = true;
                }
                prev_idx = Some(glyph.index);
                glyph_indices.push(glyph.index);
                glyph_ids.push(glyph.id.0);
                if glyph.id.0 == 0 {
                    notdef_glyph_count += 1;
                }

                let params = RenderGlyphParams {
                    font_id: shaped_run.font_id,
                    glyph_id: glyph.id,
                    font_size,
                    subpixel_variant: Point::default(),
                    scale_factor: 2.0,
                    is_emoji: glyph.is_emoji,
                    subpixel_rendering: false,
                    dilation: 0,
                };
                if let Ok(bounds) = platform_text.glyph_raster_bounds(&params)
                    && bounds.size.width > DevicePixels(0)
                    && bounds.size.height > DevicePixels(0)
                    && let Ok((_size, bytes)) = platform_text.rasterize_glyph(&params, bounds)
                {
                    rasterized_glyphs += 1;
                    if bytes.iter().any(|&b| b > 0) {
                        nonblank_raster_glyphs += 1;
                    }
                }
            }
        }

        let boundaries = grapheme_boundary_offsets(case.text);
        let grapheme_count = boundaries.len().saturating_sub(1);

        let mut cursor_checks = Vec::with_capacity(boundaries.len());
        let mut prev_x = -1.0_f32;
        let mut x_for_index_monotonic = true;
        for &b in &boundaries {
            let x = shaped.x_for_index(b);
            let x_px = f32::from(x);
            if x_px + 0.001 < prev_x {
                x_for_index_monotonic = false;
            }
            prev_x = x_px;

            let closest = shaped.closest_index_for_x(x);
            let on_boundary = boundaries.contains(&closest);
            let snapped = snap_to_grapheme_boundary(case.text, closest);
            cursor_checks.push(CursorCheck {
                boundary_byte: b,
                x_px,
                roundtrip_closest_byte: closest,
                roundtrip_on_grapheme_boundary: on_boundary,
                snapped_roundtrip_byte: snapped,
            });
        }

        let wrapped = window_text
            .shape_text(text_shared, font_size, &[run], Some(px(120.0)), None)
            .unwrap_or_default();
        let mut wrap_120_lines = 0usize;
        let mut shape_text_wrap_bytes = Vec::new();
        let mut shape_text_wraps_valid_graphemes = true;
        for wline in &wrapped {
            wrap_120_lines += 1 + wline.wrap_boundaries.len();
            for wb in &wline.wrap_boundaries {
                let byte_ix = wline.unwrapped_layout.runs[wb.run_ix].glyphs[wb.glyph_ix].index;
                shape_text_wrap_bytes.push(byte_ix);
                if !case.text.is_char_boundary(byte_ix) || !boundaries.contains(&byte_ix) {
                    shape_text_wraps_valid_graphemes = false;
                }
            }
        }

        let mut line_wrapper_wrap_bytes = Vec::new();
        let mut line_wrapper_wraps_valid_graphemes = true;
        {
            let mut wrapper = text_system.line_wrapper(chosen_font.clone(), font_size);
            let fragments = [LineFragment::Text { text: case.text }];
            for wb in wrapper.wrap_line(&fragments, px(42.0), gpui::IndentAdjustment::NoIndent) {
                line_wrapper_wrap_bytes.push(wb.ix);
                if !case.text.is_char_boundary(wb.ix) || !boundaries.contains(&wb.ix) {
                    line_wrapper_wraps_valid_graphemes = false;
                }
            }
        }

        let resolved_font_id = text_system.resolve_font(&chosen_font);
        let _direct_layout = platform_text.layout_line(
            case.text,
            font_size,
            &[FontRun {
                len: case.text.len(),
                font_id: resolved_font_id,
            }],
        );

        cases.push(ProbeCaseResult {
            id: case.id.to_string(),
            text: case.text.to_string(),
            scalar_count: case.text.chars().count(),
            grapheme_count,
            glyph_count: glyph_ids.len(),
            run_count: shaped.runs.len(),
            notdef_glyph_count,
            has_reordered_indices,
            glyph_indices,
            glyph_ids,
            shaped_width_px: f32::from(shaped.width()),
            wrap_120_lines,
            shape_text_wrap_bytes,
            shape_text_wraps_valid_graphemes,
            line_wrapper_wrap_bytes,
            line_wrapper_wraps_valid_graphemes,
            rasterized_glyphs,
            nonblank_raster_glyphs,
            x_for_index_monotonic,
            cursor_checks,
            recommended_line_height: recommended_line_height(
                case.text,
                !contains_devanagari(case.text),
            ),
        });
    }

    let total_shape_time_ms = start.elapsed().as_secs_f64() * 1000.0;
    let all_non_tofu = cases.iter().all(|c| c.notdef_glyph_count == 0);
    let all_line_wrapper_wraps_valid = cases.iter().all(|c| c.line_wrapper_wraps_valid_graphemes);
    let all_shape_text_wraps_valid = cases.iter().all(|c| c.shape_text_wraps_valid_graphemes);
    let all_cursor_x_monotonic = cases.iter().all(|c| c.x_for_index_monotonic);
    let any_mid_grapheme_roundtrip = cases.iter().any(|c| {
        c.cursor_checks
            .iter()
            .any(|chk| !chk.roundtrip_on_grapheme_boundary)
    });
    let all_snapped_roundtrips_valid = cases.iter().all(|c| {
        let boundaries = grapheme_boundary_offsets(&c.text);
        c.cursor_checks
            .iter()
            .all(|chk| boundaries.contains(&chk.snapped_roundtrip_byte))
    });

    let platform = if cfg!(target_os = "macos") {
        "macos-coretext"
    } else if cfg!(target_os = "windows") {
        "windows-directwrite"
    } else {
        "other"
    };

    ProbeSummary {
        platform,
        devanagari_fonts_found,
        total_shape_time_ms,
        cases,
        all_non_tofu,
        all_line_wrapper_wraps_valid,
        all_shape_text_wraps_valid,
        all_cursor_x_monotonic,
        any_mid_grapheme_roundtrip,
        all_snapped_roundtrips_valid,
    }
}

mod tests {
    use super::*;

    fn apple_probe() -> ProbeSummary {
        let platform_text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
        run_probe(platform_text)
    }

    #[test]
    fn devanagari_shapes_without_tofu_or_blank_glyphs() {
        let summary = apple_probe();
        assert!(
            !summary.devanagari_fonts_found.is_empty(),
            "expected system Devanagari fonts on macOS"
        );
        assert!(
            summary.all_non_tofu,
            "found .notdef glyph 0 in probe: {:?}",
            summary.cases
        );
        for case in &summary.cases {
            assert!(case.glyph_count > 0, "{} produced zero glyphs", case.id);
            assert!(
                case.nonblank_raster_glyphs > 0,
                "{} produced no non-blank rasterized glyphs",
                case.id
            );
        }
    }

    #[test]
    fn kshatriya_and_computer_form_conjunct_ligatures() {
        let summary = apple_probe();
        let kshatriya = summary
            .cases
            .iter()
            .find(|c| c.id == "kshatriya-conjuncts")
            .unwrap();
        assert!(
            kshatriya.glyph_count < kshatriya.scalar_count,
            "expected conjunct reduction for क्षत्रिय, got {} glyphs for {} scalars",
            kshatriya.glyph_count,
            kshatriya.scalar_count
        );

        let computer = summary
            .cases
            .iter()
            .find(|c| c.id == "computer-half-form")
            .unwrap();
        assert!(
            computer.glyph_count < computer.scalar_count,
            "expected half-form reduction for कम्प्यूटर, got {} glyphs for {} scalars",
            computer.glyph_count,
            computer.scalar_count
        );
    }

    #[test]
    fn line_wrapper_and_snapped_cursor_respect_grapheme_clusters() {
        let summary = apple_probe();
        assert!(
            summary.all_line_wrapper_wraps_valid,
            "gpui LineWrapper split inside a Devanagari grapheme cluster"
        );
        assert!(
            summary.all_cursor_x_monotonic,
            "x_for_index moved backwards across grapheme boundaries"
        );
        assert!(
            summary.all_snapped_roundtrips_valid,
            "snapped cursor round-trip landed off a grapheme boundary"
        );
    }
}
