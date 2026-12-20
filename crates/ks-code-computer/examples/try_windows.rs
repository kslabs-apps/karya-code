//! A test on a real Windows desktop, never shipped (`specs/karya-computer.md`, "Tests"). It opens small windows of
//! its own, and lets the real `karya-computer.exe` beside it read and operate them. It touches no other window.
//! With `admin` it also waits for a window "KaryaAdmin" of an `admin.exe`, a copy of this program that somebody started
//! with administrator rights (`admin.exe window KaryaAdmin`), which has to be refused.
//! It needs the desktop of a signed-in person, and takes keyboard and mouse for about ten seconds.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("overlay") => there::overlay(),
        Some("window") => there::window(&args[1], args.get(2).is_some_and(|a| a == "stretched")),
        first => there::drive(first == Some("admin")),
    }
}

#[cfg(windows)]
mod there {
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE, GetDpiForSystem, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, w};

    const COUNT: usize = 10;
    const STATUS: i32 = 11;
    const TITLE: i32 = 12;
    const TEXT: i32 = 13;
    const LIST: i32 = 14;
    const CAME: i32 = 17;
    /// The next time that the text has the keyboard, a password field comes into it and takes it. With 0 it goes again.
    const ARM: u32 = WM_APP;
    const SECRET: &str = "sesame4711";

    static ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    unsafe extern "system" fn act(it: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            match message {
                WM_COMMAND if w.0 == COUNT => {
                    let status = GetDlgItem(Some(it), STATUS).unwrap();
                    let n: u32 = text_of(status).rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
                    let _ = SetWindowTextW(status, &HSTRING::from(format!("pressed {}", n + 1)));
                }
                ARM if w.0 == 1 => ARMED.store(true, std::sync::atomic::Ordering::SeqCst),
                ARM => {
                    if let Ok(field) = GetDlgItem(GetDlgItem(Some(it), TEXT).ok(), CAME) {
                        let _ = DestroyWindow(field);
                    }
                }
                WM_COMMAND if w.0 == (EN_SETFOCUS as usize) << 16 | TEXT as usize && ARMED.swap(false, std::sync::atomic::Ordering::SeqCst) => {
                    let text = GetDlgItem(Some(it), TEXT).unwrap();
                    let style = WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_PASSWORD as u32);
                    let field = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), style, 10, 10, 200, 26, Some(text), Some(HMENU(CAME as usize as *mut _)), None, None).unwrap();
                    let _ = SetFocus(Some(field));
                }
                WM_DESTROY => PostQuitMessage(0),
                _ => return DefWindowProcW(it, message, w, l),
            }
        }
        LRESULT(0)
    }

    /// `stretched`: as an old program that knows nothing of scales, and that Windows stretches on its own.
    pub fn window(title: &str, stretched: bool) {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(if stretched { DPI_AWARENESS_CONTEXT_UNAWARE } else { DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 });
            let class = WNDCLASSW { lpfnWndProc: Some(act), lpszClassName: w!("KaryaTry"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap(), ..Default::default() };
            RegisterClassW(&class);
            let it = CreateWindowExW(WINDOW_EX_STYLE(0), w!("KaryaTry"), &HSTRING::from(title), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 250, 700, 600, None, None, None, None).unwrap();
            let part = |kind: PCWSTR, text: &str, style: u32, y: i32, high: i32, id: usize| CreateWindowExW(WINDOW_EX_STYLE(0), kind, &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), 20, y, 600, high, Some(it), Some(HMENU(id as *mut _)), None, None).unwrap();
            let tab = WS_TABSTOP.0 | WS_BORDER.0;
            part(w!("STATIC"), "Title", 0, 10, 24, 1);
            part(w!("EDIT"), "Milk", tab | ES_AUTOHSCROLL as u32, 36, 30, TITLE as usize);
            part(w!("STATIC"), "Lock", 0, 72, 24, 2);
            part(w!("EDIT"), SECRET, tab | ES_PASSWORD as u32, 98, 30, 15);
            part(w!("STATIC"), "Text", 0, 134, 24, 3);
            part(w!("EDIT"), "", tab | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32, 160, 90, TEXT as usize);
            part(w!("BUTTON"), "Count", WS_TABSTOP.0, 260, 36, COUNT);
            part(w!("BUTTON"), "दूध", WS_TABSTOP.0 | WS_DISABLED.0, 300, 36, 16);
            part(w!("STATIC"), "pressed 0", 0, 342, 24, STATUS as usize);
            let list = part(w!("LISTBOX"), "", tab | WS_VSCROLL.0, 370, 150, LIST as usize);
            for n in 0..200 {
                let row = HSTRING::from(format!("row {n}"));
                SendMessageW(list, LB_ADDSTRING, None, Some(LPARAM(row.as_ptr() as isize)));
            }
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// Over the window with Stop, seen by the eye only: clicks go through it. It comes to the front again and again.
    pub fn overlay() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let class = WNDCLASSW { lpfnWndProc: Some(act), lpszClassName: w!("KaryaOverlay"), ..Default::default() };
            RegisterClassW(&class);
            let mut place = RECT::default();
            GetWindowRect(find(w!("KaryaComputerStop"), PCWSTR::null()), &mut place).unwrap();
            let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let it = CreateWindowExW(style, w!("KaryaOverlay"), w!(""), WS_POPUP, place.left, place.top, place.right - place.left, place.bottom - place.top, None, None, None, None).unwrap();
            SetLayeredWindowAttributes(it, Default::default(), 255, LWA_ALPHA).unwrap();
            // Ends by itself too, should the test be killed.
            let until = Instant::now() + Duration::from_secs(30);
            let mut message = MSG::default();
            while Instant::now() < until {
                let _ = SetWindowPos(it, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Also from another program's window, which `GetWindowTextW` does not give for what is in it.
    fn text_of(it: HWND) -> String {
        let mut to = vec![0u16; 8_000];
        let long = unsafe { SendMessageW(it, WM_GETTEXT, Some(WPARAM(to.len())), Some(LPARAM(to.as_mut_ptr() as isize))) };
        String::from_utf16_lossy(&to[..long.0 as usize])
    }

    struct Ended(Child);

    impl Drop for Ended {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Session {
        _program: Ended,
        to: ChildStdin,
        from: BufReader<ChildStdout>,
        app: String,
        window: u64,
    }

    impl Session {
        fn new(program: &Path, grant: &Path, log: &Path) -> Session {
            let mut child = Command::new(program).arg("--target-app").arg(grant).args(["--allow-actions", "--log"]).arg(log).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let (to, from) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
            Session { _program: Ended(child), to, from, app: grant.file_stem().unwrap().to_str().unwrap().to_owned(), window: 0 }
        }

        fn call(&mut self, tool: &str, input: Value) -> (bool, String) {
            writeln!(self.to, "{}", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": input } })).unwrap();
            let mut line = String::new();
            self.from.read_line(&mut line).unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap_or_default();
            (answer["result"]["isError"] == false, answer["result"]["content"][0]["text"].as_str().unwrap_or(&line).to_owned())
        }

        /// Takes the window with this title, as it stands in the list.
        fn take(&mut self, title: &str) -> String {
            let said = self.call("list_windows", json!({})).1;
            self.window = said.lines().find(|l| l.contains(title)).and_then(|l| l.split(' ').next()?.parse().ok()).unwrap_or(0);
            said
        }

        fn read(&mut self) -> String {
            self.call("read_window", json!({ "window": self.window })).1
        }

        /// On the element of this kind with this label, after a fresh reading.
        fn on(&mut self, tool: &str, role: &str, label: &str, more: Value) -> (bool, String) {
            let text = self.read();
            let line = text.lines().map(str::trim).find(|l| l.contains(&format!(" {role} \"{label}\"")));
            let Some((line, element)) = line.and_then(|l| Some((l, l.split(' ').next()?))) else { return (false, format!("no {role} {label} in: {text}")) };
            let mut input = json!({ "app": self.app, "window": self.window, "element": element, "label": label });
            let after = line.split_once(&format!(" {role} \"{label}\"")).unwrap().1;
            if let Some((_, number)) = after.split_once(" which ") {
                input["which"] = json!(number.split(' ').take(3).collect::<Vec<_>>().join(" "));
            }
            if let Some((_, row)) = after.split_once(" where \"") {
                input["where"] = json!(row.rsplit_once('"').unwrap().0);
            }
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            self.call(tool, input)
        }
    }

    fn find(class: PCWSTR, title: PCWSTR) -> HWND {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match unsafe { FindWindowW(class, title) } {
                Ok(it) => return it,
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => panic!("a window did not come: {e}"),
            }
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }

    /// How long nobody touched the keyboard or the mouse.
    fn idle() -> Duration {
        let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        let now = unsafe { GetTickCount() };
        if unsafe { GetLastInputInfo(&mut last) }.as_bool() { Duration::from_millis(u64::from(now.wrapping_sub(last.dwTime))) } else { Duration::ZERO }
    }

    /// As a person: without the mark that the program puts into its own keys.
    fn press(key: VIRTUAL_KEY) {
        let one = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() } } };
        unsafe { SendInput(&[one(KEYBD_EVENT_FLAGS(0)), one(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
    }

    /// The part of that window that has the keyboard.
    fn keyboard_in(window: HWND) -> HWND {
        let mut it = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(window, None), &mut it) }.unwrap();
        it.hwndFocus
    }

    pub fn drive(admin: bool) {
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let until = Instant::now() + Duration::from_secs(40);
        while idle() < Duration::from_secs(20) {
            if Instant::now() > until {
                println!("FAIL somebody is using this computer, so nothing was done");
                std::process::exit(3);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        println!("INFO nobody touched this computer for {:?}", idle());
        let me = std::env::current_exe().unwrap();
        let folder = me.parent().unwrap();
        let (program, other, log) = (folder.join("karya-computer.exe"), folder.join("other.exe"), folder.join("try.log"));
        let _ = std::fs::remove_file(&log);
        std::fs::copy(&me, &other).unwrap();
        let mut bad = 0;
        let mut check = |what: &str, good: bool, said: &str| {
            bad += usize::from(!good);
            println!("{} {what}{}", if good { "PASS" } else { "FAIL" }, if good { String::new() } else { format!(": {}", said.replace('\n', " | ")) });
        };

        let second = Ended(Command::new(&other).args(["window", "Private other"]).spawn().unwrap());
        let covering = find(w!("KaryaTry"), w!("Private other"));
        let _ = unsafe { SetWindowPos(covering, None, 1_000, 250, 300, 300, SWP_NOZORDER | SWP_NOACTIVATE) };
        let first = Ended(Command::new(&me).args(["window", "Karya try"]).spawn().unwrap());
        let mine = find(w!("KaryaTry"), w!("Karya try"));
        let part = |id| unsafe { GetDlgItem(Some(mine), id) }.unwrap();
        let mut s = Session::new(&program, &me, &log);

        let (good, said) = s.call("list_windows", json!({}));
        check("the granted window is listed and the other one is not", good && said.contains("\"Karya try\"") && !said.contains("Private") && !said.contains("other.exe"), &said);
        s.window = said.lines().find(|l| l.contains("Karya try")).and_then(|l| l.split(' ').next()?.parse().ok()).unwrap_or(0);
        let start = Instant::now();
        let said = s.read();
        println!("INFO reading took {:?}", start.elapsed());
        check("labels, values and Hindi are read", said.contains("field \"Title\" = \"Milk\"") && said.contains("button \"Count\"") && said.contains("button \"दूध\" (off)") && said.contains("row 1"), &said);
        check("the secure field has no value", said.contains("field \"Lock\" (secret") && !said.contains(SECRET), &said);

        let (good, said) = s.on("click", "button", "Count", json!({}));
        std::thread::sleep(Duration::from_millis(200));
        check("a button is pressed", good && text_of(part(STATUS)) == "pressed 1", &said);
        let panel = find(w!("KaryaComputerStop"), PCWSTR::null());
        let mut place = RECT::default();
        unsafe { GetWindowRect(panel, &mut place) }.unwrap();
        check("the window with Stop is there and has not the keyboard", unsafe { IsWindowVisible(panel).as_bool() && GetForegroundWindow() != panel }, &format!("{place:?}"));
        let (good, said) = s.on("click", "button", "दूध", json!({}));
        check("what is off is not pressed", !good && said.contains("off"), &said);

        let (good, said) = s.on("click", "field", "Title", json!({}));
        check("the mouse clicks into a field", good, &said);
        for key in ["end", "shift+home"] {
            let (good, said) = s.on("press_key", "field", "Title", json!({ "key": key }));
            check(&format!("{key} is pressed"), good, &said);
        }
        let (good, said) = s.on("type_text", "field", "Title", json!({ "text": "दूध, bread & 🥛" }));
        std::thread::sleep(Duration::from_millis(200));
        check("Hindi and more is typed over it", good && text_of(part(TITLE)) == "दूध, bread & 🥛", &format!("{said} {}", text_of(part(TITLE))));
        let (good, said) = s.on("press_key", "field", "Title", json!({ "key": "backspace" }));
        std::thread::sleep(Duration::from_millis(200));
        check("a key is pressed", good && text_of(part(TITLE)).starts_with("दूध, bread & ") && !text_of(part(TITLE)).contains('🥛'), &format!("{said} {}", text_of(part(TITLE))));
        for (tool, more) in [("type_text", json!({ "text": "x" })), ("click", json!({})), ("press_key", json!({ "key": "enter" }))] {
            let (good, said) = s.on(tool, "field", "Lock", more);
            check(&format!("the secure field refuses {tool}"), !good && said.contains("password field"), &said);
        }
        let before = unsafe { SendMessageW(part(LIST), LB_GETTOPINDEX, None, None).0 };
        let rows = s.read();
        let row = rows.lines().map(str::trim).find(|l| l.contains(" row \"row 2\"")).map(|_| "row 2").unwrap_or("row 0");
        let (good, said) = s.on("scroll", "row", row, json!({ "lines": 9 }));
        std::thread::sleep(Duration::from_millis(400));
        let after = unsafe { SendMessageW(part(LIST), LB_GETTOPINDEX, None, None).0 };
        check("a list is scrolled", good && after > before, &format!("{said} {before} {after}"));

        // The other program over the field.
        let mut field = RECT::default();
        unsafe { GetWindowRect(part(TITLE), &mut field) }.unwrap();
        let _ = unsafe { SetWindowPos(covering, Some(HWND_TOPMOST), field.left, field.top - 60, 700, 200, SWP_NOACTIVATE) };
        std::thread::sleep(Duration::from_millis(300));
        let (good, said) = s.on("click", "field", "Title", json!({}));
        check("a window over it gets no click", !good && said.contains("Another window"), &said);
        // And over the window with Stop, which has to come to the front again.
        let _ = unsafe { SetWindowPos(covering, Some(HWND_TOPMOST), place.left, place.top, 700, 200, SWP_NOACTIVATE) };
        std::thread::sleep(Duration::from_millis(300));
        let (good, said) = s.on("click", "button", "Count", json!({}));
        let over = unsafe { WindowFromPoint(windows::Win32::Foundation::POINT { x: place.right - 40, y: (place.top + place.bottom) / 2 }) };
        check("Stop comes back to the front before anything is done", good && unsafe { GetAncestor(over, GA_ROOT) } == panel, &said);
        let _ = unsafe { SetWindowPos(covering, Some(HWND_NOTOPMOST), 1_000, 250, 300, 300, SWP_NOACTIVATE) };

        // One that the eye sees and a click does not meet.
        let overlay = Ended(Command::new(&me).arg("overlay").spawn().unwrap());
        find(w!("KaryaOverlay"), PCWSTR::null());
        std::thread::sleep(Duration::from_millis(300));
        let count = text_of(part(STATUS));
        // More than once, as it and the window with Stop take turns at the front.
        for _ in 0..5 {
            let (good, said) = s.on("click", "button", "Count", json!({}));
            check("nothing is done while something lies over Stop, also when clicks go through it", !good && said.contains("Stop control") && text_of(part(STATUS)) == count, &said);
        }
        drop(overlay);
        std::thread::sleep(Duration::from_millis(300));
        let (good, said) = s.on("click", "button", "Count", json!({}));
        check("it works again when that is gone", good, &said);

        // A password field that comes into the text after it was read, and takes the keyboard.
        s.on("press_key", "field", "Title", json!({ "key": "end" }));
        unsafe { SendMessageW(mine, ARM, Some(WPARAM(1)), None) };
        let (good, said) = s.on("type_text", "text area", "Text", json!({ "text": "x" }));
        std::thread::sleep(Duration::from_millis(200));
        let came = unsafe { GetDlgItem(Some(part(TEXT)), CAME) }.unwrap_or_default();
        check("a password field that came gets no key", !good && said.contains("password field") && !came.is_invalid() && text_of(came).is_empty() && text_of(part(TEXT)).is_empty(), &said);
        // What holds a secure field may have its text in its own.
        let whole = HSTRING::from(format!("all {SECRET}"));
        unsafe { SendMessageW(part(TEXT), WM_SETTEXT, None, Some(LPARAM(whole.as_ptr() as isize))) };
        let said = s.read();
        check("what has a secure field in it has no value", said.contains("text area \"Text\"") && !said.contains(SECRET), &said);
        unsafe {
            SendMessageW(mine, ARM, Some(WPARAM(0)), None);
            SendMessageW(part(TEXT), WM_SETTEXT, None, Some(LPARAM(w!("").as_ptr() as isize)));
        }
        println!("INFO the window with Stop says: {}", text_of(unsafe { FindWindowExW(Some(panel), None, w!("STATIC"), PCWSTR::null()) }.unwrap()));

        for _ in 0..2 {
            s.on("press_key", "button", "Count", json!({ "key": "escape" }));
        }
        check("its own Esc does not count", s.call("list_windows", json!({})).0, "stopped");

        for way in ["Esc twice", "the button"] {
            let target = part(TEXT).0 as isize;
            let panel = panel_button();
            let person = std::thread::spawn(move || {
                let text = HWND(target as *mut _);
                let long = || unsafe { SendMessageW(text, WM_GETTEXTLENGTH, None, None).0 };
                let begin = long();
                let until = Instant::now() + Duration::from_secs(10);
                while long() < begin + 100 && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(1));
                }
                if way == "the button" {
                    // What a click of the mouse on it does, without taking the mouse from the typing.
                    let _ = unsafe { PostMessageW(Some(HWND(panel as *mut _)), BM_CLICK, WPARAM(0), LPARAM(0)) };
                } else {
                    press(VK_ESCAPE);
                    press(VK_ESCAPE);
                }
                let (start, mut last, mut at) = (Instant::now(), long(), Duration::ZERO);
                while start.elapsed() < Duration::from_millis(1_500) {
                    if long() != last {
                        (last, at) = (long(), start.elapsed());
                    }
                }
                (last - begin, at)
            });
            let (good, said) = s.on("type_text", "text area", "Text", json!({ "text": "x\n".repeat(1_000) }));
            let (count, took) = person.join().unwrap();
            println!("INFO {way}: {count} of 2000 signs, the last one {took:?} after it");
            check(&format!("{way} stops the typing"), !good && said.contains("stopped") && count < 2_000, &said);
            let (good, said) = s.call("list_windows", json!({}));
            check(&format!("after {way} nothing works"), !good && said.contains("stopped"), &said);
            let window = s.window;
            drop(s);
            s = Session::new(&program, &me, &log);
            s.window = window;
            // Its window with Stop has to be there before the next round.
            let (good, said) = s.on("click", "button", "Count", json!({}));
            check("a new start works again", good, &said);
        }
        drop(s);
        drop((first, second));

        // A window that Windows stretches: where things are is not where that program thinks.
        let scale = unsafe { GetDpiForSystem() } * 100 / 96;
        println!("INFO the screen's scale is {scale} %");
        let stretched = folder.join("stretched.exe");
        std::fs::copy(&me, &stretched).unwrap();
        let old = Ended(Command::new(&stretched).args(["window", "KaryaStretched", "stretched"]).spawn().unwrap());
        let window = find(w!("KaryaTry"), w!("KaryaStretched"));
        let part = |id| unsafe { GetDlgItem(Some(window), id) }.unwrap();
        let mut place = RECT::default();
        unsafe { GetWindowRect(window, &mut place) }.unwrap();
        println!("INFO the stretched window is {} wide, 700 to itself", place.right - place.left);
        check("the window is stretched, so that this shows something", scale > 100 && place.right - place.left > 710, "the screen has a scale of 100 %");
        let mut s = Session::new(&program, &stretched, &log);
        s.take("KaryaStretched");
        // First what brings it to the front: nothing is clicked in a window that lies behind another.
        let (good, said) = s.on("type_text", "text area", "Text", json!({ "text": "दूध" }));
        std::thread::sleep(Duration::from_millis(200));
        check("stretched: text is typed", good && text_of(part(TEXT)) == "दूध", &said);
        for (role, label, id) in [("field", "Title", TITLE), ("text area", "Text", TEXT)] {
            let (good, said) = s.on("click", role, label, json!({}));
            std::thread::sleep(Duration::from_millis(200));
            check(&format!("stretched: the mouse meets {label}"), good && keyboard_in(window) == part(id), &said);
        }
        let (good, said) = s.on("scroll", "row", "row 1", json!({ "lines": 9 }));
        std::thread::sleep(Duration::from_millis(400));
        check("stretched: a list is scrolled", good && unsafe { SendMessageW(part(LIST), LB_GETTOPINDEX, None, None).0 } > 0, &said);
        let (good, said) = s.on("click", "field", "Lock", json!({}));
        check("stretched: the secure field refuses click", !good && said.contains("password field"), &said);
        drop((s, old));

        if admin {
            let window = find(w!("KaryaTry"), w!("KaryaAdmin"));
            let mut s = Session::new(&program, &folder.join("admin.exe"), &log);
            let said = s.take("KaryaAdmin");
            check("a granted app with administrator rights is refused", said.contains("No windows of admin: it runs with more rights"), &said);
            s.window = window.0 as usize as u64;
            let (good, said) = s.call("read_window", json!({ "window": s.window }));
            check("its window is not read by its number", !good && !said.contains("Milk"), &said);
            let (good, said) = s.call("type_text", json!({ "app": "admin", "window": s.window, "element": "e1", "label": "Title", "text": "x" }));
            check("nothing is typed into it", !good && said.contains("no such window"), &said);
            let (good, said) = s.call("click", json!({ "app": "admin", "window": s.window, "element": "e1", "label": "Count" }));
            check("nothing is clicked in it", !good && said.contains("no such window"), &said);
        }
        let log = std::fs::read_to_string(&log).unwrap();
        check("the log has the steps and no text", log.contains("\"stopped\"") && !["bread", "Title", "Karya try", SECRET].iter().any(|w| log.contains(w)), &log);
        let look = |path: &str| String::from_utf8(Command::new(&program).args(["--look-at", path]).output().unwrap().stdout).unwrap();
        check("what is never operated is said", look(r"C:\Windows\explorer.exe").contains("part of the system"), &look(r"C:\Windows\explorer.exe"));
        println!("{}", if bad == 0 { "ALL PASS".to_owned() } else { format!("{bad} FAILED") });
        std::process::exit(i32::from(bad > 0));
    }

    fn panel_button() -> isize {
        let panel = find(w!("KaryaComputerStop"), PCWSTR::null());
        unsafe { FindWindowExW(Some(panel), None, w!("BUTTON"), PCWSTR::null()) }.unwrap().0 as isize
    }
}
