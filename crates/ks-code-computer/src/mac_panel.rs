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
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSEvent, NSEventMask, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField, NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSOperationQueue, NSPoint, NSRect, NSSize, NSString};

use crate::panel::{Language, MARK, Twice};
use crate::server::Stop;

/// The client waits two minutes for an answer of a tool.
const QUESTION: Duration = Duration::from_secs(100);
const SOON: Duration = Duration::from_secs(1);
const ESCAPE: u16 = 53;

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
}

struct Window {
    panel: Retained<NSPanel>,
    words: Retained<NSTextField>,
    stop: Retained<NSButton>,
    yes: Retained<NSButton>,
    no: Retained<NSButton>,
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

        #[unsafe(method(allow:))]
        fn allow(&self, _: Option<&AnyObject>) {
            WINDOW.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.answered(true)));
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
    /// Not shown yet.
    fn new(stopping: Stop, language: Language, first: MainThreadMarker) -> Option<Window> {
        let at = |x, y, width, height| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::NonactivatingPanel | NSWindowStyleMask::UtilityWindow;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(first), at(0.0, 0.0, 520.0, 96.0), style, NSBackingStoreType::Buffered, false);
        panel.setTitle(&NSString::from_str("Karya Computer"));
        panel.setLevel(NSStatusWindowLevel);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary);
        // SAFETY: it is held here, not by itself.
        unsafe { panel.setReleasedWhenClosed(false) };
        if let Some(screen) = NSScreen::mainScreen(first) {
            let room = screen.visibleFrame();
            panel.setFrameTopLeftPoint(NSPoint::new(room.origin.x + (room.size.width - 520.0) / 2.0, room.origin.y + room.size.height - 12.0));
        }
        // SAFETY: the plain start of an object.
        let buttons: Retained<Buttons> = unsafe { msg_send![Buttons::alloc(first), init] };
        // SAFETY: the target lives as long as the window, and has these methods.
        let button = |title: &str, act, place| unsafe {
            let it = NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(&buttons), Some(act), first);
            it.setFrame(place);
            it
        };
        let words = NSTextField::wrappingLabelWithString(&NSString::from_str(""), first);
        words.setFrame(at(14.0, 8.0, 350.0, 80.0));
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
        Some(Window { panel, words, stop, yes, no, _buttons: buttons, watch, stopping, twice: Twice::default(), language, answer: None })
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
    }

    fn shown(&self) -> bool {
        !self.stop.isHidden() && self.panel.isVisible() && self.panel.occlusionState().contains(NSWindowOcclusionState::Visible)
    }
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

    /// In the front, without taking the keyboard.
    pub fn show(&self, app: String) {
        Panel::there(move |w| {
            w.say(&w.language.using(&app, w.watch.is_some()), false);
            w.panel.orderFrontRegardless();
        });
    }

    /// Whether the person can see it. A first thread that does not answer could not take a click either.
    pub fn shown(&self) -> bool {
        Panel::there(|w| w.shown()).unwrap_or(false)
    }

    /// The person's answer; no answer is no.
    pub fn agree(&self, apps: String, actions: bool) -> bool {
        let (to, from) = channel();
        let asked = Panel::there(move |w| {
            w.answer = Some(to.clone());
            w.say(&w.language.may(&apps, actions), true);
            w.panel.orderFrontRegardless();
        });
        let yes = asked.is_some() && from.recv_timeout(QUESTION).unwrap_or(false);
        Panel::there(|w| w.answered(false));
        yes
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
