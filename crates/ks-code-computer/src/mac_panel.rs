//! The small window of `Karya Computer.app`: the question at the start, and Stop while something is done. The window
//! belongs to the app's first thread; everything else asks for it from another one.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::encode::{Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSEvent, NSEventMask, NSEventType, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField, NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSOperationQueue, NSPoint, NSRect, NSSize, NSString};

use crate::mac::{Held, Ref, path_of};
use crate::panel::{Language, MARK, Press, Twice, covered, screen_of};
use crate::picture::Rect;
use crate::server::Stop;

/// The client waits two minutes for an answer of a tool.
const QUESTION: Duration = Duration::from_secs(100);
const SOON: Duration = Duration::from_secs(1);
const ESCAPE: u16 = 53;
const WIDE: f64 = 520.0;
const HIGH: f64 = 96.0;
/// Of the name and the id of one app.
const ROW: f64 = 40.0;
/// The windows on the screen that are in front of one, and that one.
const FROM_THE_FRONT: u32 = 1 << 1 | 1 << 3;
const CURSOR: f64 = 2_147_483_630.0;

/// `CGEvent`, of which only the mark is read.
#[repr(C)]
struct Event {
    _it: [u8; 0],
}

// SAFETY: the name that the system's headers give it.
unsafe impl RefEncode for Event {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGWindowListCopyWindowInfo(which: u32, window: u32) -> Ref;
}

unsafe extern "C" {
    /// The clock of the times of events.
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

const CLOCK_UPTIME_RAW: u32 = 8;
/// `kCGEventSourceUnixProcessID`: who sent an event, as the system wrote it down.
const SENDER: u32 = 41;
/// Where the system's own remote control lives, which no other program can change.
const REMOTE: &str = "/System/Library/CoreServices/RemoteManagement/";

struct Window {
    panel: Retained<NSPanel>,
    words: Retained<NSTextField>,
    stop: Retained<NSButton>,
    yes: Retained<NSButton>,
    no: Retained<NSButton>,
    /// The apps that are asked about, each with two lines.
    rows: Vec<Retained<NSTextField>>,
    /// Buttons do not hold it themselves, and the system lets go of a watch that nobody holds.
    _buttons: Retained<Buttons>,
    /// Only where keys may be heard already: the system could ask the person otherwise.
    watch: Option<Retained<AnyObject>>,
    stopping: Stop,
    twice: Twice,
    language: Language,
    answer: Option<Sender<bool>>,
}

thread_local! {
    /// On the first thread only.
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject asks nothing of what is made from it, and there is nothing to drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KaryaComputerButtons"]
    struct Buttons;

    impl Buttons {
        #[unsafe(method(stop:))]
        fn stop(&self, _: Option<&AnyObject>) {
            WINDOW.with_borrow_mut(|w| w.iter_mut().for_each(Window::stop_now));
        }

        /// Only a person's click is a yes. Another press is not heard, and the question stays.
        #[unsafe(method(allow:))]
        fn allow(&self, _: Option<&AnyObject>) {
            WINDOW.with_borrow_mut(|w| w.iter_mut().filter(|w| w.press().by_hand()).for_each(|w| w.answered(true)));
        }

        #[unsafe(method(refuse:))]
        fn refuse(&self, _: Option<&AnyObject>) {
            WINDOW.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.answered(false)));
        }
    }
);

/// Whether this program sent it itself.
fn ours(event: &NSEvent) -> bool {
    // SAFETY: a method of every event, which gives what lives as long as the event, or nothing.
    let it: *const Event = unsafe { msg_send![event, CGEvent] };
    !it.is_null() && unsafe { CGEventGetIntegerValueField(it.cast(), crate::mac::USER) } == MARK as i64
}

impl Window {
    /// What the event that pressed Allow was.
    fn press(&self) -> Press {
        let nothing = Press { click: false, on_it: false, from: -1, remote: false, age: Duration::MAX };
        let Some(first) = MainThreadMarker::new() else { return nothing };
        let Some(event) = NSApplication::sharedApplication(first).currentEvent() else { return nothing };
        // Only a mouse event has a place.
        if event.r#type() != NSEventType::LeftMouseUp {
            return nothing;
        }
        let here = event.window(first).is_some_and(|w| w.windowNumber() == self.panel.windowNumber());
        let at = self.yes.convertPoint_fromView(event.locationInWindow(), None);
        let size = self.yes.bounds().size;
        let on_it = here && (0.0..=size.width).contains(&at.x) && (0.0..=size.height).contains(&at.y);
        // SAFETY: a method of every event, which gives what lives as long as the event, or nothing.
        let it: *const Event = unsafe { msg_send![&*event, CGEvent] };
        let from = if it.is_null() { -1 } else { unsafe { CGEventGetIntegerValueField(it.cast(), SENDER) } };
        let remote = from > 0 && i32::try_from(from).ok().and_then(path_of).is_some_and(|p| p.starts_with(REMOTE));
        // SAFETY: takes a number.
        let now = Duration::from_nanos(unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) });
        let age = Duration::try_from_secs_f64(event.timestamp()).map_or(Duration::MAX, |then| now.saturating_sub(then));
        Press { click: true, on_it, from, remote, age }
    }

    /// Not shown yet.
    fn new(stopping: Stop, language: Language, first: MainThreadMarker) -> Option<Window> {
        let at = |x, y, width, height| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::NonactivatingPanel | NSWindowStyleMask::UtilityWindow;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(first), at(0.0, 0.0, WIDE, HIGH), style, NSBackingStoreType::Buffered, false);
        panel.setTitle(&NSString::from_str("Karya Computer"));
        panel.setLevel(NSStatusWindowLevel);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary);
        // SAFETY: it is held here, not by itself.
        unsafe { panel.setReleasedWhenClosed(false) };
        // SAFETY: the plain start of an object.
        let buttons: Retained<Buttons> = unsafe { msg_send![Buttons::alloc(first), init] };
        // SAFETY: the target lives as long as the window, and has these methods.
        let button = |title: &str, act, place| unsafe {
            let it = NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(&buttons), Some(act), first);
            it.setFrame(place);
            it
        };
        let words = NSTextField::wrappingLabelWithString(&NSString::from_str(""), first);
        let stop = button(language.stop(), sel!(stop:), at(376.0, 32.0, 130.0, 32.0));
        let yes = button(language.yes(), sel!(allow:), at(376.0, 52.0, 130.0, 32.0));
        let no = button(language.no(), sel!(refuse:), at(376.0, 14.0, 130.0, 32.0));
        let inside = panel.contentView()?;
        inside.addSubview(&words);
        for button in [&stop, &yes, &no] {
            inside.addSubview(button);
        }
        let watch = crate::mac::hears_keys().then(|| NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            NSEventMask::KeyDown,
            &RcBlock::new(|event: NonNull<NSEvent>| {
                // SAFETY: the system gives an event that lives as long as this call.
                let event = unsafe { event.as_ref() };
                if !ours(event) {
                    WINDOW.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.key(event.keyCode() == ESCAPE)));
                }
            }),
        )).flatten();
        Some(Window { panel, words, stop, yes, no, rows: Vec::new(), _buttons: buttons, watch, stopping, twice: Twice::default(), language, answer: None })
    }

    fn key(&mut self, escape: bool) {
        if self.twice.pressed(escape, Instant::now()) {
            self.stop_now();
        }
    }

    fn stop_now(&mut self) {
        self.stopping.now();
        self.answered(false);
        self.say(self.language.stopped(), false);
    }

    fn answered(&mut self, yes: bool) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(yes);
            self.panel.orderOut(None);
        }
    }

    fn say(&self, words: &str, question: bool) {
        self.words.setStringValue(&NSString::from_str(words));
        self.stop.setHidden(question);
        self.yes.setHidden(!question);
        self.no.setHidden(!question);
        self.rows.iter().for_each(|r| r.setHidden(!question));
    }

    /// Below the top of a screen: that of the window, or the one that the person works on. Again each time, as screens
    /// come and go.
    fn place(&self, high: f64, over: Option<Rect>) {
        let Some(first) = MainThreadMarker::new() else { return };
        self.panel.setContentSize(NSSize::new(WIDE, high));
        self.words.setFrame(NSRect::new(NSPoint::new(14.0, high - 88.0), NSSize::new(350.0, 80.0)));
        for (button, below) in [(&self.stop, 64.0), (&self.yes, 44.0), (&self.no, 82.0)] {
            button.setFrame(NSRect::new(NSPoint::new(376.0, high - below), NSSize::new(130.0, 32.0)));
        }
        let screens = NSScreen::screens(first).to_vec();
        // AppKit counts from the bottom of the first screen, everything else here from its top.
        let top = screens.first().map_or(0.0, |s| s.frame().size.height);
        let frames: Vec<Rect> = screens.iter().map(|s| s.frame()).map(|f| Rect { x: f.origin.x, y: top - f.origin.y - f.size.height, width: f.size.width, height: f.size.height }).collect();
        let screen = over.and_then(|o| screens.get(screen_of(&o, &frames)).cloned()).or_else(|| NSScreen::mainScreen(first));
        if let Some(room) = screen.map(|s| s.visibleFrame()) {
            self.panel.setFrameTopLeftPoint(NSPoint::new(room.origin.x + (room.size.width - WIDE) / 2.0, room.origin.y + room.size.height - 12.0));
        }
    }

    /// Asks, with a row for each app. An error when one does not fit: the person would allow what cannot be seen.
    fn ask(&mut self, apps: &[(String, String)], actions: bool) -> Result<(), String> {
        let (first, inside) = MainThreadMarker::new().zip(self.panel.contentView()).ok_or("macOS gave no window for the question")?;
        self.rows.drain(..).for_each(|r| r.removeFromSuperview());
        let high = HIGH + ROW * apps.len() as f64;
        for (line, text) in apps.iter().flat_map(|(name, id)| [if name.is_empty() { "?" } else { name }, id]).enumerate() {
            let row = NSTextField::labelWithString(&NSString::from_str(text), first);
            row.sizeToFit();
            if row.frame().size.width > WIDE - 28.0 {
                return Err("the name or id of an app is too long to be shown to the person".into());
            }
            row.setFrame(NSRect::new(NSPoint::new(14.0, high - 100.0 - line as f64 * (ROW / 2.0)), NSSize::new(WIDE - 28.0, 18.0)));
            inside.addSubview(&row);
            self.rows.push(row);
        }
        self.say(self.language.may(actions), true);
        self.place(high, None);
        self.panel.orderFrontRegardless();
        Ok(())
    }

    fn shown(&self) -> bool {
        !self.stop.isHidden() && self.panel.isVisible() && self.panel.occlusionState().contains(NSWindowOcclusionState::Visible)
    }
}

/// Whether nothing lies over this window, also nothing that lets clicks through. The places of windows are asked for,
/// not their titles, which would need a permission.
fn uncovered(window: u32) -> bool {
    // SAFETY: takes numbers; what comes back is ours.
    let Some(list) = Held::made(unsafe { CGWindowListCopyWindowInfo(FROM_THE_FRONT, window) }) else { return false };
    let number = |it: &Held, name: &str| it.field(name).and_then(|n| n.number()).unwrap_or(0.0);
    let (mut mine, mut above) = (None, Vec::new());
    for it in list.items(10_000) {
        let place = it.field("kCGWindowBounds").map_or(Rect::default(), |b| Rect { x: number(&b, "X"), y: number(&b, "Y"), width: number(&b, "Width"), height: number(&b, "Height") });
        let cursor = number(&it, "kCGWindowLayer") == CURSOR && system_draws(number(&it, "kCGWindowOwnerPID") as i32);
        if number(&it, "kCGWindowNumber") == f64::from(window) {
            mine = Some(place);
        } else if number(&it, "kCGWindowAlpha") > 0.0 && !cursor {
            above.push(place);
        }
    }
    mine.is_some_and(|mine| !covered(&mine, &above))
}

/// By its file, as any program can give itself a name.
fn system_draws(pid: i32) -> bool {
    path_of(pid).is_some_and(|p| p.starts_with("/System/Library/PrivateFrameworks/SkyLight.framework") && p.ends_with("WindowServer"))
}

/// What the rest of the program has of the window, on whatever thread.
#[derive(Clone)]
pub struct Panel(());

impl Panel {
    /// Does it on the first thread. None when that does not answer soon.
    fn there<T: Send + 'static>(act: impl Fn(&mut Window) -> T + Send + 'static) -> Option<T> {
        let (to, from) = channel();
        let block = RcBlock::new(move || {
            if let Some(done) = WINDOW.with_borrow_mut(|w| w.as_mut().map(&act)) {
                let _ = to.send(done);
            }
        });
        // SAFETY: what is in the block may go to another thread, as its type says.
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
        from.recv_timeout(SOON).ok()
    }

    /// Does something that macOS allows only on the first thread. None when that does not answer soon.
    pub fn first<T: Send + 'static>(&self, act: fn() -> T) -> Option<T> {
        Panel::there(move |_| act())
    }

    /// What it says, and on which screen. `shown` brings it to the front: only there it is seen whether it stays there.
    pub fn show(&self, app: String, over: Rect) {
        Panel::there(move |w| {
            w.say(&w.language.using(&app, w.watch.is_some()), false);
            w.place(HIGH, Some(over));
        });
    }

    /// Whether the person can see all of it. A first thread that does not answer could not take a click either. If
    /// another window came over it, it goes to the front once more.
    pub fn shown(&self) -> bool {
        let seen = || Panel::there(|w| w.shown().then(|| w.panel.windowNumber())).flatten().and_then(|n| u32::try_from(n).ok()).is_some_and(uncovered);
        seen() || {
            Panel::there(|w| (!w.stop.isHidden()).then(|| w.panel.orderFrontRegardless()));
            // One that goes over it again and again is back by then.
            std::thread::sleep(Duration::from_millis(50));
            seen()
        }
    }

    /// The person's answer; no answer is no.
    pub fn agree(&self, apps: Vec<(String, String)>, actions: bool) -> Result<bool, String> {
        let (to, from) = channel();
        let asked = Panel::there(move |w| {
            w.answer = Some(to.clone());
            w.ask(&apps, actions)
        });
        asked.ok_or("the window for the question does not answer")??;
        let yes = from.recv_timeout(QUESTION).unwrap_or(false);
        Panel::there(|w| w.answered(false));
        Ok(yes)
    }
}

/// Makes the window, starts the work on another thread, and serves the window until the program ends.
pub fn run(stop: Stop, language: Language, work: impl FnOnce(Panel) + Send + 'static) -> Result<(), String> {
    let first = MainThreadMarker::new().ok_or("not the first thread")?;
    let app = NSApplication::sharedApplication(first);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    WINDOW.set(Some(Window::new(stop, language, first).ok_or("macOS gave no window for Stop")?));
    std::thread::spawn(move || work(Panel(())));
    app.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_program_that_draws_the_screen_is_known_by_its_file() {
        let found = std::process::Command::new("/usr/bin/pgrep").args(["-x", "WindowServer"]).output().unwrap();
        // A computer without a screen has none.
        if let Ok(pid) = String::from_utf8_lossy(&found.stdout).trim().parse() {
            assert!(super::system_draws(pid));
        }
        assert!(!super::system_draws(std::process::id() as i32));
    }

    #[test]
    fn a_window_that_is_not_there_is_not_seen() {
        assert!(!super::uncovered(u32::MAX));
    }
}
