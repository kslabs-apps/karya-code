//! The small window with Stop on Windows, on a thread of its own, so that it answers also while the rest works.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, CreateFontIndirectW, DeleteObject, GetMonitorInfoW, GetSysColorBrush, HFONT, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI, SystemParametersInfoForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::panel::{Language, MARK, Twice, covered};
use crate::picture::Rect;
use crate::server::Stop;
use crate::win::{rect, visible};

/// The number of the button in its window.
const BUTTON: usize = 1;
/// The window's thread ends with this message.
const END: u32 = WM_APP;
/// It goes to the screen whose number is given.
const PLACE: u32 = WM_APP + 1;
/// It watches the keys anew.
const WATCH: u32 = WM_APP + 2;
/// In a key that only asks whether the watch still hears. No keyboard has that key, and the watch keeps it.
const ASKS: usize = MARK + 1;
const NO_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// How often the watch heard such a key.
static HEARD: AtomicU32 = AtomicU32::new(0);

struct Mine {
    stop: Stop,
    twice: Twice,
    label: HWND,
    button: HWND,
    font: HFONT,
    watch: HHOOK,
    language: Language,
}

thread_local! {
    /// What the two functions below, which Windows calls on the window's thread, have to know.
    static MINE: RefCell<Option<Mine>> = const { RefCell::new(None) };
}

fn stop_now() {
    let label = MINE.with_borrow(|m| {
        m.as_ref().map(|m| {
            m.stop.now();
            (m.label, m.language)
        })
    });
    if let Some((label, language)) = label {
        // SAFETY: a window of this thread.
        let _ = unsafe { SetWindowTextW(label, &HSTRING::from(language.stopped())) };
    }
}

unsafe extern "system" fn window(it: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMAND if w.0 & 0xFFFF == BUTTON => stop_now(),
        // It is not closed by Alt+F4 or by another program: without it nothing may be done.
        WM_CLOSE => stop_now(),
        PLACE => place(it, HMONITOR(w.0 as *mut _)),
        WATCH => watch_anew(),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: what Windows does with everything else.
        _ => return unsafe { DefWindowProcW(it, message, w, l) },
    }
    LRESULT(0)
}

/// At the top of a screen, in its scale.
fn place(it: HWND, screen: HMONITOR) {
    let Some((label, button, old)) = MINE.with_borrow(|m| m.as_ref().map(|m| (m.label, m.button, m.font))) else { return };
    let mut about = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (96, 96);
    let mut look = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
    // SAFETY: windows of this thread; every place is there and of the size that is said. The old font is let go only
    // after both have the new one.
    unsafe {
        if !GetMonitorInfoW(screen, &mut about).as_bool() {
            return;
        }
        let _ = GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        let (room, scaled) = (about.rcWork, |n: i32| n * dpi as i32 / 96);
        let (wide, high, edge, stop) = (scaled(440), scaled(72), scaled(12), scaled(116));
        let quiet = SWP_NOACTIVATE | SWP_NOZORDER;
        let _ = SetWindowPos(it, None, (room.left + room.right - wide) / 2, room.top + edge, wide, high, quiet);
        let _ = SetWindowPos(label, None, edge, edge, wide - stop - 4 * edge, high - 2 * edge, quiet);
        let _ = SetWindowPos(button, None, wide - stop - 2 * edge, edge, stop, high - 2 * edge, quiet);
        if SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, look.cbSize, Some((&raw mut look).cast()), 0, dpi).is_ok() {
            let font = CreateFontIndirectW(&look.lfMessageFont);
            for part in [label, button] {
                SendMessageW(part, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
            let _ = DeleteObject(old.into());
            MINE.with_borrow_mut(|m| m.iter_mut().for_each(|m| m.font = font));
        }
    }
}

/// Windows takes a watch away that once answered too late, and tells nobody.
fn watch_anew() {
    let Some(old) = MINE.with_borrow(|m| m.as_ref().map(|m| m.watch)) else { return };
    // SAFETY: both belong to this thread. The old one may be gone already.
    unsafe {
        let _ = UnhookWindowsHookEx(old);
        let new = GetModuleHandleW(None).and_then(|here| SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), Some(here.into()), 0));
        MINE.with_borrow_mut(|m| m.iter_mut().for_each(|m| m.watch = new.clone().unwrap_or_default()));
    }
}

unsafe extern "system" fn keys(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: for this code Windows gives such a description.
    if code == HC_ACTION as i32 && unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) }.dwExtraInfo == ASKS {
        HEARD.fetch_add(1, Ordering::SeqCst);
        return LRESULT(1);
    }
    if code == HC_ACTION as i32 && matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        // SAFETY: for this code Windows gives such a description.
        let key = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        let twice = key.dwExtraInfo != MARK && MINE.with_borrow_mut(|m| m.as_mut().is_some_and(|m| m.twice.pressed(key.vkCode == u32::from(VK_ESCAPE.0), Instant::now())));
        if twice {
            stop_now();
        }
    }
    // SAFETY: the key goes on to whoever else wants it.
    unsafe { CallNextHookEx(None, code, w, l) }
}

pub struct Panel {
    window: isize,
    label: isize,
    button: isize,
    thread: Option<JoinHandle<()>>,
    language: Language,
}

impl Panel {
    pub fn new(stop: Stop, language: Language) -> Result<Panel, String> {
        let (made, waits) = channel();
        let thread = std::thread::spawn(move || {
            if let Err(e) = run(stop, language, &made) {
                let _ = made.send(Err(format!("the window with Stop could not be made: {e}")));
            }
        });
        let [window, label, button] = waits.recv_timeout(Duration::from_secs(5)).map_err(|_| "the window with Stop could not be made")??;
        Ok(Panel { window, label, button, thread: Some(thread), language })
    }

    /// What it says, and on which screen. `shown` brings it to the front: only there it is seen whether it stays there.
    pub fn show(&self, app: &str, over: HWND) {
        // SAFETY: only looks.
        self.tell(PLACE, unsafe { MonitorFromWindow(over, MONITOR_DEFAULTTONEAREST) }.0 as usize);
        let hears = self.hears();
        // SAFETY: windows of this program, whose thread answers.
        unsafe {
            let _ = SetWindowTextW(HWND(self.label as *mut _), &HSTRING::from(self.language.using(app, hears)));
            let _ = UpdateWindow(HWND(self.window as *mut _));
        }
    }

    fn front(&self) {
        // SAFETY: a window of this program.
        let _ = unsafe { SetWindowPos(HWND(self.window as *mut _), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
    }

    /// To the window's thread, which may not answer for ever.
    fn tell(&self, message: u32, what: usize) {
        // SAFETY: a window of this program; nothing is passed that has to live.
        unsafe { SendMessageTimeoutW(HWND(self.window as *mut _), message, WPARAM(what), LPARAM(0), SMTO_ABORTIFHUNG, 500, None) };
    }

    /// Whether Esc is heard at this moment. If not, the watch is set up once more.
    fn hears(&self) -> bool {
        let asks = || {
            let before = HEARD.load(Ordering::SeqCst);
            let key = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: NO_KEY, dwFlags: KEYEVENTF_KEYUP, dwExtraInfo: ASKS, ..Default::default() } } };
            // SAFETY: one, of the size that is said.
            unsafe { SendInput(&[key], size_of::<INPUT>() as i32) };
            let until = Instant::now() + Duration::from_millis(200);
            while HEARD.load(Ordering::SeqCst) == before {
                if Instant::now() > until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            true
        };
        asks() || {
            self.tell(WATCH, 0);
            asks()
        }
    }

    /// Whether the person sees all of it and can press Stop at this moment. If another window came over it, it goes to
    /// the front once more. If Esc is heard no more, the window no longer says that it is.
    pub fn shown(&self) -> bool {
        if !self.seen() {
            self.front();
            // One that goes over it again and again is back by then.
            std::thread::sleep(Duration::from_millis(50));
            if !self.seen() {
                return false;
            }
        }
        if !self.hears() {
            // SAFETY: a window of this program.
            let _ = unsafe { SetWindowTextW(HWND(self.label as *mut _), &HSTRING::from(self.language.only_the_button())) };
        }
        true
    }

    fn seen(&self) -> bool {
        let (window, button) = (HWND(self.window as *mut _), HWND(self.button as *mut _));
        if self.thread.as_ref().is_none_or(|t| t.is_finished()) {
            return false;
        }
        let place = |it: HWND| {
            let mut place = RECT::default();
            // SAFETY: the place is there.
            unsafe { GetWindowRect(it, &mut place) }.is_ok().then_some(place)
        };
        let Some((all, stop)) = place(window).zip(place(button)) else { return false };
        // What a click meets: in the middle and near each corner. This also finds what the list of windows leaves out.
        let meets = |x: i32, y: i32| unsafe { WindowFromPoint(POINT { x, y }) } == button;
        let (left, right, top, bottom) = (stop.left + 4, stop.right - 5, stop.top + 4, stop.bottom - 5);
        // What a click goes through, and the eye does not.
        let list = visible();
        let Some(at) = list.iter().position(|w| *w == window) else { return false };
        let above: Vec<Rect> = list[..at].iter().filter(|w| !unsafe { IsIconic(**w) }.as_bool()).filter_map(|w| place(*w)).map(rect).collect();
        unsafe { IsWindowVisible(button) }.as_bool() && [(left, top), (right, top), (left, bottom), (right, bottom), ((left + right) / 2, (top + bottom) / 2)].iter().all(|(x, y)| meets(*x, *y)) && !covered(&rect(all), &above)
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: a window of this program; its thread ends with the message.
        let _ = unsafe { PostMessageW(Some(HWND(self.window as *mut _)), END, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(stop: Stop, language: Language, made: &Sender<Result<[isize; 3], String>>) -> windows::core::Result<()> {
    // SAFETY: windows, hook and messages all belong to this thread, and what is passed lives longer than its call.
    unsafe {
        let here: HINSTANCE = GetModuleHandleW(None)?.into();
        let name = w!("KaryaComputerStop");
        let class = WNDCLASSW { lpfnWndProc: Some(window), hInstance: here, lpszClassName: name, hbrBackground: GetSysColorBrush(COLOR_WINDOW), hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
        RegisterClassW(&class);
        let it = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, name, w!("Karya"), WS_POPUP | WS_BORDER, 0, 0, 0, 0, None, None, Some(here), None)?;
        let inside = WS_CHILD | WS_VISIBLE;
        let label = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), inside, 0, 0, 0, 0, Some(it), None, Some(here), None)?;
        let button = CreateWindowExW(WINDOW_EX_STYLE(0), w!("BUTTON"), &HSTRING::from(language.stop()), inside, 0, 0, 0, 0, Some(it), Some(HMENU(BUTTON as *mut _)), Some(here), None)?;
        let watch = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), Some(here), 0)?;
        MINE.set(Some(Mine { stop, twice: Twice::default(), label, button, font: HFONT::default(), watch, language }));
        let _ = made.send(Ok([it, label, button].map(|w| w.0 as isize)));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 && message.message != END {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if let Some(mine) = MINE.take() {
            let _ = UnhookWindowsHookEx(mine.watch);
        }
        DestroyWindow(it)
    }
}
