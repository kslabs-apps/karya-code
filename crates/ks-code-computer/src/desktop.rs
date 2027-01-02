//! What the extension needs of a system. An implementation finds and does; it never decides. It asks the person for
//! no permission of the system by itself, and it never reads the value of a secure field.

use crate::picture::{Picture, Rect};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The bundle id on macOS, the whole path of the program on Windows. Empty when the system does not say.
    pub id: String,
    pub name: String,
    /// The number of the running program.
    pub pid: u32,
    /// It runs with more rights than this program.
    pub elevated: bool,
    /// It opens web addresses, so it is a browser whatever its name.
    pub browser: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    pub app: App,
    /// On the screen, in the system's points.
    pub place: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Window,
    Group,
    Text,
    Button,
    CheckBox,
    Choice,
    /// One line to type in.
    Field,
    /// Several lines to type in.
    Area,
    Link,
    List,
    Row,
    Menu,
    MenuItem,
    Tab,
    Image,
    Other,
}

impl Role {
    /// It only shows or holds something: what is in it does what it says itself.
    pub fn passive(self) -> bool {
        matches!(self, Role::Window | Role::Group | Role::Text | Role::Image | Role::Other)
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Window => "window",
            Role::Group => "group",
            Role::Text => "text",
            Role::Button => "button",
            Role::CheckBox => "check box",
            Role::Choice => "choice",
            Role::Field => "field",
            Role::Area => "text area",
            Role::Link => "link",
            Role::List => "list",
            Role::Row => "row",
            Role::Menu => "menu",
            Role::MenuItem => "menu item",
            Role::Tab => "tab",
            Role::Image => "image",
            Role::Other => "element",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    None,
    Text(String),
    /// A secure field. There is no place for what is in it, so nothing can pass it on.
    Secret,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// The system's own, good until the next [`Desktop::tree`]. The same element has the same one.
    pub handle: u64,
    /// How deep it is in the window, from 0.
    pub depth: usize,
    pub role: Role,
    pub label: String,
    pub value: Value,
    pub enabled: bool,
    /// The system can press it without the mouse.
    pub pressable: bool,
    pub place: Rect,
}

/// The elements of a window from the top, parents before what is in them.
#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    pub elements: Vec<Element>,
    /// False when there are more than were asked for.
    pub whole: bool,
}

/// The handle of an element that was not among those read.
pub const UNREAD: u64 = u64::MAX;

/// What is at a point, or has the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub window: u64,
    pub app: App,
    /// The nearest one that was read, from what is really there outwards; or one before it that does something itself.
    /// None in a window that was not read: nothing is asked of it.
    pub element: Option<Element>,
    /// What is really there is that element itself, and it was read.
    pub exact: bool,
    /// What is really there, or something between it and `element`, is a secure field.
    pub secret: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Windows and their elements.
    Look,
    Picture,
    Act,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Enter,
    Tab,
    Escape,
    Space,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Letter(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// Command on macOS, Ctrl on Windows.
    pub primary: bool,
    pub shift: bool,
    pub button: Button,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// This program cannot do it on this system.
    Absent,
    /// The system's permission for it is missing.
    NotPermitted(Need),
    /// The person said no to this program as a whole, or nothing.
    NotAgreed,
    /// The window or element is no longer there.
    Gone,
    /// The system lets this program operate single apps, but this would need control of the whole computer, which it
    /// never asks for. What it is.
    WholeComputer(&'static str),
    /// The system's words.
    System(String),
}

/// Every step is [`Fault::Absent`] until a system has it, so one that is missing does nothing.
#[allow(unused_variables)]
pub trait Desktop {
    /// Whether the system permits it. Looks only: never makes the system ask the person.
    fn ready(&mut self, need: Need) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    /// Asks the person, in a window of this program's own, whether these apps may be seen and operated until the
    /// program ends. Needed where the system gave this program more than others have: whoever started it could be
    /// any program.
    fn agree(&mut self, apps: &[String], actions: bool) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    /// Who signed a running app, in a form that can be compared. None when nobody did, or on a system where an app is
    /// known by its place. The same id with another signature is another app.
    fn signer(&mut self, app: &App) -> Result<Option<String>, Fault> {
        Err(Fault::Absent)
    }

    /// The running apps. No app is asked anything for this.
    fn apps(&mut self) -> Result<Vec<App>, Fault> {
        Err(Fault::Absent)
    }

    /// The windows of one app, which the person granted. A window keeps its number.
    fn windows(&mut self, app: &App) -> Result<Vec<Window>, Fault> {
        Err(Fault::Absent)
    }

    /// At most so many elements.
    fn tree(&mut self, window: u64, most: usize) -> Result<Tree, Fault> {
        Err(Fault::Absent)
    }

    /// Lightweight snapshot for adaptive post-action UI-settle polling (`<= 400 ms`).
    /// Implementations must not invalidate element handles returned by [`Desktop::tree`].
    fn settle_snapshot(&mut self, window: u64) -> Option<crate::ui_settle::UiSnapshot> {
        None
    }

    /// One element as it is now.
    fn again(&mut self, handle: u64) -> Result<Element, Fault> {
        Err(Fault::Absent)
    }

    /// What a click there would meet, whatever window that is of.
    fn at(&mut self, x: f64, y: f64) -> Result<Hit, Fault> {
        Err(Fault::Absent)
    }

    /// Where a key would go.
    fn focused(&mut self) -> Result<Hit, Fault> {
        Err(Fault::Absent)
    }

    /// That window alone, without what lies over it.
    fn picture(&mut self, window: u64) -> Result<Picture, Fault> {
        Err(Fault::Absent)
    }

    fn png(&mut self, picture: &Picture) -> Result<Vec<u8>, Fault> {
        Err(Fault::Absent)
    }

    /// Shows the person which app is operated, with Stop, on the screen where that window is. Without it nothing is done.
    fn show_stop(&mut self, window: &Window) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    /// Whether the person can see it and press Stop at this moment.
    fn stop_shown(&mut self) -> bool {
        false
    }

    fn press(&mut self, handle: u64) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    fn click(&mut self, x: f64, y: f64) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    fn focus(&mut self, handle: u64) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    /// Types where the keyboard is.
    fn type_text(&mut self, text: &str) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    fn key(&mut self, key: Key) -> Result<(), Fault> {
        Err(Fault::Absent)
    }

    /// Down when positive.
    fn scroll(&mut self, x: f64, y: f64, lines: i32) -> Result<(), Fault> {
        Err(Fault::Absent)
    }
}

/// A system that the extension does not know yet.
pub struct Nowhere;

impl Desktop for Nowhere {}
