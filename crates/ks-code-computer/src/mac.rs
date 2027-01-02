//! macOS: reading, clicks and keys through the system's C interfaces, declared here by hand.
//!
//! `AXIsProcessTrusted` only looks, and nothing else of the system is called before it said yes. The system is made to
//! ask the person only in one case: as its own app, after the person said yes in its window, when the system refused
//! the first look at an app that the person granted ("Ask First"), and then only about that one app. Nothing is asked
//! of an app that was not named by the caller, and no call of the kind that needs the permission to record the screen
//! is here.
//!
//! Keys and the mouse are sent as events only where the system lets this program send them to the whole computer. With
//! the permission for single apps (macOS 27.3) it does not, and that is never asked for: what is done then goes
//! through accessibility to the app that was read, and to no other (CD-029).

use std::ffi::{CStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};
use std::time::{Duration, Instant};

use crate::desktop::{App, Button, Desktop, Element, Fault, Hit, Key, Need, Role, Tree, Value, Window};
use crate::editing::{Line, Step, edit, is_shortcut, paragraph};
use crate::mac_peer::signer_of;
use crate::mac_panel::Panel;
use crate::panel::{self, MARK};
use crate::picture::Rect;
use crate::policy;
use crate::walk::{around, walk, with_value};

/// How long an app may take for one answer, in seconds, and for all of a window.
const ONE_ANSWER: f32 = 1.0;
const ONE_WINDOW: Duration = Duration::from_secs(10);
const MOST_WINDOWS: usize = 100;
/// How long something is waited for that an app does by itself.
const MOMENT: Duration = Duration::from_secs(1);
/// How long the person has for the system's question about one app ("Ask First"), and how often it is looked whether
/// they answered. The client waits two minutes for a tool, and the question of the app's own window came before.
const SYSTEM_QUESTION: Duration = Duration::from_secs(45);
const AGAIN: Duration = Duration::from_millis(250);
/// The longest text that is taken over from an app, in UTF-16 units.
const LONGEST: isize = 4_000;
/// The longest text that a key changes through accessibility; and how many commands of a menu are looked through.
const LONGEST_EDIT: usize = 1 << 22;
const MOST_COMMANDS: usize = 3_000;

pub(crate) type Ref = *const c_void;

#[repr(C)]
struct Range {
    start: isize,
    length: isize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(allocator: Ref, keys: *const Ref, values: *const Ref, count: isize, of_keys: *const c_void, of_values: *const c_void) -> Ref;
    fn CFRetain(it: Ref) -> Ref;
    fn CFRelease(it: Ref);
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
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
    fn CFNumberCreate(allocator: Ref, kind: isize, from: *const c_void) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(allocator: Ref, path: *const u8, length: isize, folder: u8) -> Ref;
    fn CFBundleCreate(allocator: Ref, url: Ref) -> Ref;
    fn CFBundleGetIdentifier(bundle: Ref) -> Ref;
    fn CFBundleGetValueForInfoDictionaryKey(bundle: Ref, key: Ref) -> Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> u8;
    static kAXTrustedCheckOptionPrompt: Ref;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, name: Ref, value: *mut Ref) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(element: Ref, names: Ref, options: u32, values: *mut Ref) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, name: Ref, value: Ref) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(element: Ref, name: Ref, parameter: Ref, value: *mut Ref) -> i32;
    fn AXUIElementCopyActionNames(element: Ref, names: *mut Ref) -> i32;
    fn AXUIElementPerformAction(element: Ref, name: Ref) -> i32;
    fn AXUIElementCopyElementAtPosition(program: Ref, x: f32, y: f32, element: *mut Ref) -> i32;
    fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: Point, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(source: Ref, unit: u32, wheels: u32, first: i32, second: i32, third: i32) -> Ref;
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, text: *const u16);
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventPost(place: u32, event: Ref);
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGWarpMouseCursorPosition(at: Point) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(value: Ref) -> u32;
    fn AXValueGetValue(value: Ref, kind: u32, to: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, from: *const c_void) -> Ref;
}

// The keyboard's language. These work on any thread; what an event says it writes does not (CD-030).
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: Ref;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, key: Ref) -> Ref;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void, key: u16, action: u16, held: u32, keyboard: u32, options: u32, dead: *mut u32, most: usize, length: *mut usize,
        text: *mut u16,
    ) -> i32;
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn dlsym(library: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    fn proc_listallpids(to: *mut c_void, size: i32) -> i32;
    fn proc_pidpath(pid: i32, to: *mut c_void, size: u32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, to: *mut c_void, size: i32) -> i32;
}

const UTF8: u32 = 0x0800_0100;
const NUMBER_I64: isize = 4;
const NUMBER_F64: isize = 13;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const AX_RANGE: u32 = 4;
const AX_ERROR: u32 = 5;
/// The field of an event that its maker may use, and the one that counts the clicks.
pub(crate) const USER: u32 = 42;
const CLICKS: u32 = 1;
const SHIFT: u64 = 0x2_0000;
const COMMAND: u64 = 0x10_0000;
/// Shift, Control, Option and Command.
const HOLDS: u64 = 0x1E_0000;
const NOT_THERE: i32 = -25202;
const NO_ANSWER: i32 = -25204;
const UNSUPPORTED: i32 = -25205;
const NOT_PERMITTED: i32 = -25211;
const NO_VALUE: i32 = -25212;

/// Whether the system lets this program read and operate other apps, or at least one of them (macOS 27.3). Looks only:
/// the system asks nobody.
pub fn trusted() -> bool {
    // SAFETY: takes nothing and only looks.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Whether the person allowed this one app. None before macOS 27.3, where the permission was for all. It is a hint: the
/// system decides at each request. With Ask First it is no until the system asked the person ([`ask_system`]).
pub fn trusted_with(app: &str) -> Option<bool> {
    let key = target_key()?;
    let app = Held::word(app)?;
    let options = Held::pairing(key, app.at())?;
    // SAFETY: alive. Without the option to ask, the system asks nobody.
    Some(unsafe { AXIsProcessTrustedWithOptions(options.at()) != 0 })
}

/// The name of the option for one app, which is not there before macOS 27.3.
fn target_key() -> Option<Ref> {
    // SAFETY: looks in what is loaded already (-2).
    let key = unsafe { dlsym(-2isize as *mut c_void, c"kAXTrustedCheckOptionTargetBundleIdentifier".as_ptr()) } as *const Ref;
    // SAFETY: when it is there, it is a constant text of the system.
    (!key.is_null()).then(|| unsafe { *key })
}

/// Makes the system ask the person about this one app, if it is not allowed yet ("Ask First"). The question comes by
/// itself, later; the system does not ask about anything else. Nothing before macOS 27.3, where it would ask for all
/// apps. Only for an app that the person granted, and only as the app of its own, after the person's yes in its window.
fn ask_system(app: &str) {
    let (Some(key), Some(app)) = (target_key(), Held::word(app)) else { return };
    // SAFETY: constants of the system, and a text that is alive; the dictionary holds them.
    let options = unsafe { Held::made(CFDictionaryCreate(null(), [key, kAXTrustedCheckOptionPrompt].as_ptr(), [app.at(), kCFBooleanTrue].as_ptr(), 2, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks)) };
    if let Some(options) = options {
        // SAFETY: alive. The answer is not waited for here.
        unsafe { AXIsProcessTrustedWithOptions(options.at()) };
    }
}

/// The first look at an app: when the system refuses it, it is made to ask the person (`ask`), and the look is made
/// again until it is allowed or the person had `wait` for the question. The look decides, not the hint.
pub(crate) fn asking<T>(mut look: impl FnMut() -> Result<T, Fault>, ask: impl FnOnce(), wait: Duration, again: Duration) -> Result<T, Fault> {
    match look() {
        Err(Fault::NotPermitted(_)) => {}
        done => return done,
    }
    ask();
    let until = Instant::now() + wait;
    loop {
        std::thread::sleep(again);
        match look() {
            Err(Fault::NotPermitted(_)) if Instant::now() < until => {}
            done => return done,
        }
    }
}

/// Whether the system lets this program send keys and the mouse to the whole computer. Looks only. With the permission
/// for single apps (macOS 27.3) it does not: the system takes it from the permission for all apps (its log: "composed
/// authorization from kTCCServicePostEvent to parent service kTCCServiceAccessibility: Denied"). It is never asked for
/// (`CGRequestPostEventAccess`), since that would be the whole Mac; and without it events are dropped without a word.
fn events() -> bool {
    // SAFETY: takes nothing and only looks.
    unsafe { CGPreflightPostEventAccess() }
}

/// Whether keys of the person in other apps reach this program. Looks only.
pub(crate) fn hears_keys() -> bool {
    // SAFETY: takes nothing and only looks.
    unsafe { CGPreflightListenEventAccess() }
}

/// Whether this program runs as administrator, which it never should.
pub fn elevated() -> bool {
    // SAFETY: takes nothing and cannot fail.
    unsafe { geteuid() == 0 }
}

/// An object of the system that this program holds, and lets go when dropped.
pub(crate) struct Held(NonNull<c_void>);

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
    pub(crate) fn made(it: Ref) -> Option<Held> {
        NonNull::new(it.cast_mut()).map(Held)
    }

    /// What somebody else holds. It has to be alive at this moment.
    unsafe fn also(it: Ref) -> Option<Held> {
        // SAFETY: alive, as the caller promises, and not null.
        Held::made(if it.is_null() { it } else { unsafe { CFRetain(it) } })
    }

    pub(crate) fn at(&self) -> Ref {
        self.0.as_ptr()
    }

    fn is(&self, kind: unsafe extern "C" fn() -> usize) -> bool {
        // SAFETY: alive; the other function takes nothing.
        unsafe { CFGetTypeID(self.at()) == kind() }
    }

    pub(crate) fn word(text: &str) -> Option<Held> {
        // SAFETY: the bytes are copied, and are as many as said.
        Held::made(unsafe { CFStringCreateWithBytes(null(), text.as_ptr(), text.len() as isize, UTF8, 0) })
    }

    /// A dictionary with one thing in it.
    pub(crate) fn pairing(key: Ref, value: Ref) -> Option<Held> {
        // SAFETY: both are alive and held by the dictionary from then on.
        Held::made(unsafe { CFDictionaryCreate(null(), &key, &value, 1, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks) })
    }

    fn list(of: &[Held]) -> Option<Held> {
        let all: Vec<Ref> = of.iter().map(Held::at).collect();
        // SAFETY: as many as said, all alive; the list takes a hold of each.
        Held::made(unsafe { CFArrayCreate(null(), all.as_ptr(), all.len() as isize, &raw const kCFTypeArrayCallBacks) })
    }

    pub(crate) fn text(&self) -> Option<String> {
        Some(String::from_utf16_lossy(&self.units(LONGEST as usize, true)?))
    }

    /// A text in UTF-16 units: its start, or None when it is longer and `cut` is not wanted.
    fn units(&self, most: usize, cut: bool) -> Option<Vec<u16>> {
        if !self.is(CFStringGetTypeID) {
            return None;
        }
        // SAFETY: it is a text.
        let whole = unsafe { CFStringGetLength(self.at()) }.max(0) as usize;
        if whole > most && !cut {
            return None;
        }
        let length = whole.min(most);
        let mut signs = vec![0u16; length];
        // SAFETY: the range is inside it and not longer than the space.
        unsafe { CFStringGetCharacters(self.at(), Range { start: 0, length: length as isize }, signs.as_mut_ptr()) };
        Some(signs)
    }

    fn count(n: usize) -> Option<Held> {
        let n = n as i64;
        // SAFETY: the number is copied.
        Held::made(unsafe { CFNumberCreate(null(), NUMBER_I64, (&raw const n).cast()) })
    }

    /// A part of a text: where it starts, and how long it is.
    fn range(start: usize, length: usize) -> Option<Held> {
        let range = Range { start: start as isize, length: length as isize };
        // SAFETY: a range is copied.
        Held::made(unsafe { AXValueCreate(AX_RANGE, (&raw const range).cast()) })
    }

    fn part(&self) -> Option<(usize, usize)> {
        let mut to = Range { start: 0, length: 0 };
        // SAFETY: it is a range, which has its place.
        let good = self.boxed() == Some(AX_RANGE) && unsafe { AXValueGetValue(self.at(), AX_RANGE, (&raw mut to).cast()) } != 0;
        (good && to.start >= 0 && to.length >= 0).then_some((to.start as usize, to.length as usize))
    }

    /// At most so many. Not a list: none.
    pub(crate) fn items(&self, most: usize) -> Vec<Held> {
        if !self.is(CFArrayGetTypeID) {
            return Vec::new();
        }
        // SAFETY: it is a list, every place is inside it, and what is there lives as long as the list.
        unsafe { (0..CFArrayGetCount(self.at()).min(most as isize)).filter_map(|n| Held::also(CFArrayGetValueAtIndex(self.at(), n))).collect() }
    }

    pub(crate) fn field(&self, name: &str) -> Option<Held> {
        let name = Held::word(name)?;
        // SAFETY: it is a dictionary, and what is in it lives as long as it does.
        if self.is(CFDictionaryGetTypeID) { unsafe { Held::also(CFDictionaryGetValue(self.at(), name.at())) } } else { None }
    }

    fn yes(&self) -> Option<bool> {
        // SAFETY: it is a boolean.
        self.is(CFBooleanGetTypeID).then(|| unsafe { CFBooleanGetValue(self.at()) != 0 })
    }

    pub(crate) fn number(&self) -> Option<f64> {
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

pub(crate) fn path_of(pid: i32) -> Option<PathBuf> {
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

/// An element, and those in it, `most` of them and never 0. `handle` and `depth` are what the caller counts.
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
        // Looked up for the one that is to be pressed.
        pressable: false,
        place: Rect { x, y, width, height },
    };
    // Neither its value nor what is in it, which may repeat the value.
    if policy::secret(&e) {
        e.value = Value::Secret;
        return Ok((e, Vec::new()));
    }
    // When it does not say what is in it, there may be something.
    let unsure = matches!(children, Err(error) if error != NO_VALUE && error != UNSUPPORTED);
    // Of a long list only what can be seen, if the app knows it.
    let seen = match kind {
        Role::List => ["AXVisibleRows", "AXVisibleChildren"].iter().find_map(|name| ask(it, name).ok()?).filter(|s| s.is(CFArrayGetTypeID)),
        _ => None,
    };
    let inside: Vec<Held> = seen.or(children.ok()).map_or(Vec::new(), |c| c.items(most)).into_iter().filter(|c| c.is(AXUIElementGetTypeID)).collect();
    let number = |v: &Held| v.number().map(|n| n.to_string()).or_else(|| v.yes().map(|y| u8::from(y).to_string()));
    match kind {
        // On or off, whatever is in it.
        Role::CheckBox => e.value = ask(it, "AXValue")?.and_then(|v| number(&v)).map_or(Value::None, Value::Text),
        Role::Text | Role::Field | Role::Area | Role::Choice if !unsure => return with_value(e, inside, || Ok(ask(it, "AXValue")?.and_then(|v| v.text().or_else(|| number(&v))))),
        _ => {}
    }
    Ok((e, inside))
}

// ---- Keys and the mouse ----

/// Sends it, with the mark of this program in it.
fn post(event: Option<Held>, flags: u64) -> Result<(), Fault> {
    let event = event.ok_or(Fault::System("macOS made no event".into()))?;
    // SAFETY: an event that is alive.
    unsafe {
        CGEventSetFlags(event.at(), flags);
        CGEventSetIntegerValueField(event.at(), USER, MARK as i64);
        CGEventPost(0, event.at());
    }
    Ok(())
}

/// Events with their flags: all are made before the first one is sent, so that nothing stays down.
fn post_all(all: impl IntoIterator<Item = (Option<Held>, u64)>) -> Result<(), Fault> {
    let all: Vec<_> = all.into_iter().collect();
    if all.iter().any(|(event, _)| event.is_none()) {
        return Err(Fault::System("macOS made no event".into()));
    }
    all.into_iter().try_for_each(|(event, flags)| post(event, flags))
}

/// One keyboard event: its key, whether it goes down, and the flags that it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Press {
    key: u16,
    down: bool,
    flags: u64,
}

/// Command and Shift as keys (`kVK_Command`, `kVK_Shift`), with their flags.
const MODIFIERS: [(u16, u64); 2] = [(55, COMMAND), (56, SHIFT)];

/// A key with Command or Shift. The flags alone, on the key's own down and up, leave the system holding Command
/// after them, and the person's next q is Command+Q (CD-031). So each modifier goes down as a key of its own, then
/// the key, then the modifiers come up in the reverse order; the last event has no flags.
fn shortcut(key: u16, command: bool, shift: bool) -> Vec<Press> {
    let held: Vec<(u16, u64)> = MODIFIERS.into_iter().zip([command, shift]).filter(|(_, on)| *on).map(|(m, _)| m).collect();
    let mut flags = 0;
    let mut all = Vec::with_capacity(2 + 2 * held.len());
    for &(it, flag) in &held {
        flags |= flag;
        all.push(Press { key: it, down: true, flags });
    }
    all.extend([true, false].map(|down| Press { key, down, flags }));
    for &(it, flag) in held.iter().rev() {
        flags &= !flag;
        all.push(Press { key: it, down: false, flags });
    }
    all
}

/// Of the modifiers that these presses held, the ones the system still holds (`state`): each gets its key's end
/// once more, with no flags. A modifier that they did not hold is not touched.
fn still_held(state: u64, sent: &[Press]) -> Vec<Press> {
    let ours = |key: u16| sent.iter().any(|p| p.key == key && p.down);
    MODIFIERS.into_iter().filter(|&(key, flag)| state & flag != 0 && ours(key)).map(|(key, _)| Press { key, down: false, flags: 0 }).collect()
}

fn post_presses(all: &[Press]) -> Result<(), Fault> {
    post_all(all.iter().map(|p| (stroke(p.key, p.down), p.flags)))
}

fn stroke(key: u16, down: bool) -> Option<Held> {
    // SAFETY: takes numbers; what comes back is ours.
    Held::made(unsafe { CGEventCreateKeyboardEvent(null(), key, down) })
}

/// Keys that the person holds would change what ours mean.
fn free() -> Result<(), Fault> {
    // SAFETY: only looks.
    let busy = unsafe { CGEventSourceFlagsState(1) & HOLDS != 0 || CGEventSourceButtonState(1, 0) || CGEventSourceButtonState(1, 1) };
    if busy { Err(Fault::System("the person is using the keyboard or the mouse".into())) } else { Ok(()) }
}

/// The number of a key. A letter is looked up in the keyboard's language: where A is on one, Q is on another, and
/// Command+Q ends the app.
fn code(button: Button, signs: impl FnOnce() -> Vec<Option<char>>) -> Option<u16> {
    Some(match button {
        Button::Enter => 36,
        Button::Tab => 48,
        Button::Escape => 53,
        Button::Space => 49,
        Button::Backspace => 51,
        Button::Delete => 117,
        Button::Up => 126,
        Button::Down => 125,
        Button::Left => 123,
        Button::Right => 124,
        Button::Home => 115,
        Button::End => 119,
        Button::PageUp => 116,
        Button::PageDown => 121,
        Button::Letter(letter) => return letter_key(letter, &signs()),
    })
}

/// Where the letters A to Z are on a US keyboard (`kVK_ANSI_A` and the others).
const ANSI: [u16; 26] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
/// The keys that write letters are among these.
const LETTER_KEYS: u16 = 51;

/// The key that writes a letter, with nothing held: Command is added when it is sent, and changes nothing of where the
/// letter is. A keyboard that has no such letter, one without Latin letters or one that macOS did not tell, gets the
/// key of a US keyboard, as macOS itself does for Command with such a keyboard. Other signs only where the keyboard has
/// them.
fn letter_key(letter: char, signs: &[Option<char>]) -> Option<u16> {
    if let Some(at) = signs.iter().position(|s| *s == Some(letter)) {
        return u16::try_from(at).ok();
    }
    letter.is_ascii_lowercase().then(|| ANSI[usize::from(letter as u8 - b'a')])
}

/// Where the keyboard's language is asked. In an app with a window macOS allows it only on the first thread, and stops
/// the app when another one asks (CD-030, found in review): there it is asked through `first`, and a first thread that
/// does not answer soon gives nothing, so the keys of a US keyboard. Without a window, as in tests, on this thread.
fn signs_where(first: Option<impl FnOnce(fn() -> Vec<Option<char>>) -> Option<Vec<Option<char>>>>) -> Vec<Option<char>> {
    match first {
        Some(first) => first(signs).unwrap_or_default(),
        None => signs(),
    }
}

/// What each key writes with nothing held, in the keyboard's language at this moment; nothing where macOS does not say.
/// Not through a keyboard event: one made on another thread than the first one writes nothing there (CD-030). In an app
/// with a window, only on the first thread: see `signs_where`. Without one macOS stops a program that asks on two
/// threads at once, so one at a time.
fn signs() -> Vec<Option<char>> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: what is copied is ours, and released with `Held`; the property and the layout's bytes are the source's,
    // alive as long as it is.
    unsafe {
        let Some(source) = Held::made(TISCopyCurrentKeyboardLayoutInputSource()) else { return Vec::new() };
        let data = TISGetInputSourceProperty(source.at(), kTISPropertyUnicodeKeyLayoutData);
        if data.is_null() {
            return Vec::new();
        }
        let layout = CFDataGetBytePtr(data).cast::<c_void>();
        if layout.is_null() {
            return Vec::new();
        }
        let keyboard = u32::from(LMGetKbdType());
        (0..LETTER_KEYS)
            .map(|key| {
                let (mut dead, mut to, mut long) = (0, [0u16; 4], 0);
                // Down, nothing held, and no dead keys: a key that only waits for the next one writes nothing.
                let fine = UCKeyTranslate(layout, key, 0, 0, keyboard, 1, &mut dead, to.len(), &mut long, to.as_mut_ptr()) == 0;
                let units = if fine { &to[..long.min(to.len())] } else { &[][..] };
                char::decode_utf16(units.iter().copied()).next().and_then(Result::ok)
            })
            .collect()
    }
}

/// Does something with the mouse at a place, and puts it back where the person had it.
fn with_mouse(x: f64, y: f64, act: impl FnOnce(Point) -> Result<(), Fault>) -> Result<(), Fault> {
    free()?;
    let at = Point { x, y };
    // SAFETY: plain calls; the event is ours.
    let before = Held::made(unsafe { CGEventCreate(null()) }).map(|e| unsafe { CGEventGetLocation(e.at()) });
    unsafe { CGWarpMouseCursorPosition(at) };
    let done = act(at);
    // The events are still on their way.
    std::thread::sleep(Duration::from_millis(50));
    if let Some(before) = before {
        unsafe { CGWarpMouseCursorPosition(before) };
    }
    done
}

fn set_true(element: &Held, name: &str) -> Result<(), Fault> {
    // SAFETY: a constant of the system.
    set(element, name, unsafe { kCFBooleanTrue })
}

fn set(element: &Held, name: &str, value: Ref) -> Result<(), Fault> {
    let name = Held::word(name).ok_or(Fault::Gone)?;
    // SAFETY: all three are alive.
    match unsafe { AXUIElementSetAttributeValue(element.at(), name.at(), value) } {
        0 => Ok(()),
        error => Err(fault(error)),
    }
}

/// An attribute that needs something to say which one.
fn ask_about(element: &Held, name: &str, about: &Held) -> Result<Option<Held>, Fault> {
    let name = Held::word(name).ok_or(Fault::Gone)?;
    let mut value: Ref = null();
    // SAFETY: all three are alive; what comes back is ours to let go.
    match unsafe { AXUIElementCopyParameterizedAttributeValue(element.at(), name.at(), about.at(), &mut value) } {
        0 => Ok(Held::made(value)),
        NO_VALUE | UNSUPPORTED => Ok(None),
        error => Err(fault(error)),
    }
}

// ---- Through accessibility, in the one app ----

/// A field or several lines to type in. Never a password field: only the person types there.
fn text_kind(element: &Held) -> Result<Option<Role>, Fault> {
    let word = |name| Ok::<_, Fault>(ask(element, name)?.and_then(|w| w.text()).unwrap_or_default());
    let (role, subrole) = (word("AXRole")?, word("AXSubrole")?);
    if subrole == "AXSecureTextField" {
        return Err(Fault::System("this is a password field".into()));
    }
    Ok(Some(role_of(&role, &subrole)).filter(|r| matches!(r, Role::Field | Role::Area)))
}

/// The line that a place is in, as the app shows it, without its end of line; as the ends of line make it when the
/// app does not say.
fn line_at(element: &Held, text: &[u16], at: usize) -> Line {
    let shown = || {
        let line = ask_about(element, "AXLineForIndex", &Held::count(at)?).ok()??.number()?;
        let (start, mut length) = ask_about(element, "AXRangeForLine", &Held::count(line.max(0.0) as usize)?).ok()??.part()?;
        if start > at.min(text.len()) || start + length > text.len() {
            return None;
        }
        if length > 0 && text[start + length - 1] == u16::from(b'\n') {
            length -= 1;
        }
        Some((start, length))
    };
    shown().unwrap_or_else(|| paragraph(text, at))
}

fn apply(element: &Held, step: &Step) -> Result<(), Fault> {
    match step {
        Step::Select(start, length) => set(element, "AXSelectedTextRange", Held::range(*start, *length).ok_or(Fault::Gone)?.at()),
        Step::Put(text) => set(element, "AXSelectedText", Held::word(text).ok_or(Fault::Gone)?.at()),
    }
}

fn perform(element: &Held, name: &str) -> Result<(), Fault> {
    let name = Held::word(name).ok_or(Fault::Gone)?;
    // SAFETY: both are alive.
    match unsafe { AXUIElementPerformAction(element.at(), name.at()) } {
        // It was pressed, and the app is busy with it, for example with a question that it shows.
        0 | NO_ANSWER => Ok(()),
        error => Err(fault(error)),
    }
}

fn can_press(element: &Held) -> bool {
    can(element, "AXPress")
}

fn can(element: &Held, action: &str) -> bool {
    let mut names: Ref = null();
    // SAFETY: alive; what comes back is ours.
    let error = unsafe { AXUIElementCopyActionNames(element.at(), &mut names) };
    error == 0 && Held::made(names).is_some_and(|n| n.items(50).iter().any(|a| a.text().as_deref() == Some(action)))
}

fn pid_of(element: &Held) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: alive, and the place is there.
    (unsafe { AXUIElementGetPid(element.at(), &mut pid) } == 0).then_some(pid)
}

/// The Mac. Pictures are not built. Without a window for Stop nothing can be done, only looked at.
pub struct Mac {
    panel: Option<Panel>,
    system: Held,
    asked: Held,
    /// Windows that were listed: their number, program and element. A window keeps its number.
    windows: Vec<(u64, u32, Held)>,
    next: u64,
    /// The elements of the last window that was read; the first one has the handle `first`.
    elements: Vec<Held>,
    first: u64,
    /// The program whose window that was. Of no other one anything is asked.
    read: i32,
    /// Who signed the programs that were asked about.
    signers: Vec<(App, Option<String>)>,
    /// The apps that the system was made to ask about: once each, and the person's answer stands.
    system_asked: Vec<String>,
}

impl Mac {
    /// None only when the system has no memory for a few words.
    pub fn new(panel: Option<Panel>) -> Option<Mac> {
        let names: Option<Vec<Held>> = ASKED.iter().map(|n| Held::word(n.to_str().ok()?)).collect();
        // SAFETY: takes nothing; the element for the whole system sets the time for all.
        let system = Held::made(unsafe { AXUIElementCreateSystemWide() })?;
        unsafe { AXUIElementSetMessagingTimeout(system.at(), ONE_ANSWER) };
        Some(Mac { panel, system, asked: Held::list(&names?)?, windows: Vec::new(), next: 1, elements: Vec::new(), first: 1, read: 0, signers: Vec::new(), system_asked: Vec::new() })
    }

    fn held(&self, handle: u64) -> Result<&Held, Fault> {
        handle.checked_sub(self.first).and_then(|n| self.elements.get(usize::try_from(n).ok()?)).ok_or(Fault::Gone)
    }

    fn now(&self, it: &Held, handle: u64) -> Result<Element, Fault> {
        let mut e = element(it, &self.asked, handle, 0, 1)?.0;
        e.pressable = can_press(it);
        Ok(e)
    }

    fn hit(&self, it: Held) -> Result<Hit, Fault> {
        let pid = pid_of(&it).ok_or(Fault::Gone)?;
        let app = path_of(pid).and_then(|p| app_of(pid, &p)).ok_or(Fault::Gone)?;
        if pid != self.read {
            return Ok(Hit { window: 0, app, element: None, exact: false, secret: false });
        }
        // A window is in no window.
        let window = ask(&it, "AXWindow")?.or(unsafe { Held::also(it.at()) });
        let window = window.and_then(|w| self.windows.iter().find(|(_, p, known)| *p == app.pid && *known == w)).map_or(0, |(id, ..)| *id);
        let known = |e: &Held| self.elements.iter().position(|o| o == e).map(|n| self.first + n as u64);
        let found = around(it, known, |e, handle| self.now(e, handle), |e| Ok(ask(e, "AXParent")?.filter(|p| p.is(AXUIElementGetTypeID))))?;
        Ok(Hit { window, app, element: Some(found.element), exact: found.exact, secret: found.secret })
    }
}

/// Without the permission to send events: through accessibility, to the app whose window was read and to nothing else.
impl Mac {
    fn program(&self) -> Result<Held, Fault> {
        if self.read <= 0 {
            return Err(Fault::Gone);
        }
        // SAFETY: a number.
        Held::made(unsafe { AXUIElementCreateApplication(self.read) }).ok_or(Fault::Gone)
    }

    /// What has the keyboard in that app.
    fn keyboard(&self) -> Result<Held, Fault> {
        let it = ask(&self.program()?, "AXFocusedUIElement")?.filter(|e| e.is(AXUIElementGetTypeID)).ok_or(Fault::Gone)?;
        if pid_of(&it) == Some(self.read) { Ok(it) } else { Err(Fault::Gone) }
    }

    /// The command in the app's menus that has this shortcut, as the key would find it.
    fn command(&self, key: Key) -> Result<Option<Held>, Fault> {
        let Some(bar) = ask(&self.program()?, "AXMenuBar")? else { return Ok(None) };
        let (mut next, mut seen, mut off) = (vec![bar], 0, false);
        while let Some(it) = next.pop() {
            seen += 1;
            if seen > MOST_COMMANDS {
                break;
            }
            let letter = ask(&it, "AXMenuItemCmdChar").ok().flatten().and_then(|l| l.text());
            if let Some(letter) = letter.filter(|l| !l.is_empty()) {
                let modifiers = ask(&it, "AXMenuItemCmdModifiers").ok().flatten().and_then(|m| m.number()).unwrap_or(0.0);
                if is_shortcut(&letter, modifiers as i64, key) {
                    if ask(&it, "AXEnabled")?.and_then(|e| e.yes()).unwrap_or(true) {
                        return Ok(Some(it));
                    }
                    off = true;
                }
            }
            let inside = ask(&it, "AXChildren").ok().flatten().map_or(Vec::new(), |c| c.items(MOST_COMMANDS));
            // In the order of the menus, the first one first.
            next.extend(inside.into_iter().rev().filter(|c| c.is(AXUIElementGetTypeID)));
        }
        if off { Err(Fault::System("this command of the app is off at the moment".into())) } else { Ok(None) }
    }

    fn key_by_access(&self, key: Key) -> Result<(), Fault> {
        let it = self.keyboard()?;
        let kind = text_kind(&it)?;
        if key.primary && matches!(key.button, Button::Letter(_)) && let Some(command) = self.command(key)? {
            return perform(&command, "AXPress");
        }
        if let Some(kind) = kind {
            let text = match ask(&it, "AXValue")? {
                Some(value) => value.units(LONGEST_EDIT, false).ok_or(Fault::System("the text is too long".into()))?,
                None => Vec::new(),
            };
            let selected = ask(&it, "AXSelectedTextRange")?.and_then(|r| r.part()).unwrap_or((text.len(), 0));
            if let Some(steps) = edit(&text, selected, key, kind == Role::Area, &|at| line_at(&it, &text, at)) {
                return steps.iter().try_for_each(|step| apply(&it, step));
            }
        }
        let action = match key.button {
            Button::Enter | Button::Space if can(&it, "AXPress") => "AXPress",
            Button::Enter if can(&it, "AXConfirm") => "AXConfirm",
            Button::Escape if can(&it, "AXCancel") => "AXCancel",
            _ => return Err(Fault::WholeComputer("press this key here")),
        };
        perform(&it, action)
    }

    fn type_by_access(&self, text: &str) -> Result<(), Fault> {
        let it = self.keyboard()?;
        if text_kind(&it)?.is_none() {
            return Err(Fault::WholeComputer("type here"));
        }
        apply(&it, &Step::Put(text.to_owned()))
    }

    /// What can be pressed is pressed, and a field gets the keyboard; nothing else can be clicked.
    fn click_by_access(&self, x: f64, y: f64) -> Result<(), Fault> {
        let mut it: Ref = null();
        // SAFETY: alive; what comes back is ours.
        let it = match unsafe { AXUIElementCopyElementAtPosition(self.system.at(), x as f32, y as f32, &mut it) } {
            0 => Held::made(it).ok_or(Fault::Gone)?,
            error => return Err(fault(error)),
        };
        if pid_of(&it) != Some(self.read) {
            return Err(Fault::Gone);
        }
        if can_press(&it) {
            perform(&it, "AXPress")
        } else if text_kind(&it)?.is_some() {
            set_true(&it, "AXFocused")
        } else {
            Err(Fault::WholeComputer("click at this place"))
        }
    }
}

impl Desktop for Mac {
    fn ready(&mut self, need: Need) -> Result<(), Fault> {
        match need {
            Need::Look if trusted() => Ok(()),
            Need::Look => Err(Fault::NotPermitted(need)),
            Need::Act if self.panel.is_some() => self.ready(Need::Look).map_err(|_| Fault::NotPermitted(need)),
            Need::Picture | Need::Act => Err(Fault::Absent),
        }
    }

    /// The permission is this app's own, and any program could have started it. Without a window there is no app of
    /// its own, and no permission that the one who started it has not.
    fn agree(&mut self, apps: &[String], actions: bool) -> Result<(), Fault> {
        let Some(panel) = &self.panel else { return Ok(()) };
        let running = running();
        // The name that the person knows, and the id, which nobody can make up as easily.
        let name = |id: &String| running.iter().find(|a| a.id.to_lowercase() == *id).map_or(String::new(), |a| a.name.clone());
        let rows = panel::rows(&apps.iter().map(|id| (name(id), id.clone())).collect::<Vec<_>>()).map_err(Fault::System)?;
        if panel.agree(rows, actions).map_err(Fault::System)? { Ok(()) } else { Err(Fault::NotAgreed) }
    }

    fn signer(&mut self, app: &App) -> Result<Option<String>, Fault> {
        if let Some((_, signer)) = self.signers.iter().find(|(known, _)| known == app) {
            return Ok(signer.clone());
        }
        let signer = signer_of(app.pid as i32).map_err(|e| Fault::System(format!("signature error {e}")))?;
        self.signers.push((app.clone(), signer.clone()));
        Ok(signer)
    }

    fn apps(&mut self) -> Result<Vec<App>, Fault> {
        let apps = running();
        self.windows.retain(|(_, pid, _)| apps.iter().any(|a| a.pid == *pid));
        self.signers.retain(|(known, _)| apps.contains(known));
        Ok(apps)
    }

    fn windows(&mut self, app: &App) -> Result<Vec<Window>, Fault> {
        self.ready(Need::Look)?;
        // SAFETY: a number; a program that is gone gives an element that answers nothing.
        let program = Held::made(unsafe { AXUIElementCreateApplication(app.pid as i32) }).ok_or(Fault::Gone)?;
        let look = || Ok(ask(&program, "AXWindows")?.map_or(Vec::new(), |w| w.items(MOST_WINDOWS)));
        // Only as the app of its own: outside of it the system would ask for whoever started this program.
        let listed = if self.panel.is_some() && !self.system_asked.contains(&app.id) {
            self.system_asked.push(app.id.clone());
            asking(look, || ask_system(&app.id), SYSTEM_QUESTION, AGAIN)?
        } else {
            look()?
        };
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
        let (_, pid, top) = self.windows.iter().find(|(id, ..)| *id == window).ok_or(Fault::Gone)?;
        self.read = *pid as i32;
        // SAFETY: it is held here, so it is alive.
        let top = unsafe { Held::also(top.at()) }.ok_or(Fault::Gone)?;
        let (found, whole) = walk(top, most, Instant::now() + ONE_WINDOW, |it, n, depth| element(it, &self.asked, self.first + n as u64, depth, most))?;
        let (held, elements) = found.into_iter().unzip();
        self.elements = held;
        Ok(Tree { elements, whole })
    }

    fn settle_snapshot(&mut self, window: u64) -> Option<crate::ui_settle::UiSnapshot> {
        if self.ready(Need::Look).is_err() {
            return None;
        }
        let (_, _, top) = self.windows.iter().find(|(id, ..)| *id == window)?;
        // SAFETY: `top` is held by `self.windows` for the duration of this call.
        let top = unsafe { Held::also(top.at()) }?;
        let (found, whole) = walk(
            top,
            256,
            Instant::now() + Duration::from_millis(200),
            |it, n, depth| element(it, &self.asked, n as u64, depth, 256),
        )
        .ok()?;
        let elements = found.into_iter().map(|(_, e)| e).collect();
        let tree = Tree { elements, whole };
        Some(crate::ui_settle::UiSnapshot::from_tree_hash(crate::server::tree_fingerprint(&tree)))
    }

    fn again(&mut self, handle: u64) -> Result<Element, Fault> {
        self.ready(Need::Look)?;
        self.now(self.held(handle)?, handle)
    }

    fn at(&mut self, x: f64, y: f64) -> Result<Hit, Fault> {
        self.ready(Need::Look)?;
        let mut it: Ref = null();
        // SAFETY: alive; what comes back is ours.
        match unsafe { AXUIElementCopyElementAtPosition(self.system.at(), x as f32, y as f32, &mut it) } {
            0 => self.hit(Held::made(it).ok_or(Fault::Gone)?),
            error => Err(fault(error)),
        }
    }

    fn focused(&mut self) -> Result<Hit, Fault> {
        self.ready(Need::Look)?;
        let program = ask(&self.system, "AXFocusedApplication")?.ok_or(Fault::Gone)?;
        let pid = pid_of(&program).ok_or(Fault::Gone)?;
        if pid != self.read {
            let app = path_of(pid).and_then(|p| app_of(pid, &p)).ok_or(Fault::Gone)?;
            return Ok(Hit { window: 0, app, element: None, exact: false, secret: false });
        }
        self.hit(ask(&program, "AXFocusedUIElement")?.ok_or(Fault::Gone)?)
    }

    fn show_stop(&mut self, window: &Window) -> Result<(), Fault> {
        let panel = self.panel.as_ref().ok_or(Fault::Absent)?;
        let until = Instant::now() + MOMENT;
        panel.show(window.app.name.clone(), window.place);
        while !panel.shown() {
            if Instant::now() > until {
                return Err(Fault::System("the window with Stop cannot be seen".into()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn stop_shown(&mut self) -> bool {
        self.panel.as_ref().is_some_and(Panel::shown)
    }

    fn press(&mut self, handle: u64) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        perform(self.held(handle)?, "AXPress")
    }

    fn click(&mut self, x: f64, y: f64) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        if !events() {
            return self.click_by_access(x, y);
        }
        with_mouse(x, y, |at| {
            // SAFETY: takes numbers; what comes back is ours.
            let both = [1, 2].map(|kind| Held::made(unsafe { CGEventCreateMouseEvent(null(), kind, at, 0) }));
            for event in both.iter().flatten() {
                // SAFETY: alive.
                unsafe { CGEventSetIntegerValueField(event.at(), CLICKS, 1) };
            }
            post_all(both.map(|event| (event, 0)))
        })
    }

    fn focus(&mut self, handle: u64) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        let it = self.held(handle)?;
        // SAFETY: a number.
        let program = Held::made(unsafe { AXUIElementCreateApplication(pid_of(it).ok_or(Fault::Gone)?) }).ok_or(Fault::Gone)?;
        set_true(&program, "AXFrontmost")?;
        if let Some(window) = ask(it, "AXWindow")? {
            perform(&window, "AXRaise")?;
        }
        // Not everything can have the keyboard by itself. Where it is, the caller looks before any key.
        let _ = set_true(it, "AXFocused");
        let until = Instant::now() + MOMENT;
        while Instant::now() < until && !self.focused().is_ok_and(|h| h.element.is_some_and(|e| e.handle == handle)) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        if !events() {
            return self.type_by_access(text);
        }
        free()?;
        let mut room = [0; 2];
        for sign in text.chars() {
            // As a text, so it does not depend on the keyboard's language.
            let (key, units) = if sign == '\n' { (36, &[][..]) } else { (0, &*sign.encode_utf16(&mut room)) };
            let both = [true, false].map(|down| stroke(key, down));
            for event in both.iter().flatten().filter(|_| !units.is_empty()) {
                // SAFETY: alive, and as many units as said, which are copied.
                unsafe { CGEventKeyboardSetUnicodeString(event.at(), units.len(), units.as_ptr()) };
            }
            post_all(both.map(|event| (event, 0)))?;
        }
        Ok(())
    }

    fn key(&mut self, key: Key) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        if !events() {
            return self.key_by_access(key);
        }
        free()?;
        let it = code(key.button, || signs_where(self.panel.as_ref().map(|p| move |look| p.first(look)))).ok_or(Fault::System("this keyboard has no such key".into()))?;
        let presses = shortcut(it, key.primary, key.shift);
        post_presses(&presses)?;
        if presses.len() == 2 {
            return Ok(());
        }
        // Should the system still hold a modifier that was sent here, it is let go (CD-031). One that the person
        // held before was refused by `free` above.
        std::thread::sleep(Duration::from_millis(15));
        // SAFETY: only looks.
        post_presses(&still_held(unsafe { CGEventSourceFlagsState(1) }, &presses))
    }

    fn scroll(&mut self, x: f64, y: f64, lines: i32) -> Result<(), Fault> {
        self.ready(Need::Act)?;
        if !events() {
            // A window is read whole, also what is out of sight, so there is little need for it.
            return Err(Fault::WholeComputer("scroll"));
        }
        with_mouse(x, y, |_| {
            // SAFETY: takes numbers; what comes back is ours. By lines, with one wheel.
            post(Held::made(unsafe { CGEventCreateScrollWheelEvent2(null(), 1, 1, -lines, 0, 0) }), 0)
        })
    }
}

#[cfg(test)]
#[path = "mac_test.rs"]
mod tests;

#[cfg(test)]
#[path = "mac_ask_test.rs"]
mod ask_test;
