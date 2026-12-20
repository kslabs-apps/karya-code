//! The small window with Stop on Windows, on a thread of its own, so that it answers also while the rest works.

use std::cell::RefCell;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, GetSysColorBrush, HFONT, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, SystemParametersInfoForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::panel::{Language, MARK, Twice};
use crate::server::Stop;

/// The number of the button in its window.
const BUTTON: usize = 1;
/// The window's thread ends with this message.
const END: u32 = WM_APP;

struct Mine {
    stop: Stop,
    twice: Twice,
    label: HWND,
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
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: what Windows does with everything else.
        _ => return unsafe { DefWindowProcW(it, message, w, l) },
    }
    LRESULT(0)
}

unsafe extern "system" fn keys(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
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

    /// In the front, without taking the keyboard.
    pub fn show(&self, app: &str) {
        let (window, label) = (HWND(self.window as *mut _), HWND(self.label as *mut _));
        // SAFETY: windows of this program, whose thread answers.
        unsafe {
            let _ = SetWindowTextW(label, &HSTRING::from(self.language.using(app, true)));
            let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let _ = UpdateWindow(window);
        }
    }

    /// Whether the person can press Stop at this moment: the button is what a click at its place would meet.
    pub fn shown(&self) -> bool {
        let button = HWND(self.button as *mut _);
        let mut place = RECT::default();
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
            // SAFETY: plain calls; the place is there.
            && unsafe {
                IsWindowVisible(button).as_bool()
                    && GetWindowRect(button, &mut place).is_ok()
                    && WindowFromPoint(POINT { x: (place.left + place.right) / 2, y: (place.top + place.bottom) / 2 }) == button
            }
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
        let dpi = GetDpiForSystem();
        let scaled = |n: i32| n * dpi as i32 / 96;
        let (wide, high, edge) = (scaled(440), scaled(72), scaled(12));
        let mut room = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut room).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))?;
        let style = WS_POPUP | WS_BORDER;
        let it = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, name, w!("Karya"), style, (room.left + room.right - wide) / 2, room.top + edge, wide, high, None, None, Some(here), None)?;
        let inside = high - 2 * edge;
        let label = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_CHILD | WS_VISIBLE, edge, edge, wide - scaled(120) - 3 * edge, inside, Some(it), None, Some(here), None)?;
        let text = HSTRING::from(language.stop());
        let button = CreateWindowExW(WINDOW_EX_STYLE(0), w!("BUTTON"), &text, WS_CHILD | WS_VISIBLE, wide - scaled(120) - edge, edge, scaled(116), inside, Some(it), Some(HMENU(BUTTON as *mut _)), Some(here), None)?;
        let mut look = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, look.cbSize, Some((&raw mut look).cast()), 0, dpi)?;
        let font: HFONT = windows::Win32::Graphics::Gdi::CreateFontIndirectW(&look.lfMessageFont);
        for part in [label, button] {
            SendMessageW(part, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        MINE.set(Some(Mine { stop, twice: Twice::default(), label, language }));
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), Some(here), 0)?;
        let _ = made.send(Ok([it, label, button].map(|w| w.0 as isize)));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 && message.message != END {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        UnhookWindowsHookEx(hook)?;
        DestroyWindow(it)
    }
}
