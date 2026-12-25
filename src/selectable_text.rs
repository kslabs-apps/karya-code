//! Cross-message text selection and copy for chat conversations (`Spec 34 §9`).
//!
//! Selection state is stored as two [`ChatPoint`]s (`row` + UTF-8 byte `offset`) rather than
//! screen-wrapped text or widget references. That keeps selections intact across virtualized
//! list scrolling and ensures copied text always comes from the original ledger `entries`,
//! never includes role labels or buttons, and joins separate messages with `"\n\n"`.
//!
//! Reusable across both the primary chat (`Shell`) and side-by-side panes (`BesideView`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, CursorStyle, DispatchPhase, Element, ElementId,
    GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Role, SharedString, StatefulInteractiveElement,
    Styled, StyledText, TextLayout, Window, anchored, deferred, div, px, relative,
};
use ks_code_core::text::{grapheme_boundary_offsets, snap_to_grapheme_boundary};

use crate::theme::{COMPACT_LINE, Colors, code_font};

/// Maximum pixels scrolled per auto-scroll tick while dragging past the viewport edge.
pub const MAX_AUTO_SCROLL_STEP_PX: f32 = 48.0;
/// Minimum pixels scrolled per auto-scroll tick once the pointer crosses the viewport edge.
pub const MIN_AUTO_SCROLL_STEP_PX: f32 = 4.0;
/// Fraction of overshoot distance converted into a single auto-scroll step.
const AUTO_SCROLL_GAIN: f32 = 0.5;

/// A position inside a single chat row's original unwrapped text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChatPoint {
    pub row: usize,
    pub offset: usize,
}

impl ChatPoint {
    pub const fn new(row: usize, offset: usize) -> Self {
        Self { row, offset }
    }

    /// Returns a copy whose byte offset is clamped to `text.len()` and snapped to a UTF-8
    /// character boundary.
    pub fn clamped_to(self, text: &str) -> Self {
        Self {
            row: self.row,
            offset: snap_char_boundary(text, self.offset),
        }
    }
}

/// A directional selection spanning from `anchor` (where the drag began) to `head` (current end).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChatSelection {
    pub anchor: ChatPoint,
    pub head: ChatPoint,
}

impl ChatSelection {
    pub const fn new(anchor: ChatPoint, head: ChatPoint) -> Self {
        Self { anchor, head }
    }

    pub const fn collapsed(point: ChatPoint) -> Self {
        Self {
            anchor: point,
            head: point,
        }
    }

    /// Returns `(start, end)` ordered so `start <= end`, regardless of drag direction.
    pub fn ordered(&self) -> (ChatPoint, ChatPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn contains_row(&self, row: usize) -> bool {
        let (start, end) = self.ordered();
        row >= start.row && row <= end.row
    }

    /// Byte range within `row` covered by this selection, clamped to `text_len`.
    /// Returns `None` if the selection is empty or does not touch `row`.
    pub fn row_range(&self, row: usize, text_len: usize) -> Option<Range<usize>> {
        if self.is_empty() {
            return None;
        }
        let (start, end) = self.ordered();
        if row < start.row || row > end.row {
            return None;
        }
        let from = if row == start.row {
            start.offset.min(text_len)
        } else {
            0
        };
        let to = if row == end.row {
            end.offset.min(text_len)
        } else {
            text_len
        };
        if from < to { Some(from..to) } else { None }
    }

    /// Same as [`Self::row_range`], but guarantees both endpoints lie on UTF-8 char boundaries
    /// of `text`.
    pub fn row_range_for_text(&self, row: usize, text: &str) -> Option<Range<usize>> {
        let raw = self.row_range(row, text.len())?;
        let from = snap_char_boundary(text, raw.start);
        let to = snap_char_boundary(text, raw.end);
        if from < to { Some(from..to) } else { None }
    }
}

/// Original unwrapped text for a single chat row, paired with whether it is currently visible
/// (rows hidden before a `/clear` divider have `is_visible = false`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyableRow {
    pub row: usize,
    pub text: String,
    pub is_visible: bool,
}

impl CopyableRow {
    pub fn new(row: usize, text: impl Into<String>, is_visible: bool) -> Self {
        Self {
            row,
            text: text.into(),
            is_visible,
        }
    }
}

/// Clamps `byte_offset` to `text.len()` and moves left until it lands on a UTF-8 char boundary.
pub fn snap_char_boundary(text: &str, byte_offset: usize) -> usize {
    let mut i = byte_offset.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Extracts the selected original text across `rows` for `selection`.
///
/// - Skips hidden rows (e.g. pre-`/clear` messages).
/// - Handles reversed drags identically to forward drags.
/// - Preserves original unwrapped text without role labels or buttons.
/// - Joins separate non-empty row slices with `"\n\n"`.
pub fn extract_selected_text(rows: &[CopyableRow], selection: &ChatSelection) -> String {
    if selection.is_empty() {
        return String::new();
    }
    let mut visible: Vec<&CopyableRow> = rows.iter().filter(|r| r.is_visible).collect();
    visible.sort_by_key(|r| r.row);

    let mut out = String::new();
    for entry in visible {
        let Some(range) = selection.row_range_for_text(entry.row, &entry.text) else {
            continue;
        };
        let slice = &entry.text[range];
        if slice.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(slice);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClusterKind {
    Word,
    Whitespace,
    Punct,
}

fn classify_cluster(cluster: &str) -> ClusterKind {
    if cluster.chars().all(char::is_whitespace) {
        ClusterKind::Whitespace
    } else if cluster.chars().any(|c| c.is_alphanumeric() || c == '_') {
        ClusterKind::Word
    } else {
        ClusterKind::Punct
    }
}

/// Returns the UTF-8 byte range of the word (or contiguous whitespace/punctuation run)
/// at `byte_offset`. Uses extended grapheme clusters from `ks-code-core` so Devanagari
/// matras, halants, and conjuncts stay intact as whole words.
pub fn word_range_at(text: &str, byte_offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let boundaries = grapheme_boundary_offsets(text);
    if boundaries.len() < 2 {
        return 0..text.len();
    }
    let snapped = snap_to_grapheme_boundary(text, byte_offset.min(text.len()));
    let cluster_count = boundaries.len() - 1;
    let target_idx = if snapped >= text.len() {
        cluster_count - 1
    } else {
        boundaries
            .windows(2)
            .position(|w| snapped >= w[0] && snapped < w[1])
            .unwrap_or(cluster_count - 1)
    };
    let kind = classify_cluster(&text[boundaries[target_idx]..boundaries[target_idx + 1]]);
    let mut start_idx = target_idx;
    while start_idx > 0
        && classify_cluster(&text[boundaries[start_idx - 1]..boundaries[start_idx]]) == kind
    {
        start_idx -= 1;
    }
    let mut end_idx = target_idx + 1;
    while end_idx < cluster_count
        && classify_cluster(&text[boundaries[end_idx]..boundaries[end_idx + 1]]) == kind
    {
        end_idx += 1;
    }
    boundaries[start_idx]..boundaries[end_idx]
}

/// Returns the UTF-8 byte range of the enclosing paragraph at `byte_offset`.
///
/// Paragraphs are separated by blank lines (a line that is empty or whitespace-only).
/// Single newlines inside a paragraph remain part of that paragraph.
pub fn paragraph_range_at(text: &str, byte_offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let offset = snap_char_boundary(text, byte_offset.min(text.len()));

    // Collect line spans (content range without trailing '\n', and full range with '\n').
    let mut lines: Vec<(Range<usize>, bool)> = Vec::new();
    let mut pos = 0;
    for chunk in text.split_inclusive('\n') {
        let content_end = pos + chunk.trim_end_matches(['\n', '\r']).len();
        let is_blank = text[pos..content_end].trim().is_empty();
        lines.push((pos..content_end, is_blank));
        pos += chunk.len();
    }
    if lines.is_empty() {
        return 0..text.len();
    }

    // Locate the line containing `offset`.
    let line_idx = lines
        .iter()
        .enumerate()
        .find(|(_, (r, _))| offset <= r.end)
        .map_or(lines.len() - 1, |(i, _)| i);

    let target_blank = lines[line_idx].1;
    if target_blank {
        return lines[line_idx].0.clone();
    }

    let mut first = line_idx;
    while first > 0 && !lines[first - 1].1 {
        first -= 1;
    }
    let mut last = line_idx;
    while last + 1 < lines.len() && !lines[last + 1].1 {
        last += 1;
    }
    lines[first].0.start..lines[last].0.end
}

/// Returns the scroll step (in logical pixels) when dragging past the top or bottom edge
/// of a scroll viewport: negative above `top_y`, positive below `bottom_y`, `0.0` inside.
pub fn auto_scroll_delta(cursor_y: f32, top_y: f32, bottom_y: f32) -> f32 {
    if !cursor_y.is_finite() || !top_y.is_finite() || !bottom_y.is_finite() || top_y >= bottom_y {
        return 0.0;
    }
    if cursor_y < top_y {
        let overshoot = top_y - cursor_y;
        -(overshoot * AUTO_SCROLL_GAIN).clamp(MIN_AUTO_SCROLL_STEP_PX, MAX_AUTO_SCROLL_STEP_PX)
    } else if cursor_y > bottom_y {
        let overshoot = cursor_y - bottom_y;
        (overshoot * AUTO_SCROLL_GAIN).clamp(MIN_AUTO_SCROLL_STEP_PX, MAX_AUTO_SCROLL_STEP_PX)
    } else {
        0.0
    }
}

/// Readable selection highlight tint for both light and dark themes.
pub fn selection_highlight_color(colors: Colors) -> Hsla {
    colors.accent.opacity(0.28)
}

/// Callback invoked when mouse interaction changes selection, drag, or context menu state.
pub type SelectionChangeCallback = Rc<dyn Fn(&mut Window, &mut App)>;

type MenuAction = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Key identifying a rendered text segment inside a single chat row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SegmentKey {
    pub row: usize,
    pub seg_start: usize,
}

struct SegmentLayoutEntry {
    bounds: Bounds<Pixels>,
    layout: TextLayout,
    text: SharedString,
    seg_len: usize,
}

/// Shared selection controller for one chat pane (`Shell` primary pane or a `BesideView` pane).
#[derive(Default)]
pub struct ChatSelectionState {
    selection: Option<ChatSelection>,
    dragging: bool,
    context_menu: Option<(Point<Pixels>, usize)>,
    /// Union bounding box of each currently laid-out row.
    pub last_bounds: HashMap<usize, Bounds<Pixels>>,
    segments: HashMap<SegmentKey, SegmentLayoutEntry>,
    viewport_bounds: Option<Bounds<Pixels>>,
}

impl ChatSelectionState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn selection(&self) -> Option<ChatSelection> {
        self.selection
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub fn context_menu(&self) -> Option<(Point<Pixels>, usize)> {
        self.context_menu
    }

    /// Clears cached layout snapshots at the start of a new frame if the caller wants
    /// to drop rows that scrolled out of the virtualized list.
    pub fn begin_frame(&mut self) {
        self.last_bounds.clear();
        self.segments.clear();
    }

    /// Records the scroll viewport bounds so drag auto-scroll can compute edge deltas.
    pub fn set_viewport_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.viewport_bounds = Some(bounds);
    }

    /// Computes the auto-scroll delta for `cursor_y` against the last registered viewport bounds.
    pub fn viewport_auto_scroll_delta(&self, cursor_y: Pixels) -> f32 {
        let Some(bounds) = self.viewport_bounds else {
            return 0.0;
        };
        auto_scroll_delta(f32::from(cursor_y), f32::from(bounds.top()), f32::from(bounds.bottom()))
    }

    /// Records the bounds and shaped [`TextLayout`] of a visible segment during `prepaint`.
    pub fn register_segment(
        &mut self,
        row: usize,
        seg_start: usize,
        text: SharedString,
        bounds: Bounds<Pixels>,
        layout: TextLayout,
    ) {
        let seg_len = text.len();
        self.last_bounds
            .entry(row)
            .and_modify(|existing| *existing = existing.union(&bounds))
            .or_insert(bounds);
        self.segments.insert(
            SegmentKey { row, seg_start },
            SegmentLayoutEntry {
                bounds,
                layout,
                text,
                seg_len,
            },
        );
    }

    pub fn last_row_bounds(&self, row: usize) -> Option<Bounds<Pixels>> {
        self.last_bounds.get(&row).copied()
    }

    pub fn begin_drag(&mut self, point: ChatPoint) {
        self.selection = Some(ChatSelection::collapsed(point));
        self.dragging = true;
        self.context_menu = None;
    }

    /// Extends the active selection from its existing anchor (or starts a new selection if none)
    /// and enters drag mode (used for Shift+Click).
    pub fn extend_to(&mut self, point: ChatPoint) {
        match self.selection.as_mut() {
            Some(sel) => sel.head = point,
            None => self.selection = Some(ChatSelection::collapsed(point)),
        }
        self.dragging = true;
        self.context_menu = None;
    }

    /// Updates the dragging head point. Returns `true` if the selection changed.
    pub fn update_drag(&mut self, point: ChatPoint) -> bool {
        if !self.dragging {
            return false;
        }
        let Some(sel) = self.selection.as_mut() else {
            return false;
        };
        if sel.head == point {
            return false;
        }
        sel.head = point;
        true
    }

    /// Ends the current drag gesture. Returns `true` if a drag was active.
    pub fn end_drag(&mut self) -> bool {
        if !self.dragging {
            return false;
        }
        self.dragging = false;
        true
    }

    /// Selects the word at `byte_offset` in `row`'s text (double-click).
    pub fn select_word(&mut self, row: usize, text: &str, byte_offset: usize) {
        let range = word_range_at(text, byte_offset);
        self.selection = Some(ChatSelection::new(
            ChatPoint::new(row, range.start),
            ChatPoint::new(row, range.end),
        ));
        self.dragging = false;
        self.context_menu = None;
    }

    /// Selects the paragraph at `byte_offset` in `row`'s text (triple-click).
    pub fn select_paragraph(&mut self, row: usize, text: &str, byte_offset: usize) {
        let range = paragraph_range_at(text, byte_offset);
        self.selection = Some(ChatSelection::new(
            ChatPoint::new(row, range.start),
            ChatPoint::new(row, range.end),
        ));
        self.dragging = false;
        self.context_menu = None;
    }

    /// Selects all text across visible rows (skipping hidden pre-`/clear` rows).
    /// Returns `false` if there is no visible non-empty text to select.
    pub fn select_all_visible(&mut self, rows: &[CopyableRow]) -> bool {
        let mut visible: Vec<&CopyableRow> = rows
            .iter()
            .filter(|r| r.is_visible && !r.text.is_empty())
            .collect();
        if visible.is_empty() {
            return false;
        }
        visible.sort_by_key(|r| r.row);
        let first = visible[0];
        let last = visible[visible.len() - 1];
        self.selection = Some(ChatSelection::new(
            ChatPoint::new(first.row, 0),
            ChatPoint::new(last.row, last.text.len()),
        ));
        self.dragging = false;
        self.context_menu = None;
        true
    }

    /// Clears the selection, stops any active drag, and closes the context menu.
    /// Returns `true` if any state changed.
    pub fn clear(&mut self) -> bool {
        let had_selection = self.selection.take().is_some();
        let was_dragging = std::mem::take(&mut self.dragging);
        let had_menu = self.context_menu.take().is_some();
        had_selection || was_dragging || had_menu
    }

    pub fn open_context_menu(&mut self, position: Point<Pixels>, row: usize) {
        self.context_menu = Some((position, row));
        self.dragging = false;
    }

    pub fn close_context_menu(&mut self) -> bool {
        self.context_menu.take().is_some()
    }

    /// Maps the current row-level selection onto a single segment (`seg_start..seg_start+seg_len`)
    /// and returns segment-local UTF-8 highlight ranges.
    pub fn highlight_ranges_for_segment(
        &self,
        row: usize,
        seg_start: usize,
        seg_len: usize,
    ) -> Vec<Range<usize>> {
        if seg_len == 0 {
            return Vec::new();
        }
        let Some(sel) = self.selection else {
            return Vec::new();
        };
        let seg_end = seg_start.saturating_add(seg_len);
        let Some(row_range) = sel.row_range(row, seg_end) else {
            return Vec::new();
        };
        let start = row_range.start.max(seg_start);
        let end = row_range.end.min(seg_end);
        if start < end {
            std::iter::once((start - seg_start)..(end - seg_start)).collect()
        } else {
            Vec::new()
        }
    }

    /// Extracts currently selected text from `rows`, returning `None` if empty.
    pub fn copy_selection(&self, rows: &[CopyableRow]) -> Option<String> {
        let sel = self.selection?;
        let text = extract_selected_text(rows, &sel);
        if text.is_empty() { None } else { Some(text) }
    }

    /// Maps a window-space pointer position to the nearest visible [`ChatPoint`].
    ///
    /// First checks segments directly containing `position`, then falls back to the nearest
    /// segment vertically so dragging across gaps between messages or past the top/bottom
    /// edge stays smooth.
    pub fn hit_test(&self, position: Point<Pixels>) -> Option<ChatPoint> {
        if self.segments.is_empty() {
            return None;
        }
        // Exact bounds hit first.
        for (key, entry) in &self.segments {
            if entry.bounds.contains(&position) {
                let local = offset_in_segment(&entry.layout, &entry.text, position);
                return Some(ChatPoint::new(key.row, key.seg_start + local));
            }
        }
        // Fallback: closest segment vertically (above all -> start of first, below all -> end of last).
        let mut ordered: Vec<(&SegmentKey, &SegmentLayoutEntry)> = self.segments.iter().collect();
        ordered.sort_by_key(|(k, _)| (k.row, k.seg_start));

        let mut best: Option<(&SegmentKey, &SegmentLayoutEntry, f32)> = None;
        for (key, entry) in &ordered {
            let y = f32::from(position.y);
            let top = f32::from(entry.bounds.top());
            let bottom = f32::from(entry.bounds.bottom());
            let dist = if y < top {
                top - y
            } else if y > bottom {
                y - bottom
            } else {
                0.0
            };
            if best.is_none_or(|(_, _, best_d)| dist < best_d) {
                best = Some((*key, *entry, dist));
            }
        }
        let (key, entry, _) = best?;
        let local = if position.y < entry.bounds.top() {
            0
        } else if position.y > entry.bounds.bottom() {
            entry.seg_len
        } else {
            offset_in_segment(&entry.layout, &entry.text, position)
        };
        Some(ChatPoint::new(key.row, key.seg_start + local))
    }

    /// Hit-tests `position` and updates the active drag head. Returns `true` if changed.
    pub fn hit_test_and_update_drag(&mut self, position: Point<Pixels>) -> bool {
        if !self.dragging {
            return false;
        }
        let Some(point) = self.hit_test(position) else {
            return false;
        };
        self.update_drag(point)
    }

    /// Returns the window-space pixel position for `point`, if its segment is currently laid out.
    pub fn position_for_point(&self, point: ChatPoint) -> Option<Point<Pixels>> {
        for (key, entry) in &self.segments {
            if key.row != point.row {
                continue;
            }
            let seg_end = key.seg_start.saturating_add(entry.seg_len);
            if point.offset >= key.seg_start && point.offset <= seg_end {
                let local = snap_char_boundary(&entry.text, point.offset - key.seg_start);
                return entry.layout.position_for_index(local);
            }
        }
        None
    }
}

/// Converts a window-space pointer position into a grapheme-safe UTF-8 byte offset within `text`.
fn offset_in_segment(layout: &TextLayout, text: &str, position: Point<Pixels>) -> usize {
    if text.is_empty() {
        return 0;
    }
    let raw = match layout.index_for_position(position) {
        Ok(ix) | Err(ix) => ix,
    };
    snap_to_grapheme_boundary(text, raw.min(text.len()))
}

/// Selectable text element backed by `gpui`'s [`StyledText`] and [`TextLayout`].
///
/// Displays `CursorStyle::IBeam` on hover, paints selection highlights across soft-wrapped
/// lines, and handles left-drag, Shift+Click, double-click (word), triple-click (paragraph),
/// and right-click (context menu).
pub struct SelectableSegment {
    id: ElementId,
    row: usize,
    seg_start: usize,
    text: SharedString,
    full_row_text: Option<SharedString>,
    state: Rc<RefCell<ChatSelectionState>>,
    on_change: Option<SelectionChangeCallback>,
    styled: StyledText,
}

impl SelectableSegment {
    pub fn new(
        id: impl Into<ElementId>,
        row: usize,
        seg_start: usize,
        text: impl Into<SharedString>,
        highlight_color: Hsla,
        state: Rc<RefCell<ChatSelectionState>>,
    ) -> Self {
        let text: SharedString = text.into();
        let raw_ranges = state
            .borrow()
            .highlight_ranges_for_segment(row, seg_start, text.len());
        let style = HighlightStyle {
            background_color: Some(highlight_color),
            ..Default::default()
        };
        let highlights: Vec<(Range<usize>, HighlightStyle)> = raw_ranges
            .into_iter()
            .filter_map(|r| {
                let start = snap_char_boundary(&text, r.start);
                let end = snap_char_boundary(&text, r.end);
                (start < end).then_some((start..end, style))
            })
            .collect();
        let styled = if highlights.is_empty() {
            StyledText::new(text.clone())
        } else {
            StyledText::new(text.clone()).with_highlights(highlights)
        };
        Self {
            id: id.into(),
            row,
            seg_start,
            text,
            full_row_text: None,
            state,
            on_change: None,
            styled,
        }
    }

    /// Optional full row text so double-click and triple-click expand across the whole row.
    pub fn with_full_row_text(mut self, full: impl Into<SharedString>) -> Self {
        self.full_row_text = Some(full.into());
        self
    }

    /// Callback invoked when mouse interaction changes selection, drag, or context menu state.
    pub fn on_selection_change(mut self, cb: SelectionChangeCallback) -> Self {
        self.on_change = Some(cb);
        self
    }
}

impl Element for SelectableSegment {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(accesskit::Role::Label)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_value(self.text.to_string());
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.styled.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled
            .prepaint(None, inspector_id, bounds, state, window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.state.borrow_mut().register_segment(
            self.row,
            self.seg_start,
            self.text.clone(),
            bounds,
            self.styled.layout().clone(),
        );
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_cursor_style(CursorStyle::IBeam, hitbox);

        let text_layout = self.styled.layout().clone();
        let seg_text = self.text.clone();
        let full_row_text = self.full_row_text.clone();
        let row = self.row;
        let seg_start = self.seg_start;

        // Mouse down: left click/drag/double/triple click, or right-click context menu.
        {
            let hitbox = hitbox.clone();
            let text_layout = text_layout.clone();
            let seg_text = seg_text.clone();
            let state = self.state.clone();
            let on_change = self.on_change.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                    return;
                }
                match event.button {
                    MouseButton::Left => {
                        let local = offset_in_segment(&text_layout, &seg_text, event.position);
                        let global = seg_start + local;
                        {
                            let mut st = state.borrow_mut();
                            match event.click_count {
                                2 => {
                                    if let Some(full) = &full_row_text {
                                        st.select_word(row, full, global);
                                    } else {
                                        let r = word_range_at(&seg_text, local);
                                        st.selection = Some(ChatSelection::new(
                                            ChatPoint::new(row, seg_start + r.start),
                                            ChatPoint::new(row, seg_start + r.end),
                                        ));
                                        st.dragging = false;
                                        st.context_menu = None;
                                    }
                                }
                                n if n >= 3 => {
                                    if let Some(full) = &full_row_text {
                                        st.select_paragraph(row, full, global);
                                    } else {
                                        let r = paragraph_range_at(&seg_text, local);
                                        st.selection = Some(ChatSelection::new(
                                            ChatPoint::new(row, seg_start + r.start),
                                            ChatPoint::new(row, seg_start + r.end),
                                        ));
                                        st.dragging = false;
                                        st.context_menu = None;
                                    }
                                }
                                _ if event.modifiers.shift => {
                                    st.extend_to(ChatPoint::new(row, global));
                                }
                                _ => {
                                    st.begin_drag(ChatPoint::new(row, global));
                                }
                            }
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        if let Some(cb) = &on_change {
                            cb(window, cx);
                        }
                    }
                    MouseButton::Right => {
                        state.borrow_mut().open_context_menu(event.position, row);
                        cx.stop_propagation();
                        if let Some(cb) = &on_change {
                            cb(window, cx);
                        }
                    }
                    _ => {}
                }
            });
        }

        // Mouse move: update drag when pointer moves over this segment.
        {
            let hitbox = hitbox.clone();
            let state = self.state.clone();
            let on_change = self.on_change.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.pressed_button != Some(MouseButton::Left)
                    || !hitbox.is_hovered(window)
                {
                    return;
                }
                let local = offset_in_segment(&text_layout, &seg_text, event.position);
                let changed = state
                    .borrow_mut()
                    .update_drag(ChatPoint::new(row, seg_start + local));
                if changed && let Some(cb) = &on_change {
                    cb(window, cx);
                }
            });
        }

        // Mouse up: end active drag.
        {
            let state = self.state.clone();
            let on_change = self.on_change.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if state.borrow_mut().end_drag()
                    && let Some(cb) = &on_change
                {
                    cb(window, cx);
                }
            });
        }

        self.styled
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

/// Renders a code block with its own quiet `"Copy"` button and selectable code body.
#[allow(clippy::too_many_arguments)]
pub fn code_block_with_copy(
    id: impl Into<ElementId>,
    row: usize,
    seg_start: usize,
    code: impl Into<SharedString>,
    copy_label: SharedString,
    colors: Colors,
    state: Rc<RefCell<ChatSelectionState>>,
    on_change: Option<SelectionChangeCallback>,
) -> AnyElement {
    let base_id: ElementId = id.into();
    let copy_id = ElementId::Name(format!("code-copy-{row}-{seg_start}").into());
    let code_shared: SharedString = code.into();
    let code_for_copy = code_shared.to_string();

    let mut seg = SelectableSegment::new(
        base_id,
        row,
        seg_start,
        code_shared,
        selection_highlight_color(colors),
        state,
    );
    if let Some(cb) = on_change {
        seg = seg.on_selection_change(cb);
    }

    div()
        .my_1()
        .rounded(px(8.))
        .border_1()
        .border_color(colors.hairline)
        .bg(colors.surface)
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .justify_end()
                .px_2()
                .pt_1p5()
                .child(
                    div()
                        .id(copy_id)
                        .role(Role::Button)
                        .aria_label(copy_label.clone())
                        .focusable()
                        .tab_stop(true)
                        .px_2()
                        .py_0p5()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .text_size(px(11.5))
                        .line_height(relative(COMPACT_LINE))
                        .text_color(colors.subtle)
                        .cursor_pointer()
                        .hover(move |s| s.bg(colors.hairline).text_color(colors.text))
                        .focus_visible(move |s| s.border_color(colors.accent))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code_for_copy.clone()));
                        })
                        .child(copy_label),
                ),
        )
        .child(
            div()
                .px_3()
                .pb_3()
                .pt_0p5()
                .font(code_font())
                .text_size(px(13.))
                .line_height(relative(COMPACT_LINE))
                .text_color(colors.text)
                .child(seg),
        )
        .into_any_element()
}

/// Renders the right-click context menu for chat text selection with `"Copy"` (when selection
/// is non-empty) and `"Copy whole message"`.
pub fn selection_context_menu(
    position: Point<Pixels>,
    has_selection: bool,
    copy_label: SharedString,
    copy_whole_label: SharedString,
    colors: Colors,
    on_copy_selection: impl Fn(&mut Window, &mut App) + 'static,
    on_copy_whole: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let menu_item = |id: &'static str, label: SharedString, action: MenuAction| {
        div()
            .id(id)
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .focusable()
            .tab_stop(true)
            .w_full()
            .px_3()
            .py_1p5()
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_size(px(13.))
            .line_height(relative(COMPACT_LINE))
            .text_color(colors.text)
            .cursor_pointer()
            .hover(move |s| s.bg(colors.raised))
            .focus_visible(move |s| s.border_color(colors.accent))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                action(window, cx);
            })
            .child(label)
    };

    let mut panel = div()
        .id("chat-selection-context-menu")
        .role(Role::Menu)
        .min_w(px(180.))
        .p_1()
        .rounded(px(8.))
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .flex()
        .flex_col()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        });

    if has_selection {
        panel = panel.child(menu_item(
            "chat-ctx-copy",
            copy_label,
            Box::new(on_copy_selection),
        ));
    }
    panel = panel.child(menu_item(
        "chat-ctx-copy-whole",
        copy_whole_label,
        Box::new(on_copy_whole),
    ));

    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .with_priority(3)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_message_extraction_skips_hidden_and_handles_reversed_drag() {
        let rows = vec![
            CopyableRow::new(0, "Pre-clear secret message", false),
            CopyableRow::new(1, "First visible line that is unwrapped on one long line.", true),
            CopyableRow::new(2, "Hidden middle note", false),
            CopyableRow::new(3, "Second visible reply.", true),
            CopyableRow::new(4, "Third visible closing note.", true),
        ];

        // Forward drag from "visible line..." in row 1 through "Third visible" in row 4.
        let start = ChatPoint::new(1, 6);
        let end = ChatPoint::new(4, 13);
        let forward = ChatSelection::new(start, end);
        let reversed = ChatSelection::new(end, start);

        let expected = [
            "visible line that is unwrapped on one long line.",
            "Second visible reply.",
            "Third visible",
        ]
        .join("\n\n");

        assert_eq!(extract_selected_text(&rows, &forward), expected);
        assert_eq!(extract_selected_text(&rows, &reversed), expected);

        // Selection fully inside a hidden row yields empty string.
        let hidden_only = ChatSelection::new(ChatPoint::new(0, 0), ChatPoint::new(0, 10));
        assert_eq!(extract_selected_text(&rows, &hidden_only), "");

        // Collapsed selection yields empty string.
        assert_eq!(
            extract_selected_text(&rows, &ChatSelection::collapsed(start)),
            ""
        );

        // Starting at end of row 1 avoids a leading "\n\n".
        let edge = ChatSelection::new(
            ChatPoint::new(1, rows[1].text.len()),
            ChatPoint::new(3, 6),
        );
        assert_eq!(extract_selected_text(&rows, &edge), "Second");
    }

    #[test]
    fn word_range_handles_ascii_and_devanagari() {
        let ascii = "hello_world = foo + bar";
        let r = word_range_at(ascii, 3);
        assert_eq!(&ascii[r], "hello_world");

        let r_ws = word_range_at(ascii, 11);
        assert_eq!(&ascii[r_ws], " ");

        let r_punct = word_range_at(ascii, 12);
        assert_eq!(&ascii[r_punct], "=");

        // Devanagari conjuncts and reordered matras stay whole words.
        let hindi = "let नमस्ते = हिन्दी क्षत्रिय;";
        let namaste_at = hindi.find("म").unwrap();
        let r_hi = word_range_at(hindi, namaste_at);
        assert_eq!(&hindi[r_hi], "नमस्ते");

        let kshatriya_matra = hindi.find("ि").unwrap();
        let r_ksha = word_range_at(hindi, kshatriya_matra);
        assert_eq!(&hindi[r_ksha], "हिन्दी");

        let end_r = word_range_at("नमस्ते", "नमस्ते".len());
        assert_eq!(&"नमस्ते"[end_r], "नमस्ते");

        assert_eq!(word_range_at("", 0), 0..0);
    }

    #[test]
    fn paragraph_range_splits_on_blank_lines() {
        let text = "First paragraph.\n\nSecond line one.\nSecond line two.\n\nThird paragraph.";

        let p1 = paragraph_range_at(text, 5);
        assert_eq!(&text[p1], "First paragraph.");

        let p2_at = text.find("two").unwrap();
        let p2 = paragraph_range_at(text, p2_at);
        assert_eq!(&text[p2], "Second line one.\nSecond line two.");

        let p3_at = text.find("Third").unwrap();
        let p3 = paragraph_range_at(text, p3_at);
        assert_eq!(&text[p3], "Third paragraph.");

        let single = "Only one paragraph\nwith two lines";
        assert_eq!(paragraph_range_at(single, 3), 0..single.len());
    }

    #[test]
    fn segment_highlight_mapping_across_prose_code_prose() {
        let row_text = "Intro text.\nfn main() {}\nOutro text.";
        let prose1 = 0..11;
        let code = 12..24;
        let prose2 = 25..36;
        assert_eq!(&row_text[prose1.clone()], "Intro text.");
        assert_eq!(&row_text[code.clone()], "fn main() {}");
        assert_eq!(&row_text[prose2.clone()], "Outro text.");

        let mut st = ChatSelectionState::new();
        // Selection spans from mid prose1 ("text.") across entire code block to "Outro".
        st.selection = Some(ChatSelection::new(
            ChatPoint::new(2, 6),
            ChatPoint::new(2, 30),
        ));

        assert_eq!(
            st.highlight_ranges_for_segment(2, prose1.start, prose1.len()),
            vec![6..11]
        );
        assert_eq!(
            st.highlight_ranges_for_segment(2, code.start, code.len()),
            vec![0..12]
        );
        assert_eq!(
            st.highlight_ranges_for_segment(2, prose2.start, prose2.len()),
            vec![0..5]
        );
        // Unrelated row gets no highlights.
        assert!(st.highlight_ranges_for_segment(1, 0, 20).is_empty());

        // Selection restricted to code block leaves both prose segments clear.
        st.selection = Some(ChatSelection::new(
            ChatPoint::new(2, 15),
            ChatPoint::new(2, 19),
        ));
        assert!(st.highlight_ranges_for_segment(2, prose1.start, prose1.len()).is_empty());
        assert_eq!(
            st.highlight_ranges_for_segment(2, code.start, code.len()),
            vec![3..7]
        );
        assert!(st.highlight_ranges_for_segment(2, prose2.start, prose2.len()).is_empty());
    }

    #[test]
    fn select_all_visible_excludes_hidden_rows() {
        let mut st = ChatSelectionState::new();
        let rows = vec![
            CopyableRow::new(0, "old hidden", false),
            CopyableRow::new(1, "first shown", true),
            CopyableRow::new(2, "second shown", true),
            CopyableRow::new(3, "trailing hidden", false),
        ];

        assert!(st.select_all_visible(&rows));
        assert_eq!(
            st.selection(),
            Some(ChatSelection::new(
                ChatPoint::new(1, 0),
                ChatPoint::new(2, "second shown".len())
            ))
        );
        assert_eq!(
            st.copy_selection(&rows).as_deref(),
            Some("first shown\n\nsecond shown")
        );

        let all_hidden = vec![CopyableRow::new(0, "secret", false)];
        let mut empty_st = ChatSelectionState::new();
        assert!(!empty_st.select_all_visible(&all_hidden));
        assert!(empty_st.selection().is_none());
    }

    #[test]
    fn auto_scroll_delta_direction_and_bounds() {
        assert_eq!(auto_scroll_delta(150.0, 100.0, 400.0), 0.0);
        assert_eq!(auto_scroll_delta(100.0, 100.0, 400.0), 0.0);
        assert_eq!(auto_scroll_delta(400.0, 100.0, 400.0), 0.0);

        let up_small = auto_scroll_delta(96.0, 100.0, 400.0);
        let up_large = auto_scroll_delta(10.0, 100.0, 400.0);
        assert!(up_small < 0.0);
        assert!(up_large < up_small);
        assert!(up_large >= -MAX_AUTO_SCROLL_STEP_PX);

        let down_small = auto_scroll_delta(404.0, 100.0, 400.0);
        let down_large = auto_scroll_delta(600.0, 100.0, 400.0);
        assert!(down_small > 0.0);
        assert!(down_large > down_small);
        assert_eq!(down_large, MAX_AUTO_SCROLL_STEP_PX);

        assert_eq!(auto_scroll_delta(f32::NAN, 100.0, 400.0), 0.0);
        assert_eq!(auto_scroll_delta(50.0, 400.0, 100.0), 0.0);
    }

    #[test]
    fn controller_drag_clear_and_context_menu() {
        let mut st = ChatSelectionState::new();
        st.begin_drag(ChatPoint::new(1, 2));
        assert!(st.is_dragging());
        assert!(!st.has_selection());

        assert!(st.update_drag(ChatPoint::new(1, 8)));
        assert!(!st.update_drag(ChatPoint::new(1, 8)));
        assert!(st.has_selection());

        assert!(st.end_drag());
        assert!(!st.end_drag());

        st.open_context_menu(Point::new(px(120.), px(240.)), 1);
        assert_eq!(st.context_menu(), Some((Point::new(px(120.), px(240.)), 1)));
        assert!(st.close_context_menu());
        assert!(st.context_menu().is_none());

        assert!(st.clear());
        assert!(!st.clear());
        assert!(st.selection().is_none());

        // Clearing when selection, dragging, and context_menu are ALL active clears all three.
        st.begin_drag(ChatPoint::new(0, 0));
        assert!(st.update_drag(ChatPoint::new(0, 5)));
        st.context_menu = Some((Point::new(px(10.), px(20.)), 0));
        assert!(st.clear());
        assert!(st.selection().is_none());
        assert!(!st.is_dragging());
        assert!(st.context_menu().is_none());
    }
}
