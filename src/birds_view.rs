//! Vector weaver-bird badges for Karya project areas (`mockups/karya-projects.html`, Spec 24 §6).
//!
//! Drawn purely with GPUI vector primitives (`canvas` + `PathBuilder` + `paint_quad`) — zero image
//! files, zero new crates, and zero timers when closed or resting.

use gpui::{
    App, Bounds, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Point, Styled, Window,
    canvas, div, fill, point, px, rgb, size,
};

/// The six area birds defined by `mockups/karya-projects.html`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AreaKind {
    Lead,
    Player,
    Library,
    Tv,
    Tests,
    Words,
}

impl AreaKind {
    pub const ALL: [AreaKind; 6] = [
        AreaKind::Lead,
        AreaKind::Player,
        AreaKind::Library,
        AreaKind::Tv,
        AreaKind::Tests,
        AreaKind::Words,
    ];

    /// Exact `(body_hex, detail_hex)` palette from the mockup.
    pub const fn hues(self) -> (u32, u32) {
        match self {
            AreaKind::Lead => (0xe8b93c, 0x6b4a16),
            AreaKind::Player => (0x5bb8e0, 0x1c4d66),
            AreaKind::Library => (0xee8a5c, 0x7a3518),
            AreaKind::Tv => (0xa78be0, 0x46307a),
            AreaKind::Tests => (0x8fc46a, 0x37591f),
            AreaKind::Words => (0xea86ad, 0x742a4a),
        }
    }

    pub fn colors(self) -> (Hsla, Hsla) {
        let (body, detail) = self.hues();
        (Hsla::from(rgb(body)), Hsla::from(rgb(detail)))
    }

    pub const fn has_crown(self) -> bool {
        matches!(self, AreaKind::Lead)
    }

    pub const fn label(self) -> &'static str {
        match self {
            AreaKind::Lead => "Lead",
            AreaKind::Player => "Player",
            AreaKind::Library => "Library",
            AreaKind::Tv => "TV",
            AreaKind::Tests => "Tests",
            AreaKind::Words => "Words",
        }
    }
}

/// Animation and pose state for a bird badge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BirdState {
    pub working: bool,
    pub reduced_motion: bool,
    /// Cycle position in `[0.0, 1.0)` supplied by the host while open and working.
    pub phase: f32,
}

impl BirdState {
    pub const fn resting() -> Self {
        Self {
            working: false,
            reduced_motion: false,
            phase: 0.0,
        }
    }

    pub const fn working(phase: f32, reduced_motion: bool) -> Self {
        Self {
            working: true,
            reduced_motion,
            phase,
        }
    }
}

impl Default for BirdState {
    fn default() -> Self {
        Self::resting()
    }
}

/// Returns `true` when the bird shows its open eye (working), `false` for the closed resting eye.
pub const fn uses_open_eye(state: BirdState) -> bool {
    state.working
}

/// Vertical hop offset in logical pixels (in the `48x48` viewBox).
///
/// Always `0.0` when idle (`!working`), when `reduced_motion` is enabled, or when `phase` is not
/// finite. Otherwise smoothly oscillates within `-2.5..=0.0` matching the mockup's `@keyframes hop`.
pub fn hop_offset_px(state: BirdState) -> f32 {
    if !state.working || state.reduced_motion || !state.phase.is_finite() {
        return 0.0;
    }
    let wave = (1.0 - (state.phase * std::f32::consts::TAU).cos()) * 0.5;
    (-2.5 * wave).clamp(-2.5, 0.0)
}

fn pt(origin: Point<Pixels>, scale: f32, x: f32, y: f32) -> Point<Pixels> {
    point(origin.x + px(x * scale), origin.y + px(y * scale))
}

fn paint_bird(
    bounds: Bounds<Pixels>,
    area: AreaKind,
    state: BirdState,
    window: &mut Window,
    _cx: &mut App,
) {
    let side = bounds.size.width.as_f32().min(bounds.size.height.as_f32()).max(1.0);
    let scale = side / 48.0;
    let origin = bounds.origin;
    let (body_color, detail_color) = area.colors();
    let beak_color = Hsla::from(rgb(0xd8772c));
    let eye_white = Hsla::from(rgb(0xffffff));
    let ink = Hsla::from(rgb(0x17120c));

    // Branch perch stays stationary while the bird body hops.
    let mut perch = PathBuilder::stroke(px((3.0_f32 * scale).max(1.0)));
    perch.move_to(pt(origin, scale, 3.0, 41.0));
    perch.curve_to(pt(origin, scale, 45.0, 41.0), pt(origin, scale, 24.0, 36.0));
    if let Ok(path) = perch.build() {
        window.paint_path(path, detail_color);
    }

    let hop = hop_offset_px(state);
    let bp = |x: f32, y: f32| pt(origin, scale, x, y + hop);

    // Tail.
    let mut tail = PathBuilder::fill();
    tail.add_polygon(
        &[bp(12.0, 28.0), bp(2.0, 33.0), bp(5.0, 37.0), bp(17.0, 34.0)],
        true,
    );
    if let Ok(path) = tail.build() {
        window.paint_path(path, detail_color);
    }

    // Rounded body (exact Bézier curves from mockup SVG).
    let mut body = PathBuilder::fill();
    body.move_to(bp(10.0, 27.0));
    body.cubic_bezier_to(bp(28.0, 8.0), bp(10.0, 15.0), bp(19.0, 8.0));
    body.cubic_bezier_to(bp(40.0, 21.0), bp(36.0, 8.0), bp(40.0, 14.0));
    body.cubic_bezier_to(bp(23.0, 39.0), bp(40.0, 32.0), bp(32.0, 39.0));
    body.cubic_bezier_to(bp(10.0, 27.0), bp(15.0, 39.0), bp(10.0, 32.0));
    body.close();
    if let Ok(path) = body.build() {
        window.paint_path(path, body_color);
    }

    // Wing.
    let mut wing = PathBuilder::fill();
    wing.move_to(bp(12.0, 25.0));
    wing.cubic_bezier_to(bp(28.0, 29.0), bp(18.0, 22.0), bp(26.0, 24.0));
    wing.cubic_bezier_to(bp(12.0, 25.0), bp(25.0, 35.0), bp(15.0, 36.0));
    wing.close();
    if let Ok(path) = wing.build() {
        window.paint_path(path, detail_color);
    }

    // Beak.
    let mut beak = PathBuilder::fill();
    beak.add_polygon(&[bp(39.0, 17.0), bp(47.0, 21.0), bp(39.0, 24.0)], true);
    if let Ok(path) = beak.build() {
        window.paint_path(path, beak_color);
    }

    // Eye: open sclera + pupil while working, closed curved lid while resting.
    if uses_open_eye(state) {
        let sclera_r = 3.6 * scale;
        let sclera_origin = bp(32.0 - 3.6, 17.5 - 3.6);
        let sclera_bounds = Bounds::new(sclera_origin, size(px(sclera_r * 2.0), px(sclera_r * 2.0)));
        window.paint_quad(fill(sclera_bounds, eye_white).corner_radii(px(sclera_r)));

        let pupil_r = 2.0 * scale;
        let pupil_origin = bp(33.0 - 2.0, 17.5 - 2.0);
        let pupil_bounds = Bounds::new(pupil_origin, size(px(pupil_r * 2.0), px(pupil_r * 2.0)));
        window.paint_quad(fill(pupil_bounds, ink).corner_radii(px(pupil_r)));
    } else {
        let mut closed = PathBuilder::stroke(px((2.0_f32 * scale).max(1.0)));
        closed.move_to(bp(29.0, 18.0));
        closed.curve_to(bp(35.0, 18.0), bp(32.0, 21.0));
        if let Ok(path) = closed.build() {
            window.paint_path(path, ink);
        }
    }

    // Lead crown.
    if area.has_crown() {
        let mut crown = PathBuilder::fill();
        crown.add_polygon(
            &[
                bp(23.0, 9.0),
                bp(22.0, 2.0),
                bp(27.0, 6.0),
                bp(30.0, 1.0),
                bp(32.0, 7.0),
                bp(37.0, 5.0),
                bp(34.0, 11.0),
            ],
            true,
        );
        if let Ok(path) = crown.build() {
            window.paint_path(path, detail_color);
        }
    }
}

/// Renders an area's weaver bird as a pure vector GPUI element with no images or internal timers.
///
/// Like the mockup's `<svg aria-hidden="true">`, the bird itself is decorative so callers attach
/// accessible text to the enclosing row, card, or labelled container without ID collisions.
pub fn render_bird(area: AreaKind, state: BirdState, size_px: f32) -> impl IntoElement {
    let clamped = size_px.max(16.0);
    div().size(px(clamped)).flex_none().child(
        canvas(
            move |_, _, _| (),
            move |bounds, (), window, cx| paint_bird(bounds, area, state, window, cx),
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext};

    struct BirdGallery;

    impl Render for BirdGallery {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let mut row = div().flex().gap_2();
            for area in AreaKind::ALL {
                row = row
                    .child(render_bird(area, BirdState::resting(), 44.0))
                    .child(render_bird(area, BirdState::working(0.5, false), 44.0));
            }
            row
        }
    }

    #[test]
    fn all_six_hues_match_mockup_exactly() {
        assert_eq!(AreaKind::Lead.hues(), (0xe8b93c, 0x6b4a16));
        assert_eq!(AreaKind::Player.hues(), (0x5bb8e0, 0x1c4d66));
        assert_eq!(AreaKind::Library.hues(), (0xee8a5c, 0x7a3518));
        assert_eq!(AreaKind::Tv.hues(), (0xa78be0, 0x46307a));
        assert_eq!(AreaKind::Tests.hues(), (0x8fc46a, 0x37591f));
        assert_eq!(AreaKind::Words.hues(), (0xea86ad, 0x742a4a));
    }

    #[test]
    fn only_lead_wears_crown() {
        for area in AreaKind::ALL {
            assert_eq!(area.has_crown(), area == AreaKind::Lead, "{area:?}");
        }
    }

    #[test]
    fn eye_state_follows_working_flag() {
        assert!(!uses_open_eye(BirdState::resting()));
        assert!(uses_open_eye(BirdState::working(0.0, false)));
        assert!(uses_open_eye(BirdState::working(0.5, true)));
    }

    #[test]
    fn hop_offset_respects_idle_and_reduced_motion() {
        assert_eq!(hop_offset_px(BirdState::resting()), 0.0);
        assert_eq!(
            hop_offset_px(BirdState {
                working: false,
                reduced_motion: false,
                phase: 0.5,
            }),
            0.0
        );
        assert_eq!(hop_offset_px(BirdState::working(0.5, true)), 0.0);
        assert_eq!(hop_offset_px(BirdState::working(f32::NAN, false)), 0.0);

        for step in 0..=20 {
            let phase = step as f32 / 20.0;
            let offset = hop_offset_px(BirdState::working(phase, false));
            assert!(
                (-2.5..=0.0).contains(&offset),
                "phase {phase}: offset {offset}"
            );
        }
        assert!((hop_offset_px(BirdState::working(0.5, false)) - (-2.5)).abs() < 1e-4);
        assert!(hop_offset_px(BirdState::working(0.0, false)).abs() < 1e-4);
    }

    #[gpui::test]
    fn all_birds_render_cleanly(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| BirdGallery);
        cx.run_until_parked();
    }
}
