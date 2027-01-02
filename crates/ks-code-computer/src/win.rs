//! Windows: reading through UI Automation, clicks and keys through it and `SendInput`. Places are in pixels of the
//! whole desktop. Windows asks the person for no permission, so what `policy.rs` and the window with Stop do is all
//! there is.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HWND, LPARAM, POINT, RECT, RPC_E_SERVERFAULT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, Interface, PWSTR};

use crate::desktop::{App, Button, Desktop, Element, Fault, Hit, Key, Need, Role, Tree, Value, Window};
use crate::keys::still_down;
use crate::panel::{Language, MARK};
use crate::picture::Rect;
use crate::policy;
use crate::server::Stop;
use crate::walk::{around, walk, with_value};
use crate::win_panel::Panel;

const ONE_ANSWER_MS: u32 = 1_000;
const ONE_WINDOW: Duration = Duration::from_secs(10);
/// The longest text that is taken over from an app, in UTF-16 units.
const LONGEST: i32 = 4_000;

fn fault(error: Error) -> Fault {
    match error.code() {
        code if code.0 as u32 == UIA_E_ELEMENTNOTAVAILABLE => Fault::Gone,
        code if code.0 as u32 == UIA_E_TIMEOUT || code == RPC_E_SERVERFAULT => Fault::System("the app does not answer".into()),
        code => Fault::System(format!("accessibility error {:#010x}", code.0)),
    }
}

// ---- Apps and windows ----

pub(crate) fn rect(r: RECT) -> Rect {
    Rect { x: r.left.into(), y: r.top.into(), width: (r.right - r.left).into(), height: (r.bottom - r.top).into() }
}

fn handle(window: u64) -> HWND {
    HWND(window as usize as *mut _)
}

/// The windows that a person sees, from the front.
pub(crate) fn visible() -> Vec<HWND> {
    unsafe extern "system" fn one(window: HWND, to: LPARAM) -> BOOL {
        // SAFETY: the list below, which lives as long as the call.
        unsafe { &mut *(to.0 as *mut Vec<HWND>) }.push(window);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: calls back only before it returns.
    let _ = unsafe { EnumWindows(Some(one), LPARAM(&raw mut all as isize)) };
    all.retain(|w| {
        let mut cloaked = 0u32;
        // SAFETY: windows that may be gone are refused by the system; the size is that of the place.
        unsafe { IsWindowVisible(*w).as_bool() && DwmGetWindowAttribute(*w, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok() && cloaked == 0 }
    });
    all
}

fn pid_of(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: the place for the number is there.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

/// Closes it when dropped.
struct Open(HANDLE);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: opened by whoever made this, and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The level of rights that Windows separates programs by. None when it does not say.
fn rights(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: the process is open; the token is closed by `Open`.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Open(token);
    let (mut to, mut long) = ([0u64; 16], 0);
    // SAFETY: the size is that of the place, which is aligned for what is put there; the parts of the level point
    // into the same place.
    unsafe {
        GetTokenInformation(token.0, TokenIntegrityLevel, Some(to.as_mut_ptr().cast()), size_of_val(&to) as u32, &mut long).ok()?;
        let level = (*to.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(level);
        Some(*GetSidSubAuthority(level, u32::from(count).checked_sub(1)?))
    }
}

/// Whether this program has more rights than a person's programs usually have.
pub fn elevated() -> bool {
    const HIGH: u32 = 0x3000;
    // SAFETY: always there, and not closed.
    rights(unsafe { GetCurrentProcess() }).is_none_or(|r| r >= HIGH)
}

fn app_of(pid: u32) -> Option<App> {
    // SAFETY: closed by `Open`.
    let process = Open(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let (mut to, mut long) = ([0u16; 4096], 4096);
    // SAFETY: the size is that of the place.
    unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(to.as_mut_ptr()), &mut long) }.ok()?;
    let id = String::from_utf16(&to[..long as usize]).ok()?;
    let name = std::path::Path::new(&id).file_stem()?.to_string_lossy().into_owned();
    // SAFETY: as above.
    let own = rights(unsafe { GetCurrentProcess() })?;
    Some(App { id, name, pid, elevated: rights(process.0).is_none_or(|r| r > own), browser: false })
}

fn title_of(window: HWND) -> String {
    let mut to = [0u16; 512];
    // SAFETY: the place is given with its size. For another program's window Windows answers itself.
    let long = unsafe { GetWindowTextW(window, &mut to) };
    String::from_utf16_lossy(&to[..long.max(0) as usize])
}

fn window_of(window: HWND, app: &App) -> Option<Window> {
    let mut place = RECT::default();
    // SAFETY: the place is there.
    unsafe { GetWindowRect(window, &mut place) }.ok()?;
    Some(Window { id: window.0 as usize as u64, title: title_of(window), app: app.clone(), place: rect(place) })
}

// ---- Elements ----

fn role_of(kind: UIA_CONTROLTYPE_ID) -> Role {
    #[allow(non_upper_case_globals)]
    match kind {
        UIA_WindowControlTypeId => Role::Window,
        UIA_GroupControlTypeId | UIA_PaneControlTypeId | UIA_ToolBarControlTypeId | UIA_TabControlTypeId | UIA_TitleBarControlTypeId | UIA_StatusBarControlTypeId => Role::Group,
        UIA_TextControlTypeId => Role::Text,
        UIA_ButtonControlTypeId | UIA_SplitButtonControlTypeId => Role::Button,
        UIA_CheckBoxControlTypeId | UIA_RadioButtonControlTypeId => Role::CheckBox,
        UIA_ComboBoxControlTypeId | UIA_SliderControlTypeId | UIA_SpinnerControlTypeId => Role::Choice,
        UIA_EditControlTypeId => Role::Field,
        UIA_DocumentControlTypeId => Role::Area,
        UIA_HyperlinkControlTypeId => Role::Link,
        UIA_ListControlTypeId | UIA_DataGridControlTypeId | UIA_TableControlTypeId | UIA_TreeControlTypeId => Role::List,
        UIA_ListItemControlTypeId | UIA_DataItemControlTypeId | UIA_TreeItemControlTypeId => Role::Row,
        UIA_MenuControlTypeId | UIA_MenuBarControlTypeId => Role::Menu,
        UIA_MenuItemControlTypeId => Role::MenuItem,
        UIA_TabItemControlTypeId => Role::Tab,
        UIA_ImageControlTypeId => Role::Image,
        _ => Role::Other,
    }
}

/// UI Automation, and what is asked of every element at once. The value is not among it: first it has to be known
/// what the element is.
struct Asker {
    ui: IUIAutomation,
    asked: IUIAutomationCacheRequest,
    all: IUIAutomationCondition,
    /// Everything that is there, also what apps mark as not worth reading.
    raw: IUIAutomationTreeWalker,
}

impl Asker {
    fn new() -> Result<Asker, Error> {
        // SAFETY: COM is started on this thread before anything else of it is used; nothing is passed that has to
        // outlive its call.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let ui: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let limits: IUIAutomation2 = ui.cast()?;
            limits.SetConnectionTimeout(ONE_ANSWER_MS)?;
            limits.SetTransactionTimeout(ONE_ANSWER_MS)?;
            // Setting the focus is asked for by itself, and looked at.
            limits.SetAutoSetFocus(false)?;
            let asked = ui.CreateCacheRequest()?;
            for property in [UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_IsPasswordPropertyId, UIA_IsEnabledPropertyId, UIA_BoundingRectanglePropertyId] {
                asked.AddProperty(property)?;
            }
            let all = ui.ControlViewCondition()?;
            let raw = ui.RawViewWalker()?;
            Ok(Asker { ui, asked, all, raw })
        }
    }

    /// What `it` was, as it was asked for with the cache. Its value is another question.
    fn element(&self, it: &IUIAutomationElement, number: u64, depth: usize) -> Result<Element, Fault> {
        // SAFETY: plain calls; what is not in the cache is an error.
        let (kind, label, open, enabled, place) = unsafe {
            (
                it.CachedControlType().map_err(fault)?,
                it.CachedName().map(|n| n.to_string()).unwrap_or_default(),
                // When it does not say, it may be one.
                it.CachedIsPassword().is_ok_and(|p| !p.as_bool()),
                it.CachedIsEnabled().is_ok_and(|e| e.as_bool()),
                it.CachedBoundingRectangle().unwrap_or_default(),
            )
        };
        let mut e = Element { handle: number, depth, role: role_of(kind), label, value: if open { Value::None } else { Value::Secret }, enabled, pressable: false, place: rect(place) };
        if policy::secret(&e) {
            e.value = Value::Secret;
        }
        Ok(e)
    }

    /// The element with its value, and what is in it. Nothing is asked of what is in a secure field.
    fn whole(&self, it: &IUIAutomationElement, number: u64, depth: usize, most: usize) -> Result<(Element, Vec<IUIAutomationElement>), Fault> {
        let mut e = self.element(it, number, depth)?;
        if e.value == Value::Secret {
            return Ok((e, Vec::new()));
        }
        let inside = self.inside(it, most)?;
        match e.role {
            // On or off, whatever is in it.
            Role::CheckBox => {
                // SAFETY: plain calls.
                let state = unsafe { it.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|t| t.CurrentToggleState()) };
                e.value = state.map_or(Value::None, |s| Value::Text(s.0.to_string()));
                Ok((e, inside))
            }
            // Where something is that is not read, nobody knows whether it is secret.
            Role::Field | Role::Area | Role::Choice if inside.is_empty() && self.holds(it) => Ok((e, inside)),
            Role::Field | Role::Area | Role::Choice => with_value(e, inside, || Ok(self.value(it))),
            _ => Ok((e, inside)),
        }
    }

    /// Whether anything is in it. When it does not say, something may be.
    fn holds(&self, it: &IUIAutomationElement) -> bool {
        // SAFETY: a plain call. Nothing there is an answer without an error code.
        !matches!(unsafe { self.raw.GetFirstChildElement(it) }, Err(e) if e.code().is_ok())
    }

    fn value(&self, it: &IUIAutomationElement) -> Option<String> {
        // SAFETY: plain calls.
        unsafe {
            if let Ok(text) = it.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
                return text.DocumentRange().and_then(|r| r.GetText(LONGEST)).ok().map(|t| t.to_string());
            }
            let value = it.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            value.CurrentValue().ok().map(|t| t.to_string().chars().take(LONGEST as usize).collect())
        }
    }

    fn inside(&self, it: &IUIAutomationElement, most: usize) -> Result<Vec<IUIAutomationElement>, Fault> {
        // SAFETY: plain calls; every place is inside the list.
        unsafe {
            let all = match it.FindAllBuildCache(TreeScope_Children, &self.all, &self.asked) {
                Ok(all) => all,
                // Some have none and say so in this way.
                Err(e) if e.code().is_ok() => return Ok(Vec::new()),
                Err(e) => return Err(fault(e)),
            };
            let count = all.Length().map_err(fault)?;
            Ok((0..count.min(most as i32)).filter_map(|n| all.GetElement(n).ok()).collect())
        }
    }
}

/// How the system itself presses it.
enum Press {
    Invoke(IUIAutomationInvokePattern),
    Toggle(IUIAutomationTogglePattern),
    Select(IUIAutomationSelectionItemPattern),
    Expand(IUIAutomationExpandCollapsePattern),
}

fn press_of(it: &IUIAutomationElement) -> Option<Press> {
    // SAFETY: plain calls.
    unsafe {
        let invoke = it.GetCurrentPatternAs(UIA_InvokePatternId).map(Press::Invoke);
        let toggle = invoke.or_else(|_| it.GetCurrentPatternAs(UIA_TogglePatternId).map(Press::Toggle));
        let select = toggle.or_else(|_| it.GetCurrentPatternAs(UIA_SelectionItemPatternId).map(Press::Select));
        select.or_else(|_| it.GetCurrentPatternAs(UIA_ExpandCollapsePatternId).map(Press::Expand)).ok()
    }
}

// ---- Keys and the mouse ----

fn send(all: &[INPUT]) -> Result<(), Fault> {
    // SAFETY: as many as are there, each of the size that is said.
    let give = |some: &[INPUT]| unsafe { SendInput(some, size_of::<INPUT>() as i32) } as usize;
    let sent = give(all);
    if sent == all.len() {
        return Ok(());
    }
    // A Ctrl that stays down would turn the person's next letters into commands.
    for _ in 0..20 {
        let up: Vec<INPUT> = still_down(all[..sent].iter().filter_map(part_of)).into_iter().map(released).collect();
        if up.is_empty() || give(&up) == up.len() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(Fault::System("Windows did not take the keys".into()))
}

/// A key, or one of the two buttons.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Key(VIRTUAL_KEY, u16, KEYBD_EVENT_FLAGS),
    Left,
    Right,
}

/// What goes down or comes up in it, and whether it comes up.
fn part_of(it: &INPUT) -> Option<(Part, bool)> {
    // SAFETY: the type says which of them is in it.
    unsafe {
        if it.r#type == INPUT_KEYBOARD {
            let key = it.Anonymous.ki;
            let up = key.dwFlags.contains(KEYEVENTF_KEYUP);
            return Some((Part::Key(key.wVk, key.wScan, KEYBD_EVENT_FLAGS(key.dwFlags.0 & !KEYEVENTF_KEYUP.0)), up));
        }
        match it.Anonymous.mi.dwFlags {
            MOUSEEVENTF_LEFTDOWN => Some((Part::Left, false)),
            MOUSEEVENTF_LEFTUP => Some((Part::Left, true)),
            MOUSEEVENTF_RIGHTDOWN => Some((Part::Right, false)),
            MOUSEEVENTF_RIGHTUP => Some((Part::Right, true)),
            _ => None,
        }
    }
}

fn released(part: Part) -> INPUT {
    match part {
        Part::Key(key, sign, flags) => stroke(key, sign, flags | KEYEVENTF_KEYUP),
        Part::Left => mouse(MOUSEEVENTF_LEFTUP, 0),
        Part::Right => mouse(MOUSEEVENTF_RIGHTUP, 0),
    }
}

fn stroke(key: VIRTUAL_KEY, sign: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, wScan: sign, dwFlags: flags, time: 0, dwExtraInfo: MARK } } }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK } } }
}

/// Keys that the person holds would change what ours mean.
fn free() -> Result<(), Fault> {
    let held = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON];
    // SAFETY: only looks.
    if held.iter().any(|k| unsafe { GetAsyncKeyState(k.0.into()) } < 0) { Err(Fault::System("the person is using the keyboard or the mouse".into())) } else { Ok(()) }
}

fn code(button: Button) -> VIRTUAL_KEY {
    match button {
        Button::Enter => VK_RETURN,
        Button::Tab => VK_TAB,
        Button::Escape => VK_ESCAPE,
        Button::Space => VK_SPACE,
        Button::Backspace => VK_BACK,
        Button::Delete => VK_DELETE,
        Button::Up => VK_UP,
        Button::Down => VK_DOWN,
        Button::Left => VK_LEFT,
        Button::Right => VK_RIGHT,
        Button::Home => VK_HOME,
        Button::End => VK_END,
        Button::PageUp => VK_PRIOR,
        Button::PageDown => VK_NEXT,
        // The number of a letter's key is the letter, whatever the keyboard's language.
        Button::Letter(c) => VIRTUAL_KEY(c.to_ascii_uppercase() as u16),
    }
}

/// Those that the arrow block has, not the number block.
fn flags(key: VIRTUAL_KEY) -> KEYBD_EVENT_FLAGS {
    if [VK_DELETE, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_PRIOR, VK_NEXT].contains(&key) { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) }
}

// ---- The desktop ----

pub struct Win {
    asker: Asker,
    /// The elements of the last window that was read; the first one has the handle `first`.
    elements: Vec<IUIAutomationElement>,
    first: u64,
    /// That window. Nothing is asked of another one.
    read: u64,
    panel: Option<Panel>,
    stop: Stop,
    language: Language,
}

impl Win {
    pub fn new(stop: Stop, language: Language) -> Result<Win, String> {
        // SAFETY: once, before anything asks for a place. An error says that it is set already.
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let asker = Asker::new().map_err(|e| format!("Windows gave no UI Automation: {e}"))?;
        Ok(Win { asker, elements: Vec::new(), first: 1, read: 0, panel: None, stop, language })
    }

    fn held(&self, handle: u64) -> Result<&IUIAutomationElement, Fault> {
        handle.checked_sub(self.first).and_then(|n| self.elements.get(usize::try_from(n).ok()?)).ok_or(Fault::Gone)
    }

    /// What `Hit` says of what is there.
    fn hit(&self, window: HWND, app: App, it: IUIAutomationElement) -> Result<Hit, Fault> {
        // SAFETY: plain calls.
        let same = |a: &IUIAutomationElement, b: &IUIAutomationElement| unsafe { self.asker.ui.CompareElements(a, b) }.is_ok_and(|s| s.as_bool());
        let known = |it: &IUIAutomationElement| self.elements.iter().position(|e| same(e, it)).map(|n| self.first + n as u64);
        let parent = |it: &IUIAutomationElement| match unsafe { self.asker.raw.GetParentElement(it) } {
            Ok(parent) => Ok(Some(parent)),
            // The desktop is in nothing, and says so in this way.
            Err(e) if e.code().is_ok() => Ok(None),
            Err(e) => Err(fault(e)),
        };
        let found = around(it, known, |it, number| self.now(it, number), parent)?;
        Ok(Hit { window: window.0 as usize as u64, app, element: Some(found.element), exact: found.exact, secret: found.secret })
    }

    fn now(&self, it: &IUIAutomationElement, number: u64) -> Result<Element, Fault> {
        // SAFETY: a plain call.
        let it = unsafe { it.BuildUpdatedCache(&self.asker.asked) }.map_err(fault)?;
        let mut e = self.asker.element(&it, number, 0)?;
        e.pressable = press_of(&it).is_some();
        Ok(e)
    }
}

impl Desktop for Win {
    fn ready(&mut self, need: Need) -> Result<(), Fault> {
        if need == Need::Picture { Err(Fault::Absent) } else { Ok(()) }
    }

    /// The program that asks has no permission that another one lacks.
    fn agree(&mut self, _: &[String], _: bool) -> Result<(), Fault> {
        Ok(())
    }

    /// An app is known by its place here.
    fn signer(&mut self, _: &App) -> Result<Option<String>, Fault> {
        Ok(None)
    }

    fn apps(&mut self) -> Result<Vec<App>, Fault> {
        let mut seen = HashSet::new();
        Ok(visible().into_iter().map(pid_of).filter(|pid| seen.insert(*pid)).filter_map(app_of).collect())
    }

    fn windows(&mut self, app: &App) -> Result<Vec<Window>, Fault> {
        Ok(visible().into_iter().filter(|w| pid_of(*w) == app.pid).filter_map(|w| window_of(w, app)).collect())
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree, Fault> {
        self.first += self.elements.len() as u64;
        self.elements.clear();
        self.read = window;
        // SAFETY: a window that is gone is an error.
        let top = unsafe { self.asker.ui.ElementFromHandleBuildCache(handle(window), &self.asker.asked) }.map_err(fault)?;
        let (found, whole) = walk(top, most, Instant::now() + ONE_WINDOW, |it, n, depth| {
            self.asker.whole(it, self.first + n as u64, depth, most)
        })?;
        let (held, elements) = found.into_iter().unzip();
        self.elements = held;
        Ok(Tree { elements, whole })
    }

    fn settle_snapshot(&mut self, window: u64) -> Option<crate::ui_settle::UiSnapshot> {
        // SAFETY: read-only UIA walk; does not touch `self.first`, `self.elements`, or `self.read`.
        let top = unsafe {
            self.asker
                .ui
                .ElementFromHandleBuildCache(handle(window), &self.asker.asked)
        }
        .ok()?;
        let (found, whole) = walk(
            top,
            256,
            Instant::now() + Duration::from_millis(200),
            |it, n, depth| self.asker.whole(it, n as u64, depth, 256),
        )
        .ok()?;
        let elements = found.into_iter().map(|(_, e)| e).collect();
        let tree = Tree { elements, whole };
        Some(crate::ui_settle::UiSnapshot::from_tree_hash(crate::server::tree_fingerprint(&tree)))
    }

    fn again(&mut self, handle: u64) -> Result<Element, Fault> {
        self.now(self.held(handle)?, handle)
    }

    fn at(&mut self, x: f64, y: f64) -> Result<Hit, Fault> {
        let point = POINT { x: x as i32, y: y as i32 };
        // SAFETY: plain calls; a window that is not there is an error further on.
        let window = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        let app = app_of(pid_of(window)).ok_or(Fault::Gone)?;
        let nothing = Hit { window: window.0 as usize as u64, app: app.clone(), element: None, exact: false, secret: false };
        if nothing.window != self.read {
            return Ok(nothing);
        }
        match unsafe { self.asker.ui.ElementFromPoint(point) } {
            Ok(it) => self.hit(window, app, it),
            Err(e) if e.code() == E_ACCESSDENIED => Err(Fault::System("what is there belongs to a program with more rights".into())),
            // It has nothing there, which is something else than no answer.
            Err(e) if e.code().is_ok() => Ok(nothing),
            Err(e) => Err(fault(e)),
        }
    }

    fn focused(&mut self) -> Result<Hit, Fault> {
        // SAFETY: plain calls.
        let window = unsafe { GetForegroundWindow() };
        let app = app_of(pid_of(window)).ok_or(Fault::Gone)?;
        if window.0 as usize as u64 != self.read {
            return Ok(Hit { window: window.0 as usize as u64, app, element: None, exact: false, secret: false });
        }
        let it = unsafe { self.asker.ui.GetFocusedElement() }.map_err(fault)?;
        self.hit(window, app, it)
    }

    fn show_stop(&mut self, window: &Window) -> Result<(), Fault> {
        if self.panel.is_none() {
            self.panel = Some(Panel::new(self.stop.clone(), self.language).map_err(Fault::System)?);
        }
        let panel = self.panel.as_ref().ok_or(Fault::Absent)?;
        panel.show(&window.app.name, handle(window.id));
        let until = Instant::now() + Duration::from_secs(2);
        while !panel.shown() {
            if Instant::now() > until {
                return Err(Fault::System("the window with Stop is covered".into()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn stop_shown(&mut self) -> bool {
        self.panel.as_ref().is_some_and(Panel::shown)
    }

    fn press(&mut self, handle: u64) -> Result<(), Fault> {
        // SAFETY: plain calls.
        let done = unsafe {
            match press_of(self.held(handle)?).ok_or(Fault::Gone)? {
                Press::Invoke(p) => p.Invoke(),
                Press::Toggle(p) => p.Toggle(),
                Press::Select(p) => p.Select(),
                Press::Expand(p) => match p.CurrentExpandCollapseState() {
                    Ok(state) if state == ExpandCollapseState_Expanded => p.Collapse(),
                    _ => p.Expand(),
                },
            }
        };
        done.map_err(fault)
    }

    fn click(&mut self, x: f64, y: f64) -> Result<(), Fault> {
        free()?;
        let mut before = POINT::default();
        // SAFETY: plain calls; the place is there.
        unsafe {
            let _ = GetCursorPos(&mut before);
            SetCursorPos(x as i32, y as i32).map_err(fault)?;
            // A person with the left hand has the buttons the other way round.
            let (down, up) = if GetSystemMetrics(SM_SWAPBUTTON) == 0 { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) } else { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) };
            let done = send(&[mouse(down, 0), mouse(up, 0)]);
            let _ = SetCursorPos(before.x, before.y);
            done
        }
    }

    fn focus(&mut self, handle: u64) -> Result<(), Fault> {
        let it = self.held(handle)?.clone();
        // SAFETY: plain calls. Whether it worked is looked at by the caller, before any key.
        unsafe {
            let walker = self.asker.ui.ControlViewWalker().map_err(fault)?;
            let mut window = HWND::default();
            let mut at = it.clone();
            for _ in 0..64 {
                if let Ok(found) = at.CurrentNativeWindowHandle()
                    && !found.is_invalid()
                {
                    window = GetAncestor(found, GA_ROOT);
                    break;
                }
                at = walker.GetParentElement(&at).map_err(|_| Fault::Gone)?;
            }
            if GetForegroundWindow() != window {
                // Windows lets only the program that had the last input bring a window forward.
                send(&[mouse(MOUSEEVENTF_MOVE, 0)])?;
                let _ = SetForegroundWindow(window);
            }
            it.SetFocus().map_err(fault)?;
        }
        let until = Instant::now() + Duration::from_secs(1);
        // The app takes a moment for it.
        while Instant::now() < until {
            if self.focused().is_ok_and(|h| h.element.is_some_and(|e| e.handle == handle)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), Fault> {
        free()?;
        let mut all = Vec::new();
        let mut room = [0; 2];
        for sign in text.chars() {
            if sign == '\n' {
                all.extend([stroke(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)), stroke(VK_RETURN, 0, KEYEVENTF_KEYUP)]);
            } else {
                all.extend(sign.encode_utf16(&mut room).iter().flat_map(|u| [stroke(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE), stroke(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]));
            }
        }
        send(&all)
    }

    fn key(&mut self, key: Key) -> Result<(), Fault> {
        free()?;
        let held: Vec<VIRTUAL_KEY> = [(key.primary, VK_CONTROL), (key.shift, VK_SHIFT)].into_iter().filter(|(on, _)| *on).map(|(_, k)| k).collect();
        let it = code(key.button);
        let down = held.iter().map(|k| stroke(*k, 0, KEYBD_EVENT_FLAGS(0)));
        let up = held.iter().rev().map(|k| stroke(*k, 0, KEYEVENTF_KEYUP));
        send(&down.chain([stroke(it, 0, flags(it)), stroke(it, 0, flags(it) | KEYEVENTF_KEYUP)]).chain(up).collect::<Vec<_>>())
    }

    fn scroll(&mut self, x: f64, y: f64, lines: i32) -> Result<(), Fault> {
        free()?;
        let (mut before, mut notch) = (POINT::default(), 3u32);
        // SAFETY: plain calls; the places are there and of the size that is meant.
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some((&raw mut notch).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            let _ = GetCursorPos(&mut before);
            SetCursorPos(x as i32, y as i32).map_err(fault)?;
            // One notch of the wheel is so many lines. The other way round, and at least a little.
            let notch = if (1..=100).contains(&notch) { notch as i32 } else { 3 };
            let done = send(&[mouse(MOUSEEVENTF_WHEEL, -lines * WHEEL_DELTA as i32 / notch)]);
            // The wheel goes to where the mouse is when the app hears of it.
            std::thread::sleep(Duration::from_millis(50));
            let _ = SetCursorPos(before.x, before.y);
            done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_program_is_known_by_its_path() {
        let me = app_of(std::process::id()).unwrap();
        assert_eq!(me.id.to_lowercase(), std::env::current_exe().unwrap().to_str().unwrap().to_lowercase());
        assert!(!me.elevated && app_of(0).is_none(), "nothing has more rights than itself");
    }
}
