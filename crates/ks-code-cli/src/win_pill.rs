//! The tray icon of the live pill on Windows: the app's own icon, the counts as its tooltip, a click opens the
//! chat that waits longest (or runs), a right click shows the menu. A window of its own takes the messages; the
//! window's message loop, which is gpui's, delivers them on the same thread.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;

use crate::pill::{Entry, View};

type Handle = *mut c_void;
type WndProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
/// `WM_APP + 1`: what the tray sends.
const FROM_TRAY: u32 = 0x8001;
const WM_NULL: u32 = 0;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;
const MF_STRING: u32 = 0;
const MF_GRAYED: u32 = 1;
const MF_SEPARATOR: u32 = 0x800;
const TPM_RIGHTBUTTON: u32 = 2;
const TPM_RETURNCMD: u32 = 0x100;
const SW_RESTORE: i32 = 9;
const SW_SHOW: i32 = 5;

#[repr(C)]
struct WndClass {
    size: u32,
    style: u32,
    procedure: WndProc,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u16,
    class_name: *const u16,
    small_icon: Handle,
}

/// `NOTIFYICONDATAW`.
#[repr(C)]
struct IconData {
    size: u32,
    window: Handle,
    id: u32,
    flags: u32,
    message: u32,
    icon: Handle,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: Handle,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClass) -> u16;
    fn CreateWindowExW(ex_style: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, width: i32, height: i32, parent: Handle, menu: Handle, instance: Handle, param: *mut c_void) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, text: *const u16) -> i32;
    fn TrackPopupMenu(menu: Handle, flags: u32, x: i32, y: i32, reserved: i32, window: Handle, rect: *const c_void) -> i32;
    fn DestroyMenu(menu: Handle) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn EnumWindows(callback: unsafe extern "system" fn(Handle, isize) -> i32, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(window: Handle, process: *mut u32) -> u32;
    fn IsWindowVisible(window: Handle) -> i32;
    fn IsIconic(window: Handle) -> i32;
    fn ShowWindow(window: Handle, command: i32) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *const IconData) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetCurrentProcessId() -> u32;
}

#[derive(Default)]
struct State {
    window: usize,
    shown: bool,
    view: Option<View>,
    clicked: VecDeque<String>,
    /// Said by Explorer when it starts again and has forgotten every icon.
    taskbar_created: u32,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn icon_data(window: Handle, title: &str) -> IconData {
    // SAFETY: zero is a valid value of every field: numbers, arrays of numbers and handles.
    let mut data: IconData = unsafe { std::mem::zeroed() };
    data.size = std::mem::size_of::<IconData>() as u32;
    data.window = window;
    data.id = 1;
    data.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.message = FROM_TRAY;
    // SAFETY: the icon group 1 of this program (`build.rs`); shared, never to be destroyed.
    // MAKEINTRESOURCEW(1): Win32 integer resource ID, not a dereferenced pointer.
    data.icon = unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), std::ptr::without_provenance::<u16>(1)) };
    let tip = wide(&format!("Karya Code · {title}"));
    let n = tip.len().min(data.tip.len() - 1);
    data.tip[..n].copy_from_slice(&tip[..n]);
    data
}

fn make_window() -> Handle {
    let class = wide("KaryaCodeLivePill");
    // SAFETY: the texts live until the calls return; the procedure lives as long as the program.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let none = std::ptr::null_mut();
        let description = WndClass { size: std::mem::size_of::<WndClass>() as u32, style: 0, procedure, class_extra: 0, window_extra: 0, instance, icon: none, cursor: none, background: none, menu_name: std::ptr::null(), class_name: class.as_ptr(), small_icon: none };
        RegisterClassExW(&description);
        // Never shown. Not a message-only window: a menu needs one that can come to the front.
        CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null_mut())
    }
}

pub fn show(view: Option<&View>) {
    STATE.with_borrow_mut(|state| {
        state.view = view.cloned();
        if state.window == 0 {
            if view.is_none() {
                return;
            }
            state.window = make_window() as usize;
            // SAFETY: a NUL-terminated text that lives until the call returns.
            state.taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        }
        let window = state.window as Handle;
        if window.is_null() {
            return;
        }
        match view {
            Some(view) => {
                let tip = match view.quota.as_deref().filter(|q| !q.is_empty()) {
                    Some(q) => format!("{} · {q}", view.title),
                    None => view.title.clone(),
                };
                let data = icon_data(window, &tip);
                // SAFETY: `data` is complete and lives until the call returns.
                let done = state.shown && unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } != 0;
                // SAFETY: as above.
                state.shown = done || unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
            }
            None if state.shown => {
                let data = icon_data(window, "");
                // SAFETY: as above.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
                state.shown = false;
            }
            None => {}
        }
    });
}

pub fn take_clicked() -> Option<Option<String>> {
    STATE.with_borrow_mut(|state| state.clicked.pop_front()).map(|id| Some(id).filter(|id| !id.is_empty()))
}

/// Brings the app's window up while this program still may: right after the click.
unsafe extern "system" fn raise(window: Handle, own: isize) -> i32 {
    let mut process = 0;
    // SAFETY: a window that the system just named, and writable storage.
    unsafe {
        GetWindowThreadProcessId(window, &mut process);
        if process == GetCurrentProcessId() && window as isize != own && (IsIconic(window) != 0 || IsWindowVisible(window) != 0) {
            ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(window);
        }
    }
    1
}

fn choose(window: Handle, thread: String) {
    STATE.with_borrow_mut(|state| state.clicked.push_back(thread));
    // SAFETY: the callback runs during the call only.
    unsafe { EnumWindows(raise, window as isize) };
}

fn menu(window: Handle) {
    // A copy: the menu runs its own message loop, in which the pill may change.
    let Some(view) = STATE.with_borrow(|state| state.view.clone()) else { return };
    let mut threads = Vec::new();
    // SAFETY: the menu and the texts live until the calls return.
    let chosen = unsafe {
        let list = CreatePopupMenu();
        if list.is_null() {
            return;
        }
        for entry in &view.entries {
            match entry {
                Entry::Heading(label) | Entry::Status(label) => {
                    AppendMenuW(list, MF_GRAYED, 0, wide(&label.replace('&', "&&")).as_ptr())
                }
                Entry::Chat { thread, label } => {
                    threads.push(thread.clone());
                    // `&` would underline the next letter.
                    AppendMenuW(list, MF_STRING, threads.len(), wide(&label.replace('&', "&&")).as_ptr())
                }
                Entry::Line => AppendMenuW(list, MF_SEPARATOR, 0, std::ptr::null()),
            };
        }
        let mut at = Point { x: 0, y: 0 };
        GetCursorPos(&mut at);
        SetForegroundWindow(window);
        let chosen = TrackPopupMenu(list, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, window, std::ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(list);
        chosen
    };
    if let Some(thread) = usize::try_from(chosen).ok().and_then(|n| n.checked_sub(1)).and_then(|n| threads.get(n)) {
        choose(window, thread.clone());
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    if message == FROM_TRAY {
        match (lparam as u32) & 0xFFFF {
            WM_LBUTTONUP => {
                if let Some(front) = STATE.with_borrow(|state| state.view.as_ref().map(|v| v.front.clone())) {
                    choose(window, front);
                }
            }
            WM_RBUTTONUP => menu(window),
            _ => {}
        }
        return 0;
    }
    // `try_borrow`: a message can come while `show` is inside a call of the system.
    let again = STATE.with(|s| {
        s.try_borrow_mut().ok().and_then(|mut state| {
            (state.taskbar_created != 0 && message == state.taskbar_created).then(|| {
                state.shown = false;
                state.view.clone()
            })
        })
    });
    if let Some(view) = again {
        show(view.as_ref());
    }
    // SAFETY: the values that this procedure was given.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
