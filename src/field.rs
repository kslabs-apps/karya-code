//! A text field: the composer (several lines) and the search (one). It draws an [`Edit`] and passes
//! keys, the mouse and the system's input method on to it.
//!
//! Rows, cursor and clicks are worked out from akshar boundaries here, not with gpui's own hit test,
//! which lands inside an akshar when a matra is drawn before its letter (`specs/spike-gpui-devanagari.md`).

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AccessibleAction, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, Role, SharedString, Style, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use ks_code_core::edit::{Edit, Move};
use ks_code_core::text::grapheme_boundary_offsets;

use crate::shell::Look;
use crate::theme::BODY_LINE;

actions!(
    field,
    [
        Backspace, Delete, DeleteWordLeft, DeleteWordRight, DeleteToRowStart, Left, Right, Up, Down, WordLeft, WordRight, RowStart, RowEnd, TextStart, TextEnd, SelectLeft, SelectRight,
        SelectUp, SelectDown, SelectWordLeft, SelectWordRight, SelectRowStart, SelectRowEnd, SelectTextStart, SelectTextEnd, SelectAll, Cut, Copy, Paste, Undo, Redo, Submit, AltSubmit, NewLine,
        Cancel
    ]
);

pub fn bind_keys(cx: &mut App) {
    const IN: Option<&str> = Some("Field");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, IN),
        KeyBinding::new("shift-backspace", Backspace, IN),
        KeyBinding::new("delete", Delete, IN),
        KeyBinding::new("left", Left, IN),
        KeyBinding::new("right", Right, IN),
        KeyBinding::new("up", Up, IN),
        KeyBinding::new("down", Down, IN),
        KeyBinding::new("home", RowStart, IN),
        KeyBinding::new("end", RowEnd, IN),
        KeyBinding::new("shift-left", SelectLeft, IN),
        KeyBinding::new("shift-right", SelectRight, IN),
        KeyBinding::new("shift-up", SelectUp, IN),
        KeyBinding::new("shift-down", SelectDown, IN),
        KeyBinding::new("shift-home", SelectRowStart, IN),
        KeyBinding::new("shift-end", SelectRowEnd, IN),
        KeyBinding::new(main_key!("a"), SelectAll, IN),
        KeyBinding::new(main_key!("x"), Cut, IN),
        KeyBinding::new(main_key!("c"), Copy, IN),
        KeyBinding::new(main_key!("v"), Paste, IN),
        KeyBinding::new(main_key!("z"), Undo, IN),
        KeyBinding::new(main_key!("shift-z"), Redo, IN),
        KeyBinding::new("enter", Submit, IN),
        KeyBinding::new("shift-enter", NewLine, IN),
        KeyBinding::new("alt-enter", AltSubmit, IN),
        KeyBinding::new("escape", Cancel, IN),
    ]);
    // What each system does with words and lines.
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("alt-left", WordLeft, IN),
            KeyBinding::new("alt-right", WordRight, IN),
            KeyBinding::new("alt-shift-left", SelectWordLeft, IN),
            KeyBinding::new("alt-shift-right", SelectWordRight, IN),
            KeyBinding::new("alt-backspace", DeleteWordLeft, IN),
            KeyBinding::new("alt-delete", DeleteWordRight, IN),
            KeyBinding::new("cmd-backspace", DeleteToRowStart, IN),
            KeyBinding::new("cmd-left", RowStart, IN),
            KeyBinding::new("cmd-right", RowEnd, IN),
            KeyBinding::new("cmd-up", TextStart, IN),
            KeyBinding::new("cmd-down", TextEnd, IN),
            KeyBinding::new("cmd-shift-left", SelectRowStart, IN),
            KeyBinding::new("cmd-shift-right", SelectRowEnd, IN),
            KeyBinding::new("cmd-shift-up", SelectTextStart, IN),
            KeyBinding::new("cmd-shift-down", SelectTextEnd, IN),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-left", WordLeft, IN),
            KeyBinding::new("ctrl-right", WordRight, IN),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, IN),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, IN),
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, IN),
            KeyBinding::new("ctrl-delete", DeleteWordRight, IN),
            KeyBinding::new("ctrl-home", TextStart, IN),
            KeyBinding::new("ctrl-end", TextEnd, IN),
            KeyBinding::new("ctrl-shift-home", SelectTextStart, IN),
            KeyBinding::new("ctrl-shift-end", SelectTextEnd, IN),
            KeyBinding::new("ctrl-y", Redo, IN),
        ]);
    }
}

/// What the field tells the window around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldEvent {
    Changed,
    /// Enter.
    Submit,
    /// Alt+Enter (queues for end of answer while running, inserts newline when idle; Feature A).
    AltSubmit,
    /// Escape.
    Cancel,
    /// Up arrow while popup interception is enabled.
    Up,
    /// Down arrow while popup interception is enabled.
    Down,
    /// User pasted an image from the clipboard (retrieve via `Field::take_pasted_image`).
    ImagePasted,
    /// User accepted the grey next-message suggestion (`Tab`, `RightArrow`, or pill click; Spec 31).
    SuggestionAccepted,
}

pub struct Field {
    id: &'static str,
    focus: FocusHandle,
    edit: Edit,
    label: SharedString,
    placeholder: SharedString,
    /// More rows than this are scrolled.
    most_rows: usize,
    /// The frame that is on the screen, for the mouse and for moving up and down.
    shown: Option<(Rc<Shaped>, Bounds<Pixels>)>,
    /// How high a line is on the screen, also while only the placeholder is there.
    line_height: Pixels,
    scroll: Point<Pixels>,
    /// The column that up and down keep to.
    column: Option<Pixels>,
    selecting: bool,
    /// Shown as stars, and not given away: neither copied nor read out.
    secret: bool,
    /// Kept free at the left end, for a leading icon that lies on the field.
    start_room: Pixels,
    /// Kept free at the right end, for a button that lies on the field.
    end_room: Pixels,
    /// When true, renders without its own frame/border so an enclosing rounded composer box owns it.
    borderless: bool,
    /// True after a paste or programmatic untyped insertion (Feature D strict typed-only check).
    has_untyped_insert: bool,
    /// Optional grey next-message suggestion shown beside/in place of placeholder (`Spec 31`).
    suggestion: Option<SharedString>,
    /// Short label for the clickable acceptance pill (`"Tab"`).
    suggestion_pill: SharedString,
    /// Screen-reader announcement (`"Suggestion: … Press Tab to use it."`).
    suggestion_a11y: SharedString,
    /// When true, bare Up/Down arrows emit `FieldEvent::Up`/`FieldEvent::Down` for popup menus.
    intercept_vertical_arrows: bool,
    /// Pending image extracted from a clipboard paste (`take_pasted_image`).
    pending_image_paste: Option<Result<crate::pictures_view::ExtractedPicture, ks_code_core::pictures::PictureError>>,
}

impl EventEmitter<FieldEvent> for Field {}

impl Field {
    pub fn new(id: &'static str, most_rows: usize, cx: &mut Context<Self>) -> Field {
        Field {
            id,
            focus: cx.focus_handle().tab_stop(true),
            edit: Edit::new(most_rows == 1),
            label: SharedString::default(),
            placeholder: SharedString::default(),
            most_rows,
            shown: None,
            line_height: px(0.),
            scroll: Point::default(),
            column: None,
            selecting: false,
            secret: false,
            start_room: px(0.),
            end_room: px(0.),
            borderless: false,
            has_untyped_insert: false,
            suggestion: None,
            suggestion_pill: SharedString::default(),
            suggestion_a11y: SharedString::default(),
            intercept_vertical_arrows: false,
            pending_image_paste: None,
        }
    }

    /// Takes the most recent pasted image (or error) from the clipboard paste handler.
    pub fn take_pasted_image(&mut self) -> Option<Result<crate::pictures_view::ExtractedPicture, ks_code_core::pictures::PictureError>> {
        self.pending_image_paste.take()
    }

    /// Controls whether bare Up/Down arrows emit `FieldEvent::Up`/`Down` instead of moving the cursor.
    pub fn set_intercept_arrows(&mut self, yes: bool) {
        self.intercept_vertical_arrows = yes;
    }

    /// Shows or clears a grey next-message suggestion (`Spec 31`).
    pub fn set_suggestion(
        &mut self,
        text: Option<SharedString>,
        pill: SharedString,
        a11y: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.suggestion = text.filter(|s| !s.is_empty());
        self.suggestion_pill = pill;
        self.suggestion_a11y = a11y;
        cx.notify();
    }

    pub fn suggestion(&self) -> Option<&SharedString> {
        self.suggestion.as_ref()
    }

    /// True when the field is empty, not IME-composing (e.g. Hindi keyboard), and showing a suggestion.
    pub fn can_accept_suggestion(&self) -> bool {
        self.edit.text().is_empty() && self.edit.marked().is_none() && self.suggestion.is_some()
    }

    /// Hides any active grey suggestion without touching text. Returns `true` if one was hidden.
    pub fn clear_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        if self.suggestion.take().is_some() {
            self.suggestion_a11y = SharedString::default();
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Takes the active grey suggestion into the box via [`insert_untyped`](Field::insert_untyped),
    /// so a leading `!` can never run as a typed command. Never sends anything.
    pub fn accept_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_accept_suggestion() {
            return false;
        }
        let Some(text) = self.suggestion.take() else {
            return false;
        };
        self.suggestion_a11y = SharedString::default();
        self.insert_untyped(&text, cx);
        cx.emit(FieldEvent::SuggestionAccepted);
        true
    }

    /// True only when the current non-empty text was strictly typed by the person (zero pastes
    /// or programmatic insertions such as `@` mentions, `"Send to..."`, or diff comments).
    pub fn is_strictly_typed(&self) -> bool {
        !self.has_untyped_insert
    }

    /// Inserts untrusted/non-typed text (e.g. from `@`, `"Send to..."`, or diff comments) so
    /// a leading `!` will NEVER execute as a typed command (Feature D).
    pub fn insert_untyped(&mut self, text: &str, cx: &mut Context<Self>) {
        self.has_untyped_insert = true;
        self.edit.insert(text);
        self.column = None;
        cx.notify();
    }

    /// Inserts a newline (used when Alt+Enter fires while no answer is running; Feature A).
    pub fn insert_newline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.insert("\n");
        self.changed(window, cx);
    }

    /// The text keeps away from the left end, where a leading icon lies on the field.
    pub fn with_start_room(self, room: Pixels) -> Field {
        Field { start_room: room, ..self }
    }

    /// Renders without its own border/background so a surrounding composer box owns the chrome.
    pub fn borderless(self) -> Field {
        Field { borderless: true, ..self }
    }

    /// The text keeps away from the right end, where a button lies on the field.
    pub fn with_end_room(self, room: Pixels) -> Field {
        Field { end_room: room, ..self }
    }

    /// For a key. It takes only the signs that keys have, each of which is one star.
    pub fn secret(id: &'static str, cx: &mut Context<Self>) -> Field {
        Field { secret: true, ..Field::new(id, 1, cx) }
    }

    pub fn set_words(&mut self, label: SharedString, placeholder: SharedString, cx: &mut Context<Self>) {
        (self.label, self.placeholder) = (label, placeholder);
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.edit.text()
    }

    pub fn edit(&self) -> &Edit {
        &self.edit
    }

    /// Shows another text, without an event and without undo back into the old one.
    pub fn set(&mut self, text: &str, cx: &mut Context<Self>) {
        self.edit.set(text);
        if text.is_empty() {
            self.has_untyped_insert = false;
        }
        self.scroll = Point::default();
        cx.notify();
    }

    /// A new value from accessibility (VoiceOver, Voice Control, a program that operates the app): the whole text, as
    /// if the person had selected all and typed it, so it can be undone. Only text is a value of a field.
    fn set_by_access(&mut self, data: Option<&accesskit::ActionData>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(accesskit::ActionData::Value(text)) = data else { return };
        self.edit.end_composing();
        self.edit.select_all();
        self.edit.insert(text);
        self.changed(window, cx);
    }

    /// Writes something at the cursor, as if it was typed.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.insert(text);
        self.changed(window, cx);
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.column = None;
        if self.secret && !self.edit.text().bytes().all(|b| b.is_ascii_graphic()) {
            let kept: String = self.edit.text().chars().filter(char::is_ascii_graphic).collect();
            self.edit.set(&kept);
        }
        if self.edit.text().is_empty() {
            self.has_untyped_insert = false;
        }
        window.notify_text_input_changed(&self.focus);
        cx.emit(FieldEvent::Changed);
        cx.notify();
    }

    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn go(&mut self, to: Move, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.column = None;
        self.edit.go(to, select);
        self.moved(window, cx);
    }

    fn delete(&mut self, to: Move, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.delete(to) {
            self.changed(window, cx);
        }
    }

    /// One row up (-1) or down (1); over the first and last row to the beginning and end.
    fn go_row(&mut self, by: isize, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((shaped, _)) = &self.shown else { return };
        let row = shaped.row_of(self.edit.cursor());
        let x = self.column.unwrap_or_else(|| shaped.x_of(row, self.edit.cursor()));
        let offset = match row.checked_add_signed(by) {
            None => 0,
            Some(r) if r >= shaped.rows.len() => self.edit.text().len(),
            Some(r) => shaped.nearest(r, x),
        };
        self.edit.place(offset, select);
        self.column = Some(x);
        self.moved(window, cx);
    }

    fn go_row_side(&mut self, end: bool, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((shaped, _)) = &self.shown else { return };
        let row = shaped.row_of(self.edit.cursor());
        let offset = if end { shaped.last_place(row) } else { shaped.rows[row].start };
        self.edit.place(offset, select);
        self.column = None;
        self.moved(window, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        if self.secret {
            return false;
        }
        let text = self.edit.selected().to_owned();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        }
        !text.is_empty()
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let Some((shaped, bounds)) = &self.shown else { return 0 };
        let p = position - bounds.origin + self.scroll;
        if p.y < px(0.) {
            return 0;
        }
        match (p.y / shaped.line_height) as usize {
            row if row < shaped.rows.len() => shaped.nearest(row, p.x),
            _ => self.edit.text().len(),
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let offset = self.offset_at(event.position);
        match event.click_count {
            2 => self.edit.select_word(offset),
            n if n > 2 => self.edit.select_all(),
            _ => {
                self.edit.place(offset, event.modifiers.shift);
                self.selecting = true;
            }
        }
        self.column = None;
        self.moved(window, cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            self.edit.place(self.offset_at(event.position), true);
            self.moved(window, cx);
        }
    }
}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        macro_rules! on {
            ($el:expr, $($action:ident => $do:expr),+ $(,)?) => {
                $el$(.on_action(cx.listener(|this: &mut Self, _: &$action, window, cx| { let run: fn(&mut Self, &mut Window, &mut Context<Self>) = $do; run(this, window, cx) })))+
            };
        }
        let c = cx.global::<Look>().colors;
        let one_line = self.most_rows == 1;
        let show_suggestion = self.can_accept_suggestion();
        let placeholder_for_a11y = if show_suggestion && !self.suggestion_a11y.is_empty() {
            self.suggestion_a11y.clone()
        } else {
            self.placeholder.clone()
        };
        let ghost_overlay = show_suggestion.then(|| {
            let text = self.suggestion.clone().unwrap_or_default();
            let pill = if self.suggestion_pill.is_empty() {
                SharedString::from("Tab")
            } else {
                self.suggestion_pill.clone()
            };
            let a11y = self.suggestion_a11y.clone();
            div()
                .id("field-suggestion-overlay")
                .aria_label(a11y)
                .absolute()
                .inset_0()
                .pl_3()
                .pr(px(12.) + self.end_room)
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .bg(c.surface)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(c.muted)
                        .line_height(relative(BODY_LINE))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(text),
                )
                .child(
                    div()
                        .id("field-suggestion-tab-pill")
                        .role(Role::Button)
                        .aria_label(pill.clone())
                        .flex_none()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(c.border)
                        .bg(c.raised)
                        .text_size(px(11.))
                        .line_height(px(13.))
                        .text_color(c.muted)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.accept_suggestion(cx);
                        }))
                        .child(pill),
                )
        });
        let el = div()
            .id(self.id)
            .key_context("Field")
            .track_focus(&self.focus)
            .role(if one_line { Role::SearchInput } else { Role::MultilineTextInput })
            .aria_label(self.label.clone())
            .aria_placeholder(placeholder_for_a11y)
            .aria_value(if self.secret { "*".repeat(self.edit.text().len()) } else { self.edit.text().to_owned() })
            // The system offers to set the value of every field, and a value that nobody takes is lost without a word.
            .on_a11y_action(AccessibleAction::SetValue, {
                let field = cx.entity().downgrade();
                move |data, window, cx| {
                    let _ = field.update(cx, |f, cx| f.set_by_access(data, window, cx));
                }
            })
            .cursor(CursorStyle::IBeam)
            .w_full()
            .when(!self.borderless, |d| {
                d.pl(px(12.) + self.start_room)
                    .pr(px(12.) + self.end_room)
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .focus(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
            })
            .when(self.borderless, |d| {
                d.pl_1().pr_1().py_1()
            })
            .line_height(relative(BODY_LINE))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false));
        on!(el,
            Backspace => |f, w, cx| f.delete(Move::Left, w, cx),
            Delete => |f, w, cx| f.delete(Move::Right, w, cx),
            DeleteWordLeft => |f, w, cx| f.delete(Move::WordLeft, w, cx),
            DeleteWordRight => |f, w, cx| f.delete(Move::WordRight, w, cx),
            DeleteToRowStart => |f, w, cx| {
                if f.edit.selection().is_empty() { f.go_row_side(false, true, w, cx); }
                if !f.edit.selection().is_empty() { f.delete(Move::Left, w, cx) }
            },
            Left => |f, w, cx| f.go(Move::Left, false, w, cx),
            Right => |f, w, cx| {
                if !f.accept_suggestion(cx) {
                    f.go(Move::Right, false, w, cx);
                }
            },
            Up => |f, w, cx| {
                if f.intercept_vertical_arrows {
                    cx.emit(FieldEvent::Up);
                } else {
                    f.go_row(-1, false, w, cx);
                }
            },
            Down => |f, w, cx| {
                if f.intercept_vertical_arrows {
                    cx.emit(FieldEvent::Down);
                } else {
                    f.go_row(1, false, w, cx);
                }
            },
            WordLeft => |f, w, cx| f.go(Move::WordLeft, false, w, cx),
            WordRight => |f, w, cx| f.go(Move::WordRight, false, w, cx),
            RowStart => |f, w, cx| f.go_row_side(false, false, w, cx),
            RowEnd => |f, w, cx| f.go_row_side(true, false, w, cx),
            TextStart => |f, w, cx| f.go(Move::Start, false, w, cx),
            TextEnd => |f, w, cx| f.go(Move::End, false, w, cx),
            SelectLeft => |f, w, cx| f.go(Move::Left, true, w, cx),
            SelectRight => |f, w, cx| f.go(Move::Right, true, w, cx),
            SelectUp => |f, w, cx| f.go_row(-1, true, w, cx),
            SelectDown => |f, w, cx| f.go_row(1, true, w, cx),
            SelectWordLeft => |f, w, cx| f.go(Move::WordLeft, true, w, cx),
            SelectWordRight => |f, w, cx| f.go(Move::WordRight, true, w, cx),
            SelectRowStart => |f, w, cx| f.go_row_side(false, true, w, cx),
            SelectRowEnd => |f, w, cx| f.go_row_side(true, true, w, cx),
            SelectTextStart => |f, w, cx| f.go(Move::Start, true, w, cx),
            SelectTextEnd => |f, w, cx| f.go(Move::End, true, w, cx),
            SelectAll => |f, w, cx| { f.edit.select_all(); f.moved(w, cx) },
            Cut => |f, w, cx| if f.copy(cx) { f.delete(Move::Left, w, cx) },
            Copy => |f, _, cx| { f.copy(cx); },
            Paste => |f, w, cx| {
                if let Some(item) = cx.read_from_clipboard() {
                    match crate::pictures_view::extract_image_from_clipboard(&item) {
                        Ok(Some(pic)) => {
                            f.pending_image_paste = Some(Ok(pic));
                            cx.emit(FieldEvent::ImagePasted);
                            return;
                        }
                        Ok(None) => {}
                        Err(err) => {
                            f.pending_image_paste = Some(Err(err));
                            cx.emit(FieldEvent::ImagePasted);
                            return;
                        }
                    }
                    if let Some(text) = item.text() {
                        f.has_untyped_insert = true;
                        f.edit.insert(&text);
                        f.changed(w, cx);
                    }
                }
            },
            Undo => |f, w, cx| { f.edit.undo(); f.changed(w, cx) },
            Redo => |f, w, cx| { f.edit.redo(); f.changed(w, cx) },
            NewLine => |f, w, cx| { f.edit.insert("\n"); f.changed(w, cx) },
            Submit => |_, _, cx| cx.emit(FieldEvent::Submit),
            AltSubmit => |_, _, cx| cx.emit(FieldEvent::AltSubmit),
            Cancel => |_, _, cx| cx.emit(FieldEvent::Cancel),
        )
        .relative()
        .child(Text { field: cx.entity() })
        .children(ghost_overlay)
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let found = self.edit.from_utf16(&range);
        *actual = Some(self.edit.to_utf16(&found));
        Some(if self.secret { "*".repeat(found.len()) } else { self.edit.text()[found].to_owned() })
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.edit.to_utf16(&self.edit.selection()), reversed: self.edit.reversed() })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.select_utf16(&range);
        self.moved(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.edit.text().encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.edit.marked().map(|m| self.edit.to_utf16(&m))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.end_composing();
        self.changed(window, cx);
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.commit(range, text);
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit.compose(range, text, selected);
        self.changed(window, cx);
    }

    fn bounds_for_range(&mut self, range: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let Some((shaped, _)) = &self.shown else {
            // The box was empty when it was drawn: the cursor is at its beginning. Without an answer Windows
            // puts the suggestions of a Hindi keyboard into a corner of the screen (CD-010).
            return Some(Bounds::new(bounds.origin, size(px(0.), self.line_height)));
        };
        let range = self.edit.from_utf16(&range);
        if range.end > shaped.len {
            return None; // not drawn yet
        }
        let row = shaped.row_of(range.start);
        let top = shaped.line_height * row as f32;
        let left = shaped.x_of(row, range.start);
        let right = if shaped.row_of(range.end) == row { shaped.x_of(row, range.end) } else { left };
        Some(Bounds::new(bounds.origin - self.scroll + point(left, top), size(right - left, shaped.line_height)))
    }

    fn character_index_for_point(&mut self, position: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.shown.as_ref()?;
        let offset = self.offset_at(position);
        Some(self.edit.to_utf16(&(0..offset)).end)
    }
}

/// One row on the screen: a line of the text, or a part of one that was too wide.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    line: usize,
    /// Bytes of the whole text; `end` is the first byte that is not in the row.
    start: usize,
    end: usize,
    /// Where the row begins in the line as if it had not been wrapped.
    left: Pixels,
}

/// A text with the place of each of its akshars.
struct Shaped {
    lines: Vec<WrappedLine>,
    /// The first byte of each line.
    starts: Vec<usize>,
    rows: Vec<Row>,
    bounds: Vec<usize>,
    line_height: Pixels,
    len: usize,
}

impl Shaped {
    fn new(text: &str, runs: &[TextRun], font_size: Pixels, line_height: Pixels, width: Option<Pixels>, window: &Window) -> Shaped {
        let lines: Vec<WrappedLine> = window.text_system().shape_text(text.to_owned().into(), font_size, runs, width, None).map(|l| l.into_iter().collect()).unwrap_or_default();
        let bounds = grapheme_boundary_offsets(text);
        let (mut starts, mut rows, mut at) = (Vec::new(), Vec::<Row>::new(), 0);
        for (n, line) in lines.iter().enumerate() {
            starts.push(at);
            rows.push(Row { line: n, start: at, end: at + line.len(), left: px(0.) });
            for wrap in &line.wrap_boundaries {
                let glyph = &line.unwrapped_layout.runs[wrap.run_ix].glyphs[wrap.glyph_ix];
                // The first glyph of a row may be a matra that belongs after its letter: the row
                // starts where the akshar does.
                let start = bounds[bounds.partition_point(|b| *b <= at + glyph.index) - 1];
                let before = rows.last_mut().expect("a row was pushed above");
                if start > before.start {
                    let end = std::mem::replace(&mut before.end, start);
                    rows.push(Row { line: n, start, end, left: glyph.position.x });
                }
            }
            at += line.len() + 1;
        }
        if rows.is_empty() {
            starts.push(0);
            rows.push(Row { line: 0, start: 0, end: 0, left: px(0.) });
        }
        Shaped { lines, starts, rows, bounds, line_height, len: text.len() }
    }

    fn height(&self) -> Pixels {
        self.line_height * self.rows.len() as f32
    }

    /// The row of a place; where a row was wrapped, the place is at the beginning of the next.
    fn row_of(&self, offset: usize) -> usize {
        self.rows.partition_point(|r| r.start <= offset).saturating_sub(1)
    }

    fn x_of(&self, row: usize, offset: usize) -> Pixels {
        let r = &self.rows[row];
        let Some(line) = self.lines.get(r.line) else { return px(0.) };
        line.unwrapped_layout.x_for_index(offset.min(r.end) - self.starts[r.line]) - r.left
    }

    /// The last place the cursor can have in a row.
    fn last_place(&self, row: usize) -> usize {
        let wrapped = self.rows.get(row + 1).is_some_and(|next| next.line == self.rows[row].line);
        let end = self.rows[row].end;
        if wrapped { self.bounds[self.bounds.partition_point(|b| *b < end) - 1].max(self.rows[row].start) } else { end }
    }

    /// The place in a row that is nearest to `x`.
    fn nearest(&self, row: usize, x: Pixels) -> usize {
        let (first, last) = (self.rows[row].start, self.last_place(row));
        let from = self.bounds.partition_point(|b| *b < first);
        let to = self.bounds.partition_point(|b| *b <= last);
        let distance = |b: &usize| f32::from(self.x_of(row, *b) - x).abs();
        self.bounds[from..to].iter().copied().min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(first)
    }
}

/// The text itself inside the field's frame.
struct Text {
    field: Entity<Field>,
}

struct Ready {
    shaped: Rc<Shaped>,
    /// False when the placeholder is shown: the cursor is then at the beginning.
    real: bool,
    scroll: Point<Pixels>,
}

impl Text {
    fn shape(field: &Entity<Field>, style: &gpui::TextStyle, width: Option<Pixels>, window: &Window, cx: &App) -> Shaped {
        let f = field.read(cx);
        let c = cx.global::<Look>().colors;
        let empty = f.edit.text().is_empty();
        let stars = if f.secret { "*".repeat(f.edit.text().len()) } else { String::new() };
        let text = match (empty, f.secret) {
            (true, _) => f.placeholder.as_ref(),
            (_, true) => &stars,
            _ => f.edit.text(),
        };
        let run = |len: usize, underline: bool| TextRun {
            len,
            font: style.font(),
            color: if empty { c.muted } else { c.text },
            background_color: None,
            underline: underline.then(|| UnderlineStyle { color: Some(c.text), thickness: px(1.), wavy: false }),
            strikethrough: None,
        };
        let runs = match f.edit.marked() {
            Some(m) => vec![run(m.start, false), run(m.len(), true), run(text.len() - m.end, false)],
            None => vec![run(text.len(), false)],
        };
        let rem = window.rem_size();
        let font_size = style.font_size.to_pixels(rem);
        let line_height = style.line_height.to_pixels(style.font_size, rem).round();
        let width = if f.most_rows == 1 { None } else { width };
        Shaped::new(text, &runs, font_size, line_height, width, window)
    }
}

impl Element for Text {
    type RequestLayoutState = ();
    type PrepaintState = Ready;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let (field, text_style) = (self.field.clone(), window.text_style());
        let style = Style { size: size(relative(1.).into(), gpui::Length::Auto), ..Default::default() };
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let shaped = Text::shape(&field, &text_style, width, window, cx);
            let rows = shaped.rows.len().min(field.read(cx).most_rows);
            size(width.unwrap_or(px(0.)), shaped.line_height * rows as f32)
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Ready {
        let shaped = Rc::new(Text::shape(&self.field, &window.text_style(), Some(bounds.size.width), window, cx));
        let f = self.field.read(cx);
        let real = !f.edit.text().is_empty();
        let mut scroll = f.scroll;
        if real {
            // Just as far as needed to see the cursor, and never past the end.
            let row = shaped.row_of(f.edit.cursor());
            let (x, y) = (shaped.x_of(row, f.edit.cursor()), shaped.line_height * row as f32);
            scroll.y = scroll.y.min(y).max(y + shaped.line_height - bounds.size.height).min((shaped.height() - bounds.size.height).max(px(0.))).max(px(0.));
            scroll.x = if f.most_rows == 1 { scroll.x.min(x).max(x + px(2.) - bounds.size.width).max(px(0.)) } else { px(0.) };
        } else {
            scroll = Point::default();
        }
        Ready { shaped, real, scroll }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), ready: &mut Ready, window: &mut Window, cx: &mut App) {
        let f = self.field.read(cx);
        let (focus, selection, cursor) = (f.focus.clone(), f.edit.selection(), f.edit.cursor());
        let c = cx.global::<Look>().colors;
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.field.clone()), cx);
        let Ready { shaped, real, scroll } = ready;
        let origin = bounds.origin - *scroll;
        let high = shaped.line_height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if *real && !selection.is_empty() {
                for (n, row) in shaped.rows.iter().enumerate().filter(|(_, r)| r.start < selection.end && r.end >= selection.start) {
                    let (from, to) = (selection.start.max(row.start), selection.end.min(row.end));
                    let left = shaped.x_of(n, from);
                    // A selected line end is shown as a small step.
                    let step = if selection.end > row.end { px(4.) } else { px(0.) };
                    let width = shaped.x_of(n, to) - left + step;
                    window.paint_quad(fill(Bounds::new(origin + point(left, high * n as f32), size(width, high)), c.accent.opacity(0.28)));
                }
            }
            let mut top = origin.y;
            for line in &shaped.lines {
                // A line that cannot be drawn is left out; the text itself is not affected.
                let _ = line.paint(point(origin.x, top), high, TextAlign::Left, None, window, cx);
                top += line.size(high).height;
            }
            if focus.is_focused(window) && selection.is_empty() {
                let (x, row) = if *real { (shaped.x_of(shaped.row_of(cursor), cursor), shaped.row_of(cursor)) } else { (px(0.), 0) };
                window.paint_quad(fill(Bounds::new(origin + point(x, high * row as f32 + px(2.)), size(px(2.), high - px(4.))), c.accent));
            }
        });
        let shown = if *real { Some((ready.shaped.clone(), bounds)) } else { None };
        let scroll = ready.scroll;
        self.field.update(cx, |f, _| (f.shown, f.line_height, f.scroll) = (shown, high, scroll));
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "field_test.rs"]
mod tests;
