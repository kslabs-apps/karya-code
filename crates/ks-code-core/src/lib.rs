//! Decoupled core primitives for Karya Code (`ks-code`).
//!
//! Intentionally independent of `gpui` so the canonical thread ledger,
//! grapheme/cursor invariants, and provider abstractions stay frontend-swappable.

use unicode_segmentation::UnicodeSegmentation;

/// Canonical D56 Devanagari shaping and cursor verification corpus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevanagariProbeCase {
    pub id: &'static str,
    pub text: &'static str,
    pub expects_conjunct_or_matra: bool,
}

/// Required D56 verification cases covering left-reordering matras,
/// multi-codepoint conjuncts, half-forms, and mixed Latin+Devanagari code lines.
pub const D56_PROBE_CASES: &[DevanagariProbeCase] = &[
    DevanagariProbeCase {
        id: "hindi-matra-reorder",
        text: "हिन्दी",
        expects_conjunct_or_matra: true,
    },
    DevanagariProbeCase {
        id: "kshatriya-conjuncts",
        text: "क्षत्रिय",
        expects_conjunct_or_matra: true,
    },
    DevanagariProbeCase {
        id: "namaste-conjunct",
        text: "नमस्ते",
        expects_conjunct_or_matra: true,
    },
    DevanagariProbeCase {
        id: "computer-half-form",
        text: "कम्प्यूटर",
        expects_conjunct_or_matra: true,
    },
    DevanagariProbeCase {
        id: "mixed-code-comment",
        text: "// हिन्दी टिप्पणी: let x = \"क्ष\";",
        expects_conjunct_or_matra: true,
    },
    DevanagariProbeCase {
        id: "bilingual-ui-action",
        text: "फ़ाइल खोलें — Workspace Worktree (2 items)",
        expects_conjunct_or_matra: false,
    },
];

/// Returns `true` if `text` contains any Unicode character in the Devanagari
/// or Devanagari Extended blocks.
pub fn contains_devanagari(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c as u32, 0x0900..=0x097F | 0xA8E0..=0xA8FF | 0x11B00..=0x11B5F))
}

/// Enforces `DESIGN.md` section 5 line-height floor for Devanagari vs Latin text:
/// - `1.55` for Devanagari-bearing body/editor lines (matras above shirorekha + subscript u/uu/ra)
/// - `1.30` minimum for compact controls containing Devanagari
/// - `1.35` default for Latin code lines.
pub fn recommended_line_height(text: &str, compact: bool) -> f32 {
    if contains_devanagari(text) {
        if compact { 1.30 } else { 1.55 }
    } else if compact {
        1.25
    } else {
        1.35
    }
}

/// Returns sorted UTF-8 byte offsets of all extended grapheme cluster boundaries
/// in `text`, always starting with `0` and ending with `text.len()`.
pub fn grapheme_boundary_offsets(text: &str) -> Vec<usize> {
    let mut offsets: Vec<usize> = text.grapheme_indices(true).map(|(idx, _)| idx).collect();
    if offsets.first().copied() != Some(0) {
        offsets.insert(0, 0);
    }
    if offsets.last().copied() != Some(text.len()) {
        offsets.push(text.len());
    }
    offsets
}

/// Moves a UTF-8 byte offset one extended grapheme cluster to the right,
/// clamping at `text.len()` and never landing mid-matra or mid-halant.
pub fn next_grapheme_offset(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    let boundaries = grapheme_boundary_offsets(text);
    boundaries
        .into_iter()
        .find(|&b| b > clamped)
        .unwrap_or(text.len())
}

/// Moves a UTF-8 byte offset one extended grapheme cluster to the left,
/// clamping at `0` and never landing mid-matra or mid-halant.
pub fn prev_grapheme_offset(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    let boundaries = grapheme_boundary_offsets(text);
    boundaries.into_iter().rfind(|&b| b < clamped).unwrap_or(0)
}

/// Snaps an arbitrary UTF-8 byte index (for example, a raw `glyph.index` from a
/// shaper hit-test on a reordered matra) to the start of its enclosing extended
/// grapheme cluster, or `text.len()` if at end.
pub fn snap_to_grapheme_boundary(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    if clamped == text.len() {
        return text.len();
    }
    let boundaries = grapheme_boundary_offsets(text);
    boundaries
        .into_iter()
        .rfind(|&b| b <= clamped)
        .unwrap_or(0)
}

/// Supported model backends for the canonical event-sourced thread ledger skeleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProvider {
    Claude,
    OpenAiCodex,
    Gemini,
    DeepSeek,
    Glm,
    Qwen,
    Ollama,
}

/// Minimal decoupled thread event placeholder for `ks-code-core` v0.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadEvent {
    pub sequence: u64,
    pub provider: ModelProvider,
    pub summary: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_boundaries_never_split_devanagari_akshar() {
        // "हिन्दी" has 2 extended grapheme clusters: "हि" (6 bytes) and "न्दी" (12 bytes)
        let text = "हिन्दी";
        let bounds = grapheme_boundary_offsets(text);
        assert_eq!(bounds, vec![0, 6, 18]);
        assert_eq!(next_grapheme_offset(text, 0), 6);
        assert_eq!(next_grapheme_offset(text, 6), 18);
        assert_eq!(prev_grapheme_offset(text, 18), 6);
        assert_eq!(prev_grapheme_offset(text, 6), 0);
    }

    #[test]
    fn grapheme_boundaries_keep_conjuncts_intact() {
        // "क्षत्रिय" -> "क्ष" (9 bytes: क+्+ष) + "त्रि" (12 bytes: त+्+र+ि) + "य" (3 bytes)
        let text = "क्षत्रिय";
        let bounds = grapheme_boundary_offsets(text);
        assert_eq!(bounds, vec![0, 9, 21, 24]);
        // Reordered matra 'ि' at byte 18 inside "त्रि" snaps back to cluster start 9.
        assert_eq!(snap_to_grapheme_boundary(text, 18), 9);
    }

    #[test]
    fn design_line_height_floors_hold_for_devanagari() {
        assert!(recommended_line_height("हिन्दी", false) >= 1.55);
        assert!(recommended_line_height("हिन्दी", true) >= 1.30);
        assert!(!contains_devanagari("let x = 42;"));
        assert!(contains_devanagari("// हिन्दी टिप्पणी: let x = \"क्ष\";"));
    }
}
