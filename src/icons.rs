//! Single vector icon family for Karya Code (Spec 42 §Icons, win 9).
//!
//! All icons are drawn on a 16×16 grid with a 1.5 px stroke (scaled proportionally) using pure
//! GPUI `PathBuilder` + `canvas` + `paint_quad` — zero icon fonts, zero picture files, zero new
//! crates, and identical appearance on macOS and Windows (including 125% display scaling).

use std::f32::consts::TAU;

use gpui::{
    AnyView, App, AppContext, Bounds, BoxShadow, Context, ElementId, Hsla, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, Pixels, Point, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, px, size,
};

use crate::theme::{COMPACT_LINE, Colors};

/// Every icon in the Karya Code 16×16 stroke family (`joint-sample.html`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Search,
    Trash,
    Folder,
    FolderPlus,
    FolderMove,
    More,
    NewChat,
    Plus,
    Split,
    Archive,
    Pencil,
    X,
    ChevR,
    ChevD,
    Undo,
    Flag,
    Terminal,
    Settings,
    Lock,
    EyeOff,
    Agents,
    Chain,
    Diff,
    Back,
    Mic,
    Send,
    Play,
    Stop,
    Shield,
    Copy,
    SendTo,
    Branch,
    Board,
    Wider,
    ArrowU,
    ArrowD,
    Check,
    CheckBox,
    Square,
    Refresh,
    File,
    At,
    Format,
    Image,
}

impl Icon {
    pub const ALL: [Icon; 44] = [
        Icon::Search,
        Icon::Trash,
        Icon::Folder,
        Icon::FolderPlus,
        Icon::FolderMove,
        Icon::More,
        Icon::NewChat,
        Icon::Plus,
        Icon::Split,
        Icon::Archive,
        Icon::Pencil,
        Icon::X,
        Icon::ChevR,
        Icon::ChevD,
        Icon::Undo,
        Icon::Flag,
        Icon::Terminal,
        Icon::Settings,
        Icon::Lock,
        Icon::EyeOff,
        Icon::Agents,
        Icon::Chain,
        Icon::Diff,
        Icon::Back,
        Icon::Mic,
        Icon::Send,
        Icon::Play,
        Icon::Stop,
        Icon::Shield,
        Icon::Copy,
        Icon::SendTo,
        Icon::Branch,
        Icon::Board,
        Icon::Wider,
        Icon::ArrowU,
        Icon::ArrowD,
        Icon::Check,
        Icon::CheckBox,
        Icon::Square,
        Icon::Refresh,
        Icon::File,
        Icon::At,
        Icon::Format,
        Icon::Image,
    ];
}

struct Pen<'a> {
    origin: Point<Pixels>,
    scale: f32,
    stroke: f32,
    color: Hsla,
    window: &'a mut Window,
}

impl Pen<'_> {
    fn pt(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            self.origin.x + px(x * self.scale),
            self.origin.y + px(y * self.scale),
        )
    }

    fn stroke_builder(&self) -> PathBuilder {
        PathBuilder::stroke(px(self.stroke))
    }

    fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32) {
        let mut p = self.stroke_builder();
        p.move_to(self.pt(x1, y1));
        p.line_to(self.pt(x2, y2));
        if let Ok(path) = p.build() {
            self.window.paint_path(path, self.color);
        }
    }

    fn polyline(&mut self, pts: &[(f32, f32)], closed: bool) {
        if pts.len() < 2 {
            return;
        }
        let mut p = self.stroke_builder();
        p.move_to(self.pt(pts[0].0, pts[0].1));
        for &(x, y) in &pts[1..] {
            p.line_to(self.pt(x, y));
        }
        if closed {
            p.close();
        }
        if let Ok(path) = p.build() {
            self.window.paint_path(path, self.color);
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.arc(cx, cy, r, 0.0, TAU, 24);
    }

    fn arc(&mut self, cx: f32, cy: f32, r: f32, start_rad: f32, sweep_rad: f32, segments: usize) {
        let mut p = self.stroke_builder();
        for i in 0..=segments {
            let t = i as f32 / segments.max(1) as f32;
            let a = start_rad + sweep_rad * t;
            let pt = self.pt(cx + r * a.cos(), cy + r * a.sin());
            if i == 0 {
                p.move_to(pt);
            } else {
                p.line_to(pt);
            }
        }
        if let Ok(path) = p.build() {
            self.window.paint_path(path, self.color);
        }
    }

    fn dot(&mut self, cx: f32, cy: f32, r: f32) {
        let d = r * 2.0 * self.scale;
        let b = Bounds::new(self.pt(cx - r, cy - r), size(px(d), px(d)));
        self.window.paint_quad(fill(b, self.color).corner_radii(px(r * self.scale)));
    }

    fn rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let b = Bounds::new(
            self.pt(x, y),
            size(px(w * self.scale), px(h * self.scale)),
        );
        let q = gpui::quad(
            b,
            px(r * self.scale),
            gpui::transparent_black(),
            px(self.stroke),
            self.color,
            gpui::BorderStyle::Solid,
        );
        self.window.paint_quad(q);
    }

    fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let b = Bounds::new(
            self.pt(x, y),
            size(px(w * self.scale), px(h * self.scale)),
        );
        self.window
            .paint_quad(fill(b, self.color).corner_radii(px(r * self.scale)));
    }

    fn folder_outline(&mut self) {
        self.polyline(
            &[
                (2.0, 4.5),
                (2.5, 3.6),
                (6.2, 3.6),
                (7.5, 5.0),
                (13.2, 5.0),
                (14.0, 5.8),
                (14.0, 12.2),
                (13.2, 13.0),
                (2.8, 13.0),
                (2.0, 12.2),
            ],
            true,
        );
    }
}

fn paint_icon(bounds: Bounds<Pixels>, icon: Icon, color: Hsla, window: &mut Window) {
    let side = bounds.size.width.as_f32().min(bounds.size.height.as_f32()).max(8.0);
    let scale = side / 16.0;
    let stroke = (1.5 * scale).max(1.0);
    let mut pen = Pen {
        origin: bounds.origin,
        scale,
        stroke,
        color,
        window,
    };

    match icon {
        Icon::Search => {
            pen.circle(7.0, 7.0, 4.2);
            pen.line(10.2, 10.2, 13.5, 13.5);
        }
        Icon::Trash => {
            pen.line(3.0, 4.5, 13.0, 4.5);
            pen.polyline(&[(6.0, 4.5), (6.0, 3.0), (10.0, 3.0), (10.0, 4.5)], false);
            pen.polyline(&[(4.5, 4.5), (5.1, 13.0), (10.9, 13.0), (11.5, 4.5)], false);
            pen.line(6.8, 7.0, 6.8, 10.8);
            pen.line(9.2, 7.0, 9.2, 10.8);
        }
        Icon::Folder => {
            pen.folder_outline();
        }
        Icon::FolderPlus => {
            pen.folder_outline();
            pen.line(8.0, 7.3, 8.0, 10.7);
            pen.line(6.3, 9.0, 9.7, 9.0);
        }
        Icon::FolderMove => {
            pen.folder_outline();
            pen.line(5.8, 9.0, 10.2, 9.0);
            pen.polyline(&[(8.5, 7.3), (10.3, 9.0), (8.5, 10.7)], false);
        }
        Icon::More => {
            pen.dot(3.5, 8.0, 1.1);
            pen.dot(8.0, 8.0, 1.1);
            pen.dot(12.5, 8.0, 1.1);
        }
        Icon::NewChat => {
            pen.polyline(
                &[
                    (7.5, 3.0),
                    (3.6, 3.0),
                    (2.5, 4.1),
                    (2.5, 12.6),
                    (3.6, 13.8),
                    (12.4, 13.8),
                    (13.5, 12.6),
                    (13.5, 9.0),
                ],
                false,
            );
            pen.polyline(
                &[(11.8, 2.4), (13.6, 4.2), (7.7, 10.1), (5.3, 10.7), (5.9, 8.3)],
                true,
            );
        }
        Icon::Plus => {
            pen.line(8.0, 3.0, 8.0, 13.0);
            pen.line(3.0, 8.0, 13.0, 8.0);
        }
        Icon::Split => {
            pen.rounded_rect(2.0, 3.0, 12.0, 10.0, 1.6);
            pen.line(8.0, 3.0, 8.0, 13.0);
        }
        Icon::Archive => {
            pen.rounded_rect(2.0, 3.0, 12.0, 3.0, 0.8);
            pen.polyline(
                &[(3.2, 6.0), (3.2, 12.6), (4.0, 13.2), (12.0, 13.2), (12.8, 12.6), (12.8, 6.0)],
                false,
            );
            pen.line(6.5, 9.0, 9.5, 9.0);
        }
        Icon::Pencil => {
            pen.polyline(&[(10.8, 2.7), (13.3, 5.2), (5.5, 13.0), (2.5, 13.5), (3.0, 10.5)], true);
            pen.line(9.4, 4.1, 11.9, 6.6);
        }
        Icon::X => {
            pen.line(4.0, 4.0, 12.0, 12.0);
            pen.line(12.0, 4.0, 4.0, 12.0);
        }
        Icon::ChevR => {
            pen.polyline(&[(6.2, 4.0), (10.2, 8.0), (6.2, 12.0)], false);
        }
        Icon::ChevD => {
            pen.polyline(&[(4.0, 6.2), (8.0, 10.2), (12.0, 6.2)], false);
        }
        Icon::Undo => {
            pen.line(3.5, 6.5, 9.5, 6.5);
            pen.arc(9.5, 10.0, 3.5, -TAU * 0.25, TAU * 0.5, 14);
            pen.line(9.5, 13.5, 7.0, 13.5);
            pen.polyline(&[(6.0, 4.0), (3.5, 6.5), (6.0, 9.0)], false);
        }
        Icon::Flag => {
            pen.line(3.5, 14.0, 3.5, 2.5);
            pen.polyline(&[(3.5, 3.0), (11.5, 3.0), (9.7, 6.0), (11.5, 9.0), (3.5, 9.0)], false);
        }
        Icon::Terminal => {
            pen.rounded_rect(2.0, 3.0, 12.0, 10.0, 1.6);
            pen.polyline(&[(5.0, 6.5), (7.5, 8.5), (5.0, 10.5)], false);
            pen.line(8.5, 10.5, 11.0, 10.5);
        }
        Icon::Settings => {
            pen.circle(8.0, 8.0, 2.2);
            pen.circle(8.0, 8.0, 4.3);
            pen.line(8.0, 2.0, 8.0, 3.6);
            pen.line(8.0, 12.4, 8.0, 14.0);
            pen.line(2.0, 8.0, 3.6, 8.0);
            pen.line(12.4, 8.0, 14.0, 8.0);
            pen.line(3.8, 3.8, 4.9, 4.9);
            pen.line(11.1, 11.1, 12.2, 12.2);
            pen.line(12.2, 3.8, 11.1, 4.9);
            pen.line(4.9, 11.1, 3.8, 12.2);
        }
        Icon::Lock => {
            pen.rounded_rect(3.2, 7.2, 9.6, 6.3, 1.4);
            pen.line(5.4, 7.2, 5.4, 5.3);
            pen.arc(8.0, 5.3, 2.6, TAU * 0.5, TAU * 0.5, 14);
            pen.line(10.6, 5.3, 10.6, 7.2);
        }
        Icon::EyeOff => {
            let mut p = pen.stroke_builder();
            p.move_to(pen.pt(2.0, 8.0));
            p.curve_to(pen.pt(14.0, 8.0), pen.pt(8.0, 2.2));
            if let Ok(path) = p.build() {
                pen.window.paint_path(path, pen.color);
            }
            let mut p2 = pen.stroke_builder();
            p2.move_to(pen.pt(2.0, 8.0));
            p2.curve_to(pen.pt(14.0, 8.0), pen.pt(8.0, 13.8));
            if let Ok(path) = p2.build() {
                pen.window.paint_path(path, pen.color);
            }
            pen.circle(8.0, 8.0, 1.6);
            pen.line(2.5, 2.5, 13.5, 13.5);
        }
        Icon::Agents => {
            pen.circle(6.0, 5.5, 2.0);
            pen.arc(6.0, 12.5, 3.5, TAU * 0.5, TAU * 0.5, 14);
            pen.circle(11.2, 6.2, 1.6);
            pen.arc(11.0, 12.5, 2.7, -TAU * 0.25, TAU * 0.25, 10);
        }
        Icon::Chain => {
            pen.line(7.0, 4.5, 13.5, 4.5);
            pen.line(7.0, 8.0, 13.5, 8.0);
            pen.line(7.0, 11.5, 13.5, 11.5);
            pen.polyline(&[(2.5, 4.5), (3.5, 5.5), (5.3, 3.7)], false);
            pen.dot(3.6, 8.0, 0.9);
            pen.dot(3.6, 11.5, 0.9);
        }
        Icon::Diff => {
            pen.rounded_rect(2.5, 2.5, 11.0, 11.0, 1.8);
            pen.line(8.0, 5.0, 8.0, 8.6);
            pen.line(6.2, 6.8, 9.8, 6.8);
            pen.line(6.2, 10.6, 9.8, 10.6);
        }
        Icon::Back => {
            pen.line(13.0, 8.0, 3.5, 8.0);
            pen.polyline(&[(7.0, 4.5), (3.5, 8.0), (7.0, 11.5)], false);
        }
        Icon::Mic => {
            pen.rounded_rect(6.0, 2.2, 4.0, 6.8, 2.0);
            pen.arc(8.0, 7.5, 4.2, 0.0, TAU * 0.5, 16);
            pen.line(8.0, 11.7, 8.0, 13.8);
            pen.line(6.0, 13.8, 10.0, 13.8);
        }
        Icon::Send => {
            pen.line(8.0, 12.5, 8.0, 3.5);
            pen.polyline(&[(4.4, 7.0), (8.0, 3.4), (11.6, 7.0)], false);
        }
        Icon::Play => {
            pen.polyline(&[(5.0, 3.6), (12.4, 8.0), (5.0, 12.4)], true);
        }
        Icon::Stop => {
            pen.fill_rounded_rect(4.6, 4.6, 6.8, 6.8, 1.2);
        }
        Icon::Shield => {
            pen.polyline(
                &[
                    (8.0, 2.2),
                    (13.0, 4.2),
                    (13.0, 7.9),
                    (11.6, 11.3),
                    (8.0, 14.0),
                    (4.4, 11.3),
                    (3.0, 7.9),
                    (3.0, 4.2),
                ],
                true,
            );
        }
        Icon::Copy => {
            pen.rounded_rect(5.2, 5.2, 8.0, 8.0, 1.4);
            pen.polyline(
                &[(10.8, 5.2), (10.8, 3.9), (9.8, 2.5), (3.5, 2.5), (2.5, 3.9), (2.5, 9.8), (3.9, 10.8), (5.2, 10.8)],
                false,
            );
        }
        Icon::SendTo => {
            pen.polyline(&[(9.5, 3.0), (13.0, 6.5), (9.5, 11.0), (9.5, 8.7)], false);
            let mut p = pen.stroke_builder();
            p.move_to(pen.pt(9.5, 5.2));
            p.curve_to(pen.pt(3.0, 12.0), pen.pt(4.5, 5.2));
            if let Ok(path) = p.build() {
                pen.window.paint_path(path, pen.color);
            }
            let mut p2 = pen.stroke_builder();
            p2.move_to(pen.pt(3.0, 12.0));
            p2.curve_to(pen.pt(9.5, 8.7), pen.pt(5.5, 8.8));
            if let Ok(path) = p2.build() {
                pen.window.paint_path(path, pen.color);
            }
        }
        Icon::Branch => {
            pen.circle(4.5, 3.8, 1.5);
            pen.circle(4.5, 12.2, 1.5);
            pen.circle(11.5, 5.5, 1.5);
            pen.line(4.5, 5.3, 4.5, 10.7);
            let mut p = pen.stroke_builder();
            p.move_to(pen.pt(11.5, 7.0));
            p.curve_to(pen.pt(4.5, 10.0), pen.pt(11.5, 10.0));
            if let Ok(path) = p.build() {
                pen.window.paint_path(path, pen.color);
            }
        }
        Icon::Board => {
            pen.rounded_rect(2.0, 2.8, 12.0, 10.4, 1.6);
            pen.line(6.0, 2.8, 6.0, 13.2);
            pen.line(10.0, 2.8, 10.0, 13.2);
        }
        Icon::Wider => {
            pen.line(2.5, 8.0, 13.5, 8.0);
            pen.polyline(&[(5.0, 5.5), (2.5, 8.0), (5.0, 10.5)], false);
            pen.polyline(&[(11.0, 5.5), (13.5, 8.0), (11.0, 10.5)], false);
        }
        Icon::ArrowU => {
            pen.line(8.0, 13.0, 8.0, 3.5);
            pen.polyline(&[(4.5, 7.0), (8.0, 3.5), (11.5, 7.0)], false);
        }
        Icon::ArrowD => {
            pen.line(8.0, 3.0, 8.0, 12.5);
            pen.polyline(&[(4.5, 9.0), (8.0, 12.5), (11.5, 9.0)], false);
        }
        Icon::Check => {
            pen.polyline(&[(3.2, 8.4), (6.2, 11.4), (12.8, 4.6)], false);
        }
        Icon::CheckBox => {
            pen.rounded_rect(2.5, 2.5, 11.0, 11.0, 2.0);
            pen.polyline(&[(5.2, 8.2), (7.2, 10.2), (11.0, 6.0)], false);
        }
        Icon::Square => {
            pen.rounded_rect(2.5, 2.5, 11.0, 11.0, 2.0);
        }
        Icon::Refresh => {
            pen.arc(8.0, 8.0, 4.8, -0.5, TAU * 0.80, 22);
            pen.polyline(&[(12.6, 2.8), (12.6, 5.7), (9.7, 5.7)], false);
        }
        Icon::File => {
            pen.polyline(
                &[
                    (4.0, 2.3),
                    (9.2, 2.3),
                    (12.5, 5.6),
                    (12.5, 13.0),
                    (11.8, 13.7),
                    (3.7, 13.7),
                    (3.0, 13.0),
                    (3.0, 3.0),
                ],
                true,
            );
            pen.polyline(&[(9.2, 2.3), (9.2, 5.6), (12.5, 5.6)], false);
        }
        Icon::At => {
            pen.circle(8.0, 8.0, 2.4);
            pen.arc(8.0, 8.0, 5.4, 0.3, TAU * 0.88, 26);
            pen.line(10.4, 5.6, 10.4, 9.2);
            pen.arc(11.9, 9.2, 1.5, TAU * 0.5, -TAU * 0.5, 10);
        }
        Icon::Format => {
            pen.line(2.5, 4.0, 13.5, 4.0);
            pen.line(2.5, 8.0, 10.0, 8.0);
            pen.line(2.5, 12.0, 12.0, 12.0);
        }
        Icon::Image => {
            pen.rounded_rect(2.2, 3.0, 11.6, 10.0, 1.6);
            pen.circle(5.8, 6.4, 1.1);
            pen.polyline(&[(3.2, 11.8), (6.4, 8.8), (8.8, 11.0), (10.8, 9.2), (12.8, 11.8)], false);
        }
    }
}

/// Decorative 16×16 vector icon element (callers attach `aria_label` and `tooltip` on the button).
pub fn icon(kind: Icon, size_px: f32, color: Hsla) -> impl IntoElement {
    let clamped = size_px.max(8.0);
    div().size(px(clamped)).flex_none().child(
        canvas(
            move |_, _, _| (),
            move |bounds, (), window, _| paint_icon(bounds, kind, color, window),
        )
        .size_full(),
    )
}

/// Minimal tooltip bubble shown by GPUI after the platform hover delay (~0.5 s).
pub struct TipView {
    label: SharedString,
    c: Colors,
}

impl Render for TipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(5.))
            .bg(self.c.text)
            .text_color(self.c.bg)
            .text_size(px(11.))
            .line_height(gpui::relative(COMPACT_LINE))
            .whitespace_nowrap()
            .child(self.label.clone())
    }
}

/// Creates a GPUI tooltip view builder displaying `label`.
pub fn tooltip(label: SharedString, c: Colors) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        let label = label.clone();
        cx.new(move |_| TipView { label, c }).into()
    }
}

/// A crisp 2 px focus ring with zero layout shift. It lies inside the element: gpui fills the whole area behind
/// an outer shadow, so on a button without its own background that one was a solid block over the text.
pub fn focus_ring(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }]
}

/// Square icon-only button (`24×24` default, `28×28` top bar) with screen-reader name and hover tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    kind: Icon,
    label: SharedString,
    c: Colors,
) -> gpui::Stateful<gpui::Div> {
    icon_button_styled(id, kind, 16.0, 24.0, label, c.subtle, c.hairline, c.text, c)
}

/// Square icon-only destructive button that turns `removed` red only under the mouse (Spec 42 §Icons).
pub fn icon_button_danger(
    id: impl Into<ElementId>,
    kind: Icon,
    label: SharedString,
    c: Colors,
) -> gpui::Stateful<gpui::Div> {
    icon_button_styled(id, kind, 16.0, 24.0, label, c.subtle, c.removed_bg, c.removed, c)
}

/// Icon-only button with explicit icon size, hit-target box, and resting colour.
pub fn icon_button_sized(
    id: impl Into<ElementId>,
    kind: Icon,
    icon_px: f32,
    box_px: f32,
    label: SharedString,
    color: Hsla,
    c: Colors,
) -> gpui::Stateful<gpui::Div> {
    icon_button_styled(id, kind, icon_px, box_px, label, color, c.hairline, c.text, c)
}

#[allow(clippy::too_many_arguments)]
fn icon_button_styled(
    id: impl Into<ElementId>,
    kind: Icon,
    icon_px: f32,
    box_px: f32,
    label: SharedString,
    color: Hsla,
    hover_bg: Hsla,
    hover_fg: Hsla,
    c: Colors,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tooltip(tooltip(label, c))
        .focusable()
        .tab_stop(true)
        .flex_none()
        .w(px(box_px))
        .h(px(box_px))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .flex()
        .items_center()
        .justify_center()
        .text_color(color)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .focus_visible(|s| s.border_color(c.accent).shadow(focus_ring(c.accent)))
        .child(icon(kind, icon_px, color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    struct IconGallery {
        dark: bool,
    }

    impl Render for IconGallery {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let c = Colors::new(self.dark);
            let mut row = div().flex().flex_wrap().gap_2().p_2().bg(c.surface);
            for (i, &kind) in Icon::ALL.iter().enumerate() {
                row = row
                    .child(icon(kind, 16.0, c.subtle))
                    .child(icon(kind, 20.0, c.text))
                    .child(icon_button(("ico-btn", i), kind, SharedString::from(format!("{kind:?}")), c));
            }
            row
        }
    }

    #[gpui::test]
    fn all_icons_render_cleanly_light_and_dark(cx: &mut TestAppContext) {
        assert_eq!(Icon::ALL.len(), 44);
        for dark in [false, true] {
            let (_, cx) = cx.add_window_view(|_, _| IconGallery { dark });
            cx.run_until_parked();
        }
    }
}
