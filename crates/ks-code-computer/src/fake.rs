//! A made-up desktop. It does what it is told and writes down what that was.

use std::cell::RefCell;
use std::rc::Rc;

use crate::desktop::{App, Desktop, Element, Fault, Hit, Key, Need, Role, Tree, Value, Window};
use crate::picture::{Picture, Rect};
use crate::walk::around;
use crate::server::Stop;

#[derive(Default)]
pub struct Screen {
    pub windows: Vec<Window>,
    /// The elements of each window.
    pub elements: Vec<(u64, Vec<Element>)>,
    /// What lies over everything, if anything does.
    pub over: Option<Hit>,
    pub focus: Option<Hit>,
    /// Came after the reading, each in the element of this number.
    pub inside: Vec<(u64, Element)>,
    /// The window that was read last. Of another one only whose it is can be said.
    pub read: u64,
    /// Who signed an app, by its name.
    pub signer: Option<(&'static str, &'static str)>,
    /// The keyboard goes there after so many pieces of typing.
    pub focus_taken: Option<(usize, Hit)>,
    pub stop_after: Option<(usize, Stop)>,
    pub missing: Option<Need>,
    pub no_panel: bool,
    /// Happens while the window with Stop comes: an element gets another label, some change places.
    pub relabel: Option<(u64, &'static str)>,
    pub swap: Vec<(u64, u64)>,
    /// The panel is covered after so many pieces of typing.
    pub panel_gone: Option<usize>,
    pub not_agreed: bool,
    /// How often the person was asked, and what was asked of the screen before the first time.
    pub agree_asked: usize,
    pub before_asking: usize,
    /// The system does not permit the app of this name, but others.
    pub not_permitted: Option<&'static str>,
    /// No app answers.
    pub silent: bool,
    /// The system permits single apps, and only what accessibility does: no scrolling.
    pub one_app: bool,
    /// The apps that were asked for their windows.
    pub asked: Vec<String>,
    pub done: Vec<String>,
    pub typed: usize,
    pub png: Option<Picture>,
    pub settle_hashes: std::collections::VecDeque<u64>,
    pub settle_polls: usize,
}

#[derive(Clone, Default)]
pub struct Fake(pub Rc<RefCell<Screen>>);

pub fn app(id: &str, name: &str) -> App {
    App { id: id.into(), name: name.into(), pid: id.len() as u32, elevated: false, browser: false }
}

pub fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect { x, y, width, height }
}

pub fn element(handle: u64, role: Role, label: &str, place: Rect) -> Element {
    Element { handle, depth: 1, role, label: label.into(), value: Value::None, enabled: true, pressable: false, place }
}

impl Fake {
    /// A notes app with a title, a text, a password, two buttons; a terminal; an app that nobody granted.
    pub fn desk() -> Fake {
        let notes = Window { id: 3, title: "Shopping".into(), app: app("com.example.notes", "Notes"), place: rect(100.0, 50.0, 400.0, 300.0) };
        let other = |id, name: &str, bundle: &str| Window { id, title: "private title".into(), app: app(bundle, name), place: rect(0.0, 0.0, 50.0, 50.0) };
        let elements = vec![
            Element { value: Value::Text("Milk".into()), ..element(11, Role::Field, "Title", rect(110.0, 60.0, 100.0, 20.0)) },
            element(12, Role::Area, "Text", rect(110.0, 90.0, 300.0, 100.0)),
            Element { value: Value::Secret, ..element(13, Role::Field, "Lock", rect(110.0, 200.0, 100.0, 20.0)) },
            Element { pressable: true, ..element(14, Role::Button, "Save", rect(110.0, 230.0, 60.0, 20.0)) },
            element(15, Role::Button, "Share", rect(200.0, 230.0, 60.0, 20.0)),
        ];
        let windows = vec![notes, other(4, "Terminal", "com.apple.Terminal"), other(5, "Mail", "com.example.mail")];
        Fake(Rc::new(RefCell::new(Screen { windows, elements: vec![(3, elements)], ..Screen::default() })))
    }

    pub fn change(&self, handle: u64, how: impl FnOnce(&mut Element)) {
        let mut screen = self.0.borrow_mut();
        how(screen.elements.iter_mut().flat_map(|(_, all)| all).find(|e| e.handle == handle).unwrap());
    }

    pub fn done(&self) -> Vec<String> {
        self.0.borrow().done.clone()
    }

    /// What is there, as a system says it.
    fn hit(&self, window: &Window, raw: u64) -> Result<Hit, Fault> {
        let screen = self.0.borrow();
        let new = |n: &u64| screen.inside.iter().find(|(_, e)| e.handle == *n);
        let now = |n: &u64, handle| Ok(Element { handle, ..new(n).map(|(_, e)| e.clone()).map_or_else(|| self.element_of(&screen, *n), Ok)? });
        let found = around(raw, |n| new(n).is_none().then_some(*n), now, |n| Ok(new(n).map(|(parent, _)| *parent)))?;
        Ok(Hit { window: window.id, app: window.app.clone(), element: Some(found.element), exact: found.exact, secret: found.secret })
    }

    fn element_of(&self, screen: &Screen, handle: u64) -> Result<Element, Fault> {
        screen.elements.iter().flat_map(|(_, all)| all).find(|e| e.handle == handle).cloned().ok_or(Fault::Gone)
    }

    fn did(&self, what: String) -> Result<(), Fault> {
        self.0.borrow_mut().done.push(what);
        Ok(())
    }
}

impl Desktop for Fake {
    fn ready(&mut self, need: Need) -> Result<(), Fault> {
        if self.0.borrow().missing == Some(need) { Err(Fault::NotPermitted(need)) } else { Ok(()) }
    }

    fn apps(&mut self) -> Result<Vec<App>, Fault> {
        let mut apps: Vec<App> = self.0.borrow().windows.iter().map(|w| w.app.clone()).collect();
        apps.dedup();
        Ok(apps)
    }

    fn windows(&mut self, app: &App) -> Result<Vec<Window>, Fault> {
        let mut screen = self.0.borrow_mut();
        screen.asked.push(app.name.clone());
        if screen.not_permitted.is_some_and(|name| name == app.name) {
            return Err(Fault::NotPermitted(Need::Look));
        }
        if screen.silent { Err(Fault::System("the app does not answer".into())) } else { Ok(screen.windows.iter().filter(|w| w.app == *app).cloned().collect()) }
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree, Fault> {
        self.0.borrow_mut().read = window;
        let screen = self.0.borrow();
        let (_, all) = screen.elements.iter().find(|(id, _)| *id == window).ok_or(Fault::Gone)?;
        Ok(Tree { elements: all.iter().take(most).cloned().collect(), whole: all.len() <= most })
    }

    fn settle_snapshot(&mut self, window: u64) -> Option<crate::ui_settle::UiSnapshot> {
        let mut screen = self.0.borrow_mut();
        screen.settle_polls += 1;
        if let Some(hash) = screen.settle_hashes.pop_front() {
            return Some(crate::ui_settle::UiSnapshot::from_tree_hash(hash));
        }
        let (_, all) = screen.elements.iter().find(|(id, _)| *id == window)?;
        let tree = Tree { elements: all.clone(), whole: true };
        Some(crate::ui_settle::UiSnapshot::from_tree_hash(crate::server::tree_fingerprint(&tree)))
    }

    fn again(&mut self, handle: u64) -> Result<Element, Fault> {
        self.element_of(&self.0.borrow(), handle)
    }

    fn at(&mut self, x: f64, y: f64) -> Result<Hit, Fault> {
        let screen = self.0.borrow();
        if let Some(over) = &screen.over {
            return Ok(over.clone());
        }
        let window = screen.windows.iter().find(|w| w.place.holds(x, y)).ok_or(Fault::Gone)?;
        if screen.read != window.id {
            return Ok(Hit { window: window.id, app: window.app.clone(), element: None, exact: false, secret: false });
        }
        let old = screen.elements.iter().filter(|(id, _)| *id == window.id).flat_map(|(_, all)| all);
        let new = screen.inside.iter().map(|(_, e)| (usize::MAX, e));
        match old.map(|e| (e.depth, e)).chain(new).filter(|(_, e)| e.place.holds(x, y)).max_by_key(|(depth, _)| *depth).map(|(_, e)| e) {
            Some(e) => self.hit(window, e.handle),
            None => Ok(Hit { window: window.id, app: window.app.clone(), element: None, exact: false, secret: false }),
        }
    }

    fn focused(&mut self) -> Result<Hit, Fault> {
        let hit = self.0.borrow().focus.clone().ok_or(Fault::Gone)?;
        // The last of those that came into it took the keyboard.
        let new = self.0.borrow().inside.iter().rfind(|(parent, _)| hit.element.as_ref().is_some_and(|e| e.handle == *parent)).map(|(_, e)| e.handle);
        let window = self.0.borrow().windows.iter().find(|w| w.id == hit.window).cloned().ok_or(Fault::Gone)?;
        match new.or(hit.element.as_ref().filter(|_| hit.exact).map(|e| e.handle)) {
            Some(raw) => self.hit(&window, raw),
            None => Ok(hit),
        }
    }

    fn picture(&mut self, window: u64) -> Result<Picture, Fault> {
        let place = self.0.borrow().windows.iter().find(|w| w.id == window).ok_or(Fault::Gone)?.place;
        let (width, height) = (place.width as usize * 2, place.height as usize * 2);
        Ok(Picture { place, width, height, rgba: vec![255; width * height * 4] })
    }

    fn png(&mut self, picture: &Picture) -> Result<Vec<u8>, Fault> {
        self.0.borrow_mut().png = Some(picture.clone());
        Ok(b"png".into())
    }

    fn signer(&mut self, app: &App) -> Result<Option<String>, Fault> {
        Ok(self.0.borrow().signer.filter(|(name, _)| *name == app.name).map(|(_, signer)| signer.into()))
    }

    fn show_stop(&mut self, _: &Window) -> Result<(), Fault> {
        let (relabel, swap) = {
            let mut screen = self.0.borrow_mut();
            (screen.relabel.take(), std::mem::take(&mut screen.swap))
        };
        if let Some((handle, label)) = relabel {
            self.change(handle, |e| e.label = label.into());
        }
        for (a, b) in swap {
            let (first, second) = (self.again(a)?.place, self.again(b)?.place);
            self.change(a, |e| e.place = second);
            self.change(b, |e| e.place = first);
        }
        if self.0.borrow().no_panel { Err(Fault::Absent) } else { Ok(()) }
    }

    fn agree(&mut self, _: &[String], _: bool) -> Result<(), Fault> {
        let mut screen = self.0.borrow_mut();
        if screen.agree_asked == 0 {
            screen.before_asking = screen.asked.len() + screen.done.len() + screen.typed;
        }
        screen.agree_asked += 1;
        if screen.not_agreed { Err(Fault::NotAgreed) } else { Ok(()) }
    }

    fn stop_shown(&mut self) -> bool {
        let screen = self.0.borrow();
        screen.panel_gone.is_none_or(|n| screen.typed < n)
    }

    fn press(&mut self, handle: u64) -> Result<(), Fault> {
        self.did(format!("press {handle}"))
    }

    fn click(&mut self, x: f64, y: f64) -> Result<(), Fault> {
        self.did(format!("click {x} {y}"))
    }

    fn focus(&mut self, handle: u64) -> Result<(), Fault> {
        let element = self.again(handle)?;
        let mut screen = self.0.borrow_mut();
        let id = screen.elements.iter().find(|(_, all)| all.iter().any(|e| e.handle == handle)).ok_or(Fault::Gone)?.0;
        let app = screen.windows.iter().find(|w| w.id == id).ok_or(Fault::Gone)?.app.clone();
        screen.focus = Some(Hit { window: id, app, element: Some(element), exact: true, secret: false });
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), Fault> {
        let mut screen = self.0.borrow_mut();
        screen.done.push(format!("type {text}"));
        screen.typed += 1;
        let typed = screen.typed;
        if let Some((_, stop)) = screen.stop_after.as_ref().filter(|(n, _)| *n == typed) {
            stop.now();
        }
        if let Some((_, hit)) = screen.focus_taken.clone().filter(|(n, _)| *n == typed) {
            screen.focus = Some(hit);
        }
        Ok(())
    }

    fn key(&mut self, key: Key) -> Result<(), Fault> {
        self.did(format!("key {key:?}"))
    }

    fn scroll(&mut self, x: f64, y: f64, lines: i32) -> Result<(), Fault> {
        if self.0.borrow().one_app {
            return Err(Fault::WholeComputer("scroll"));
        }
        self.did(format!("scroll {x} {y} {lines}"))
    }
}
