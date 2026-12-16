//! Where the window was, and where it opens: in the same place, but always where it can be seen and
//! moved, also after a display was taken away or got smaller.

use gpui::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

pub const SMALLEST: (f32, f32) = (560.0, 420.0);
const FIRST: (f32, f32) = (1080.0, 720.0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    #[default]
    Window,
    Maximized,
    Fullscreen,
}

/// The size is that of the window without full screen, which it goes back to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub shape: Shape,
}

/// The part of `place` that fits into the usable area of a display. Not a number, or a size of
/// nothing, gives a window in the middle.
fn fit(place: Option<&Place>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let (aw, ah) = (f32::from(area.size.width), f32::from(area.size.height));
    let (ax, ay) = (f32::from(area.origin.x), f32::from(area.origin.y));
    let good = place.filter(|p| [p.x, p.y, p.width, p.height].iter().all(|v| v.is_finite()) && p.width > 0.0 && p.height > 0.0);
    let (w, h) = good.map_or(FIRST, |p| (p.width, p.height));
    // A display smaller than the smallest window: the window is as large as the display.
    let (w, h) = (w.max(SMALLEST.0).min(aw), h.max(SMALLEST.1).min(ah));
    let (x, y) = match good {
        Some(p) => (p.x.clamp(ax, ax + aw - w), p.y.clamp(ay, ay + ah - h)),
        None => (ax + (aw - w) / 2.0, ay + (ah - h) / 2.0),
    };
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

/// Where to open the window, and on which display.
pub fn opening(place: Option<&Place>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let key = |d: &std::rc::Rc<dyn gpui::PlatformDisplay>| d.uuid().ok().map(|u| u.to_string());
    let same = place.and_then(|p| p.display.as_ref()).and_then(|wanted| cx.displays().into_iter().find(|d| key(d).as_ref() == Some(wanted)));
    // On another display the old position means nothing: the same size, in the middle.
    let moved = place.is_some_and(|p| p.display.is_some()) && same.is_none();
    let Some(display) = same.or_else(|| cx.primary_display()) else {
        return (WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(FIRST.0), px(FIRST.1)))), None);
    };
    let area = display.visible_bounds();
    let mut bounds = fit(place, area);
    if moved {
        bounds.origin = area.center() - point(bounds.size.width / 2.0, bounds.size.height / 2.0);
    }
    let bounds = match place.map(|p| p.shape).unwrap_or_default() {
        Shape::Window => WindowBounds::Windowed(bounds),
        Shape::Maximized => WindowBounds::Maximized(bounds),
        Shape::Fullscreen => WindowBounds::Fullscreen(bounds),
    };
    (bounds, Some(display.id()))
}

/// The place of the window now.
pub fn current(window: &Window, cx: &App) -> Place {
    let (shape, mut bounds) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (Shape::Window, b),
        WindowBounds::Maximized(b) => (Shape::Maximized, b),
        WindowBounds::Fullscreen(b) => (Shape::Fullscreen, b),
    };
    if cfg!(target_os = "macos") && shape == Shape::Window {
        // gpui opens a window by the size of its content but reports it with the title bar: without
        // this it would grow by the title bar with every start.
        bounds.size = window.viewport_size();
    }
    Place {
        display: window.display(cx).and_then(|d| d.uuid().ok()).map(|u| u.to_string()),
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
        shape,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_always_opens_where_it_can_be_seen() {
        let area = Bounds::new(point(px(0.), px(25.)), size(px(1440.), px(800.)));
        let place = |x, y, width, height| Place { display: None, x, y, width, height, shape: Shape::Window };
        let table = [
            (Some(place(100., 50., 900., 600.)), (100., 50., 900., 600.)),
            (None, (180., 65., 1080., 720.)),
            (Some(place(-500., -500., 900., 600.)), (0., 25., 900., 600.)),
            (Some(place(5000., 5000., 900., 600.)), (540., 225., 900., 600.)),
            (Some(place(0., 25., 9000., 9000.)), (0., 25., 1440., 800.)),
            (Some(place(0., 25., 10., 10.)), (0., 25., 560., 420.)),
            (Some(place(f32::NAN, 25., 900., 600.)), (180., 65., 1080., 720.)),
            (Some(place(0., 25., 0., 600.)), (180., 65., 1080., 720.)),
        ];
        for (p, (x, y, w, h)) in table {
            assert_eq!(fit(p.as_ref(), area), Bounds::new(point(px(x), px(y)), size(px(w), px(h))), "{p:?}");
        }
        let tiny = Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.)));
        assert_eq!(fit(Some(&place(50., 50., 900., 600.)), tiny), tiny);
    }

    /// The place that is remembered opens the window there again; a display that is gone does not.
    #[gpui::test]
    fn the_place_comes_back(cx: &mut gpui::TestAppContext) {
        let (place, display) = {
            let cx = cx.add_empty_window();
            cx.simulate_resize(size(px(900.), px(640.)));
            cx.update(|window, cx| (current(window, cx), window.display(cx).unwrap().id()))
        };
        assert_eq!((place.width, place.height, place.shape), (900., 640., Shape::Window));
        cx.update(|cx| {
            let at = Bounds::new(point(px(place.x), px(place.y)), size(px(900.), px(640.)));
            assert_eq!(opening(Some(&place), cx), (WindowBounds::Windowed(at), Some(display)));
            let full = Place { shape: Shape::Maximized, ..place.clone() };
            assert_eq!(opening(Some(&full), cx).0, WindowBounds::Maximized(at));
            let gone = Place { display: Some("not here".into()), ..place.clone() };
            let (WindowBounds::Windowed(moved), _) = opening(Some(&gone), cx) else { panic!("a plain window") };
            assert_eq!((moved.size, moved.center()), (at.size, cx.primary_display().unwrap().visible_bounds().center()));
        });
    }
}
