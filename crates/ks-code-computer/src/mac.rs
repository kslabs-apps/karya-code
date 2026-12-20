//! Windows and their elements on macOS, through the system's C interface for accessibility, declared here by hand.
//!
//! It never makes the system ask the person: `AXIsProcessTrusted` only looks, and nothing else of the system is
//! called before it said yes. Nothing is asked of an app that was not named by the caller, and no call of the kind
//! that needs the permission to record the screen is here.

use std::ffi::{CStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};
use std::time::{Duration, Instant};

use crate::desktop::{App, Desktop, Element, Fault, Need, Role, Tree, Value, Window};
use crate::picture::Rect;
use crate::policy;

/// How long an app may take for one answer, in seconds, and for all of a window.
const ONE_ANSWER: f32 = 1.0;
const ONE_WINDOW: Duration = Duration::from_secs(10);
const DEEPEST: usize = 60;
const MOST_WINDOWS: usize = 100;
/// The longest text that is taken over from an app, in UTF-16 units.
const LONGEST: isize = 4_000;

type Ref = *const c_void;

#[repr(C)]
struct Range {
    start: isize,
    length: isize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFRetain(it: Ref) -> Ref;
    fn CFRelease(it: Ref);
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFGetTypeID(it: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithBytes(allocator: Ref, bytes: *const u8, length: isize, encoding: u32, external: u8) -> Ref;
    fn CFStringGetLength(it: Ref) -> isize;
    fn CFStringGetCharacters(it: Ref, range: Range, to: *mut u16);
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, calls: *const c_void) -> Ref;
    fn CFArrayGetCount(it: Ref) -> isize;
    fn CFArrayGetValueAtIndex(it: Ref, at: isize) -> Ref;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(it: Ref, key: Ref) -> Ref;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(it: Ref) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(it: Ref, kind: isize, to: *mut c_void) -> u8;
    fn CFURLCreateFromFileSystemRepresentation(allocator: Ref, path: *const u8, length: isize, folder: u8) -> Ref;
    fn CFBundleCreate(allocator: Ref, url: Ref) -> Ref;
    fn CFBundleGetIdentifier(bundle: Ref) -> Ref;
    fn CFBundleGetValueForInfoDictionaryKey(bundle: Ref, key: Ref) -> Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, name: Ref, value: *mut Ref) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(element: Ref, names: Ref, options: u32, values: *mut Ref) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(value: Ref) -> u32;
    fn AXValueGetValue(value: Ref, kind: u32, to: *mut c_void) -> u8;
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn proc_listallpids(to: *mut c_void, size: i32) -> i32;
    fn proc_pidpath(pid: i32, to: *mut c_void, size: u32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, to: *mut c_void, size: i32) -> i32;
}

const UTF8: u32 = 0x0800_0100;
const NUMBER_F64: isize = 13;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const AX_ERROR: u32 = 5;
const NOT_THERE: i32 = -25202;
const NO_ANSWER: i32 = -25204;
const UNSUPPORTED: i32 = -25205;
const NOT_PERMITTED: i32 = -25211;
const NO_VALUE: i32 = -25212;

/// Whether the system lets this program read and operate other apps. Looks only: the system asks nobody.
pub fn trusted() -> bool {
    // SAFETY: takes nothing and only looks.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Whether this program runs as administrator, which it never should.
pub fn elevated() -> bool {
    // SAFETY: takes nothing and cannot fail.
    unsafe { geteuid() == 0 }
}

/// An object of the system that this program holds, and lets go when dropped.
struct Held(NonNull<c_void>);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: one hold was taken when this was made.
        unsafe { CFRelease(self.0.as_ptr()) }
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Held) -> bool {
        // SAFETY: both are alive as long as they are held.
        unsafe { CFEqual(self.at(), other.at()) != 0 }
    }
}

impl Held {
    /// What a function with "Create" or "Copy" in its name gave: the hold is already ours.
    fn made(it: Ref) -> Option<Held> {
        NonNull::new(it.cast_mut()).map(Held)
    }

    /// What somebody else holds. It has to be alive at this moment.
    unsafe fn also(it: Ref) -> Option<Held> {
        // SAFETY: alive, as the caller promises, and not null.
        Held::made(if it.is_null() { it } else { unsafe { CFRetain(it) } })
    }

    fn at(&self) -> Ref {
        self.0.as_ptr()
    }

    fn is(&self, kind: unsafe extern "C" fn() -> usize) -> bool {
        // SAFETY: alive; the other function takes nothing.
        unsafe { CFGetTypeID(self.at()) == kind() }
    }

    fn word(text: &str) -> Option<Held> {
        // SAFETY: the bytes are copied, and are as many as said.
        Held::made(unsafe { CFStringCreateWithBytes(null(), text.as_ptr(), text.len() as isize, UTF8, 0) })
    }

    fn list(of: &[Held]) -> Option<Held> {
        let all: Vec<Ref> = of.iter().map(Held::at).collect();
        // SAFETY: as many as said, all alive; the list takes a hold of each.
        Held::made(unsafe { CFArrayCreate(null(), all.as_ptr(), all.len() as isize, &raw const kCFTypeArrayCallBacks) })
    }

    fn text(&self) -> Option<String> {
        if !self.is(CFStringGetTypeID) {
            return None;
        }
        // SAFETY: it is a text, and the range is inside it and not longer than the space.
        let signs = unsafe {
            let length = CFStringGetLength(self.at()).clamp(0, LONGEST);
            let mut signs = vec![0u16; length as usize];
            CFStringGetCharacters(self.at(), Range { start: 0, length }, signs.as_mut_ptr());
            signs
        };
        Some(String::from_utf16_lossy(&signs))
    }

    /// At most so many. Not a list: none.
    fn items(&self, most: usize) -> Vec<Held> {
        if !self.is(CFArrayGetTypeID) {
            return Vec::new();
        }
        // SAFETY: it is a list, every place is inside it, and what is there lives as long as the list.
        unsafe { (0..CFArrayGetCount(self.at()).min(most as isize)).filter_map(|n| Held::also(CFArrayGetValueAtIndex(self.at(), n))).collect() }
    }

    fn field(&self, name: &str) -> Option<Held> {
        let name = Held::word(name)?;
        // SAFETY: it is a dictionary, and what is in it lives as long as it does.
        if self.is(CFDictionaryGetTypeID) { unsafe { Held::also(CFDictionaryGetValue(self.at(), name.at())) } } else { None }
    }

    fn yes(&self) -> Option<bool> {
        // SAFETY: it is a boolean.
        self.is(CFBooleanGetTypeID).then(|| unsafe { CFBooleanGetValue(self.at()) != 0 })
    }

    fn number(&self) -> Option<f64> {
        let mut to = 0f64;
        // SAFETY: it is a number, and an f64 is asked for and has its place.
        (self.is(CFNumberGetTypeID) && unsafe { CFNumberGetValue(self.at(), NUMBER_F64, (&raw mut to).cast()) } != 0).then_some(to)
    }

    /// A point or a size.
    fn pair(&self, kind: u32) -> Option<[f64; 2]> {
        let mut to = [0f64; 2];
        // SAFETY: it is a value of this kind, which is two f64.
        (self.boxed() == Some(kind) && unsafe { AXValueGetValue(self.at(), kind, (&raw mut to).cast()) } != 0).then_some(to)
    }

    /// The system puts an error in the place of a value that it could not get.
    fn error(&self) -> Option<i32> {
        let mut to = 0i32;
        // SAFETY: it is an error, which is one i32.
        (self.boxed() == Some(AX_ERROR) && unsafe { AXValueGetValue(self.at(), AX_ERROR, (&raw mut to).cast()) } != 0).then_some(to)
    }

    fn boxed(&self) -> Option<u32> {
        // SAFETY: it is such a value.
        self.is(AXValueGetTypeID).then(|| unsafe { AXValueGetType(self.at()) })
    }
}

fn fault(error: i32) -> Fault {
    match error {
        NOT_PERMITTED => Fault::NotPermitted(Need::Look),
        NOT_THERE => Fault::Gone,
        NO_ANSWER => Fault::System("the app does not answer".into()),
        other => Fault::System(format!("accessibility error {other}")),
    }
}

// ---- Apps ----

/// The running programs of app bundles. Only their files are looked at; no app is asked anything.
fn running() -> Vec<App> {
    // SAFETY: without a place it only says how many there are.
    let many = unsafe { proc_listallpids(null_mut(), 0) }.max(0) as usize + 64;
    let mut pids = vec![0i32; many];
    // SAFETY: the size is that of the place.
    let many = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * size_of::<i32>()) as i32) };
    pids.truncate(many.max(0) as usize);
    pids.into_iter().filter(|p| *p > 0).filter_map(|pid| app_of(pid, &path_of(pid)?)).collect()
}

fn path_of(pid: i32) -> Option<PathBuf> {
    let mut to = [0u8; 4096];
    // SAFETY: the size is that of the place.
    let long = unsafe { proc_pidpath(pid, to.as_mut_ptr().cast(), to.len() as u32) };
    (long > 0).then(|| std::ffi::OsStr::from_bytes(&to[..long as usize]).into())
}

/// None when it is no program of a bundle.
fn app_of(pid: i32, program: &Path) -> Option<App> {
    let folder = program.parent().filter(|p| p.ends_with("Contents/MacOS"))?.parent()?.parent()?;
    if folder.extension().is_none_or(|e| e != "app") {
        return None;
    }
    let (id, browser) = about(folder)?;
    Some(App { id, name: folder.file_stem()?.to_string_lossy().into_owned(), pid: pid as u32, elevated: user_of(pid) != Some(unsafe { geteuid() }), browser })
}

/// The bundle id, and whether the app says that it opens web addresses, as every browser does.
pub fn about(folder: &Path) -> Option<(String, bool)> {
    let path = folder.as_os_str().as_bytes();
    // SAFETY: the bytes are copied, and are as many as said.
    let url = Held::made(unsafe { CFURLCreateFromFileSystemRepresentation(null(), path.as_ptr(), path.len() as isize, 1) })?;
    // SAFETY: an address that is alive; then a bundle that is, and what it gives lives as long.
    let bundle = Held::made(unsafe { CFBundleCreate(null(), url.at()) })?;
    let id = unsafe { Held::also(CFBundleGetIdentifier(bundle.at())) }?.text()?;
    let key = Held::word("CFBundleURLTypes")?;
    let types = unsafe { Held::also(CFBundleGetValueForInfoDictionaryKey(bundle.at(), key.at())) };
    let schemes = types.iter().flat_map(|t| t.items(100)).filter_map(|t| t.field("CFBundleURLSchemes")).flat_map(|s| s.items(100)).filter_map(|s| s.text());
    let browser = schemes.map(|s| s.to_lowercase()).any(|s| s == "http" || s == "https");
    Some((id, browser))
}

/// The user that a program runs as. None when the system does not say.
fn user_of(pid: i32) -> Option<u32> {
    const ABOUT: i32 = 3;
    // `struct proc_bsdinfo`: 136 bytes, of which the sixth number is the user.
    let mut to = [0u32; 34];
    let size = size_of_val(&to) as i32;
    // SAFETY: the size is that of the place.
    (unsafe { proc_pidinfo(pid, ABOUT, 0, to.as_mut_ptr().cast(), size) } == size).then_some(to[5])
}

// ---- Elements ----

/// What is asked of every element at once. Its value is not among it: first it has to be known what it is.
const ASKED: [&CStr; 10] = [c"AXRole", c"AXSubrole", c"AXTitle", c"AXDescription", c"AXEnabled", c"AXPosition", c"AXSize", c"AXChildren", c"AXTitleUIElement", c"AXPlaceholderValue"];

fn ask(element: &Held, name: &str) -> Result<Option<Held>, Fault> {
    let name = Held::word(name).ok_or(Fault::Gone)?;
    let mut value: Ref = null();
    // SAFETY: both are alive; what comes back is ours to let go.
    match unsafe { AXUIElementCopyAttributeValue(element.at(), name.at(), &mut value) } {
        0 => Ok(Held::made(value)),
        NO_VALUE | UNSUPPORTED => Ok(None),
        error => Err(fault(error)),
    }
}

/// A value, or the error that the system has instead of it.
type Got = Result<Held, i32>;

fn role_of(role: &str, subrole: &str) -> Role {
    match role {
        "AXWindow" | "AXSheet" | "AXDrawer" => Role::Window,
        "AXGroup" | "AXSplitGroup" | "AXScrollArea" | "AXToolbar" | "AXTabGroup" | "AXRadioGroup" | "AXWebArea" | "AXLayoutArea" => Role::Group,
        "AXStaticText" | "AXHeading" => Role::Text,
        "AXRadioButton" if subrole == "AXTabButton" => Role::Tab,
        "AXButton" | "AXMenuButton" | "AXDisclosureTriangle" => Role::Button,
        "AXCheckBox" | "AXRadioButton" | "AXSwitch" => Role::CheckBox,
        "AXPopUpButton" | "AXSlider" | "AXIncrementor" => Role::Choice,
        "AXTextField" | "AXComboBox" | "AXSearchField" | "AXDateField" | "AXTimeField" => Role::Field,
        "AXTextArea" => Role::Area,
        "AXLink" => Role::Link,
        "AXTable" | "AXOutline" | "AXList" | "AXGrid" | "AXBrowser" => Role::List,
        "AXRow" | "AXCell" => Role::Row,
        "AXMenu" | "AXMenuBar" => Role::Menu,
        "AXMenuItem" | "AXMenuBarItem" => Role::MenuItem,
        "AXImage" => Role::Image,
        _ => Role::Other,
    }
}

/// Whether its value may be asked for. When the system does not say what kind of field it is, it may not.
fn secure(role: Role, subrole: &Result<String, i32>) -> bool {
    match subrole {
        Ok(name) => name == "AXSecureTextField",
        Err(NO_VALUE | UNSUPPORTED) => false,
        Err(_) => matches!(role, Role::Field | Role::Area | Role::Choice | Role::Other),
    }
}

/// An element, and those in it. `handle` and `depth` are what the caller counts.
fn element(it: &Held, asked: &Held, handle: u64, depth: usize, most: usize) -> Result<(Element, Vec<Held>), Fault> {
    let mut values: Ref = null();
    // SAFETY: both are alive; what comes back is ours to let go.
    match unsafe { AXUIElementCopyMultipleAttributeValues(it.at(), asked.at(), 0, &mut values) } {
        0 => {}
        error => return Err(fault(error)),
    }
    let got: Vec<Got> = Held::made(values).ok_or(Fault::Gone)?.items(ASKED.len()).into_iter().map(|v| v.error().map_or(Ok(v), Err)).collect();
    let [role, subrole, title, description, enabled, position, size, children, titled, placeholder]: [Got; 10] = got.try_into().map_err(|_| Fault::System("an element could not be read".into()))?;
    if let Err(error @ (NOT_THERE | NO_ANSWER | NOT_PERMITTED)) = role {
        return Err(fault(error));
    }
    let text = |got: &Got| got.as_ref().ok().and_then(Held::text).filter(|t| !t.trim().is_empty());
    let subrole = subrole.and_then(|s| s.text().ok_or(NO_VALUE));
    let kind = role_of(&text(&role).unwrap_or_default(), subrole.as_deref().unwrap_or_default());
    let label = text(&title).or_else(|| text(&description)).or_else(|| {
        // The words beside a field are an element of their own.
        let other = titled.ok().filter(|t| t.is(AXUIElementGetTypeID))?;
        ["AXValue", "AXTitle"].iter().find_map(|name| ask(&other, name).ok()??.text())
    });
    let ([x, y], [width, height]) = (position.ok().and_then(|p| p.pair(AX_POINT)).unwrap_or_default(), size.ok().and_then(|s| s.pair(AX_SIZE)).unwrap_or_default());
    let mut e = Element {
        handle,
        depth,
        role: kind,
        label: label.or_else(|| text(&placeholder)).unwrap_or_default(),
        value: if secure(kind, &subrole) { Value::Secret } else { Value::None },
        // What does not say is not off.
        enabled: enabled.ok().and_then(|e| e.yes()).unwrap_or(true),
        // Looked up when something can be pressed at all: no action is built for this system yet.
        pressable: false,
        place: Rect { x, y, width, height },
    };
    // Neither its value nor what is in it, which may repeat the value.
    if policy::secret(&e) {
        e.value = Value::Secret;
        return Ok((e, Vec::new()));
    }
    if matches!(kind, Role::Text | Role::Field | Role::Area | Role::Choice | Role::CheckBox) {
        e.value = match ask(it, "AXValue")? {
            Some(v) => v.text().or_else(|| v.number().map(|n| n.to_string())).or_else(|| v.yes().map(|y| u8::from(y).to_string())).filter(|t| !t.is_empty()).map_or(Value::None, Value::Text),
            None => Value::None,
        };
    }
    // Of a long list only what can be seen, if the app knows it.
    let seen = match kind {
        Role::List => ["AXVisibleRows", "AXVisibleChildren"].iter().find_map(|name| ask(it, name).ok()?).filter(|s| s.is(CFArrayGetTypeID)),
        _ => None,
    };
    let inside = seen.or(children.ok()).map_or(Vec::new(), |c| c.items(most));
    Ok((e, inside.into_iter().filter(|c| c.is(AXUIElementGetTypeID)).collect()))
}

/// What was found, with the node of each, and whether that is all.
type Walked<N> = (Vec<(N, Element)>, bool);

/// All of a window, parents first, up to a number, a depth and a moment. What goes away meanwhile is left out.
fn walk<N>(top: N, most: usize, until: Instant, mut read: impl FnMut(&N, usize, usize) -> Result<(Element, Vec<N>), Fault>) -> Result<Walked<N>, Fault> {
    let (mut found, mut waiting, mut whole) = (Vec::new(), vec![(top, 0)], true);
    while let Some((node, depth)) = waiting.pop() {
        if found.len() >= most || Instant::now() >= until {
            whole = false;
            break;
        }
        let (element, mut inside) = match read(&node, found.len(), depth) {
            Ok(read) => read,
            Err(fault) if found.is_empty() || matches!(fault, Fault::NotPermitted(_)) => return Err(fault),
            Err(Fault::Gone) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        if depth >= DEEPEST && !inside.is_empty() {
            (whole, inside) = (false, Vec::new());
        }
        found.push((node, element));
        waiting.extend(inside.into_iter().rev().map(|n| (n, depth + 1)));
    }
    Ok((found, whole))
}

/// The Mac, for looking. Pictures, clicks and keys are not built.
pub struct Mac {
    asked: Held,
    /// Windows that were listed: their number, program and element. A window keeps its number.
    windows: Vec<(u64, u32, Held)>,
    next: u64,
    /// The elements of the last window that was read; the first one has the handle `first`.
    elements: Vec<Held>,
    first: u64,
}

impl Mac {
    /// None only when the system has no memory for a few words.
    pub fn new() -> Option<Mac> {
        let names: Option<Vec<Held>> = ASKED.iter().map(|n| Held::word(n.to_str().ok()?)).collect();
        // SAFETY: takes nothing; the element for the whole system sets the time for all.
        let system = Held::made(unsafe { AXUIElementCreateSystemWide() })?;
        unsafe { AXUIElementSetMessagingTimeout(system.at(), ONE_ANSWER) };
        Some(Mac { asked: Held::list(&names?)?, windows: Vec::new(), next: 1, elements: Vec::new(), first: 1 })
    }
}

impl Desktop for Mac {
    fn ready(&mut self, need: Need) -> Result<(), Fault> {
        match need {
            Need::Look if trusted() => Ok(()),
            Need::Look => Err(Fault::NotPermitted(need)),
            Need::Picture | Need::Act => Err(Fault::Absent),
        }
    }

    fn apps(&mut self) -> Result<Vec<App>, Fault> {
        let apps = running();
        self.windows.retain(|(_, pid, _)| apps.iter().any(|a| a.pid == *pid));
        Ok(apps)
    }

    fn windows(&mut self, app: &App) -> Result<Vec<Window>, Fault> {
        self.ready(Need::Look)?;
        // SAFETY: a number; a program that is gone gives an element that answers nothing.
        let program = Held::made(unsafe { AXUIElementCreateApplication(app.pid as i32) }).ok_or(Fault::Gone)?;
        let listed = ask(&program, "AXWindows")?.map_or(Vec::new(), |w| w.items(MOST_WINDOWS));
        let mut out = Vec::new();
        for window in listed.into_iter().filter(|w| w.is(AXUIElementGetTypeID)) {
            let pair = |name, kind| Ok(ask(&window, name)?.and_then(|v| v.pair(kind)));
            let about = || Ok((ask(&window, "AXTitle")?.and_then(|t| t.text()), pair("AXPosition", AX_POINT)?, pair("AXSize", AX_SIZE)?));
            let (title, place, size) = match about() {
                Ok(about) => about,
                // It was closed in between.
                Err(Fault::Gone) => continue,
                Err(fault) => return Err(fault),
            };
            let ([x, y], [width, height]) = (place.unwrap_or_default(), size.unwrap_or_default());
            let id = match self.windows.iter().find(|(_, pid, w)| *pid == app.pid && *w == window) {
                Some((id, ..)) => *id,
                None => {
                    self.next += 1;
                    self.windows.push((self.next - 1, app.pid, window));
                    self.next - 1
                }
            };
            out.push(Window { id, title: title.unwrap_or_default(), app: app.clone(), place: Rect { x, y, width, height } });
        }
        self.windows.retain(|(id, pid, _)| *pid != app.pid || out.iter().any(|w| w.id == *id));
        Ok(out)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree, Fault> {
        self.ready(Need::Look)?;
        self.first += self.elements.len() as u64;
        self.elements.clear();
        let (.., top) = self.windows.iter().find(|(id, ..)| *id == window).ok_or(Fault::Gone)?;
        // SAFETY: it is held here, so it is alive.
        let top = unsafe { Held::also(top.at()) }.ok_or(Fault::Gone)?;
        let (found, whole) = walk(top, most, Instant::now() + ONE_WINDOW, |it, n, depth| element(it, &self.asked, self.first + n as u64, depth, most))?;
        let (held, elements) = found.into_iter().unzip();
        self.elements = held;
        Ok(Tree { elements, whole })
    }

    fn again(&mut self, handle: u64) -> Result<Element, Fault> {
        self.ready(Need::Look)?;
        let at = handle.checked_sub(self.first).and_then(|n| usize::try_from(n).ok()).ok_or(Fault::Gone)?;
        let it = self.elements.get(at).ok_or(Fault::Gone)?;
        Ok(element(it, &self.asked, handle, 0, 0)?.0)
    }
}

#[cfg(test)]
#[path = "mac_tests.rs"]
mod tests;
