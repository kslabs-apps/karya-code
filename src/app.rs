//! Starting the app: the ledger, the keys, the menu bar and the one window.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, AsyncApp, Context, FocusHandle, GraphicalEnvironment, KeyBinding, Menu, MenuItem, OsAction, QuitMode, Render, SharedString, Task, TitlebarOptions, Window, WindowOptions, WindowingRequest, actions, div, prelude::*, px, relative, size};
use ks_code_core::ledger::{self, Ledger, Locked};
use ks_code_core::provider::Providers;
use ks_utility::app_update::confirm;

use crate::field;
use crate::handoff;
use crate::keys::{Keys, NoKey, own_models};
use crate::place;
use crate::settings::{APP_ID, APP_NAME, Settings, data_folder};
use crate::shell::updates_view::Updater;
use crate::shell::{self, Look, Shell};
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, ui_font};

actions!(app, [Quit]);

/// The right to be the one window, see [`ledger::only_window`].
struct Only(#[allow(dead_code)] Option<std::fs::File>);

impl gpui::Global for Only {}

static PROGRAM_START: OnceLock<Instant> = OnceLock::new();

/// Records the program start timestamp once at entry (`07:59` small point).
pub fn mark_start() {
    let _ = PROGRAM_START.set(Instant::now());
}

/// Elapsed seconds since [`mark_start`] (or 0.0 if called before `mark_start`).
pub fn start_elapsed_secs() -> f64 {
    PROGRAM_START.get().map_or(0.0, |t| t.elapsed().as_secs_f64())
}

pub fn run() {
    mark_start();
    // Install the macOS notification delegate before `applicationDidFinishLaunching:` so
    // cold-launch notification clicks deliver `thread_id` (never prompts for permission).
    crate::notice::install_delegate_at_startup();
    // An update that was just installed is told that its app has started.
    confirm::on_start();
    #[cfg(feature = "ks-selftest")]
    if let Some(code) = shell::selftest::run() {
        std::process::exit(code);
    }
    let folder = data_folder();
    // Windows starts the app once more for a link, with the link as an argument. macOS tells the open one.
    let linked = std::env::args().nth(1).and_then(|a| handoff::thread_of(&a));
    // As long as the window is open, held until the process ends.
    let mut only = None;
    if let Ok(folder) = &folder {
        match ledger::only_window(folder) {
            Ok(None) => return drop(handoff::ask_to_show(folder, linked.as_ref())),
            Ok(Some(lock)) => only = Some(lock),
            // Opening the ledger will say what is wrong.
            Err(_) => {}
        }
        // Of an earlier run: nobody waits for it any more.
        let _ = handoff::asked_to_show(folder);
        if let Some(thread) = &linked {
            let _ = handoff::ask_to_show(folder, Some(thread));
        }
    }
    end_when_graphics_fail(folder.as_ref().ok().cloned(), Showing::InFront);
    let app = gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed);
    if let Ok(folder) = folder.as_ref().cloned() {
        app.on_open_urls(move |links| {
            if let Some(thread) = links.iter().find_map(|l| handoff::thread_of(l)) {
                let _ = handoff::ask_to_show(&folder, Some(&thread));
            }
        });
    }
    app.run(move |cx: &mut App| {
        cx.set_global(Only(only));
        start(folder, Keys::System, Showing::InFront, cx);
        cx.activate(true);
    });
}

/// How the window opens. Only the self-test has one that is not in front.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Showing {
    InFront,
    #[cfg(feature = "ks-selftest")]
    NotInFront,
    #[cfg(feature = "ks-selftest")]
    Hidden,
    /// No window opens, as when the system refuses one: what the app does then is tested with it.
    #[cfg(feature = "ks-selftest")]
    Refused,
}

impl Showing {
    fn shown(self) -> bool {
        #[cfg(feature = "ks-selftest")]
        return self != Showing::Hidden;
        #[cfg(not(feature = "ks-selftest"))]
        true
    }

    fn refused(self) -> bool {
        #[cfg(feature = "ks-selftest")]
        return self == Showing::Refused;
        #[cfg(not(feature = "ks-selftest"))]
        false
    }
}

/// Runs the actual per-window quit check after any active `window.update` borrow ends.
/// Any window update error fails safe (`false` = do NOT quit).
pub(crate) fn check_and_quit_now(cx: &mut App) {
    let mut blocked = None;
    for handle in cx.windows() {
        if let Some(win) = handle.downcast::<crate::shell::Shell>() {
            let can_quit = win.update(cx, |this, _, cx| this.request_quit(cx)).unwrap_or(false);
            if !can_quit {
                blocked = Some(win);
            }
        }
    }
    if let Some(win) = blocked {
        let _ = win.update(cx, |_, window, _| window.activate_window());
        return;
    }
    cx.quit();
}

/// Handles app-level `Quit` (`Cmd+Q` / menu Quit) by deferring the window-check loop outside
/// GPUI's active `window.update(...)` borrow during `App::dispatch_action`.
pub(crate) fn handle_quit_action(cx: &mut App) {
    cx.defer(check_and_quit_now);
}

/// Everything from the keys to the window.
pub(crate) fn start(folder: io::Result<PathBuf>, keys: Keys, showing: Showing, cx: &mut App) {
    cx.on_action(|_: &Quit, cx| handle_quit_action(cx));
    bind_keys(cx);
    open(folder, Rc::new(keys), showing, cx);
}

pub fn bind_keys(cx: &mut App) {
    field::bind_keys(cx);
    shell::bind_keys(cx);
    cx.bind_keys([KeyBinding::new(main_key!("q"), Quit, None)]);
}

fn open(folder: io::Result<PathBuf>, keys: Rc<Keys>, showing: Showing, cx: &mut App) {
    let system = Language::of_system();
    let folder = match folder {
        Ok(folder) => folder,
        Err(e) => return open_window(None, None, showing, cx, move |window, cx| Trouble::new(system, "error.open", &e.to_string(), window, cx)).detach(),
    };
    let settings = Settings::load(&folder.join("settings.toml"));
    ks_code_core::journal::configure(folder.clone(), !settings.journal_off);
    ks_code_core::journal::install_panic_hook();
    let language = settings.language.language(system);
    let at = settings.window.clone();
    cx.spawn(async move |cx| {
        let asking = async || {
            let told = cx.update(|cx| open_window(at.as_ref(), Some(folder.clone()), showing, cx, move |window, cx| Trouble::new(language, ASKING, "", window, cx)));
            told.await;
        };
        let ledger = open_ledger(&folder, &keys, asking, cx).await;
        #[cfg(feature = "dev")]
        if let Ok(ledger) = &ledger {
            crate::keys::bring_over_model_keys(ledger, &folder, &settings.own, cx).await;
        }
        let own = ledger.as_ref().map(|l| own_models(l, &folder, &settings.own)).unwrap_or_default();
        cx.update(|cx| match ledger {
            Ok(ledger) => open_window(at.as_ref(), Some(folder.clone()), showing, cx, move |window, cx| {
                {
                    let updater = Updater::of_this_build(&folder);
                    Shell::new(ledger, Providers::of_this_build(&folder).with_own(own), updater, settings, Some(folder.join("settings.toml")), system, window, cx)
                }
            }),
            Err((key, reason)) => open_window(at.as_ref(), Some(folder.clone()), showing, cx, move |window, cx| {
                let trouble = Trouble::new(language, key, &reason, window, cx);
                if key == DENIED { trouble.with_again(move |cx| open(Ok(folder.clone()), keys.clone(), showing, cx), window, cx) } else { trouble }
            }),
        })
        .detach();
    })
    .detach();
}

pub(crate) use ks_code_cli::cli::said;

/// The ledger, or the text that says what is wrong, and the reason. The system may ask the person before
/// it gives the key, and a large ledger takes a moment to read: neither holds up this thread.
async fn open_ledger(folder: &Path, keys: &Keys, asking: impl AsyncFnOnce(), cx: &AsyncApp) -> Result<Ledger, (&'static str, String)> {
    let locked = Locked::open(folder).map_err(said)?;
    let key = while_asked(keys.key_for(&locked, asking, cx), || _ = confirm::confirm_startup(), cx).await.map_err(NoKey::said)?;
    let (ledger, key) = cx.background_executor().spawn(async move { locked.unlock(&key).map(|ledger| (ledger, key)) }).await.map_err(said)?;
    // The window does not wait for it.
    cx.background_executor().spawn({
        let opened = keys.opened(&ledger, key);
        async move { opened() }
    }).detach();
    Ok(ledger)
}

/// After this long without the key the system is asking the person for it, as macOS does once after each update.
/// Finding the key without a question takes a moment only.
pub(crate) const ASKED_AFTER: Duration = Duration::from_secs(15);

/// Waits for the key. An update that was just installed counts as a good one when that takes long: the app runs
/// and waits for a person. Without this the previous version came back while the question was still open
/// (`specs/updates.md`).
pub(crate) async fn while_asked<T>(key: impl Future<Output = T>, confirm: impl FnOnce() + 'static, cx: &AsyncApp) -> T {
    let timer = cx.background_executor().timer(ASKED_AFTER);
    let _ends_with_the_wait = cx.spawn(async move |_| {
        timer.await;
        confirm();
    });
    key.await
}

/// The options of the app's window, also for a test that opens it out of sight.
pub fn window_options(at: Option<&place::Place>, cx: &App) -> WindowOptions {
    let (bounds, display_id) = place::opening(at, cx);
    WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos").then_some(gpui::point(px(14.), px(14.))),
        }),
        window_min_size: Some(size(px(place::SMALLEST.0), px(place::SMALLEST.1))),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

/// Opens the one window. What was shown until now, such as why the system asks, is closed when it is there.
fn open_window<V: Render>(at: Option<&place::Place>, folder: Option<PathBuf>, showing: Showing, cx: &mut App, build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static) -> Task<()> {
    let earlier = cx.windows();
    let options = WindowOptions { show: showing.shown(), focus: showing == Showing::InFront, ..window_options(at, cx) };
    let opening = (!showing.refused()).then(|| cx.open_window(options, |window, cx| cx.new(|cx| build(window, cx))));
    cx.spawn(async move |cx| {
        let opened = match opening {
            Some(opening) => opening.await.map(|_| ()).map_err(|e| format!("{e:#}")),
            None => Err("refused, to test this".into()),
        };
        let Err(mut reason) = opened else { 
            // Its first picture is drawn: an update that was just installed is a good one.
            confirm::confirm_startup();
            for window in earlier {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            return OPENED.store(true, Ordering::Relaxed);
        };
        if cfg!(windows) && cx.update(|cx| cx.graphical_environment().is_none()) {
            // A process that may not show windows, such as one started by a service, learns from
            // gpui only that it is headless. Asking for windows again gives the cause.
            let again = cx.update(|cx| cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect())));
            if let Err(cause) = again.await {
                reason = format!("{reason} ({cause:#})");
            }
        }
        end_without_window(folder.as_deref(), showing, &reason)
    })
}

static OPENED: AtomicBool = AtomicBool::new(false);

/// gpui gives up with a panic when Windows has no usable graphics. Before the first window is open
/// nobody would see why the app does not start.
pub(crate) fn end_when_graphics_fail(folder: Option<PathBuf>, showing: Showing) {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        before(panic);
        if !OPENED.load(Ordering::Relaxed) {
            let reason = panic.payload_as_str().unwrap_or("unknown");
            end_without_window(folder.as_deref(), showing, reason);
        }
    }));
}

/// The app has no window to say anything in. It says why on the error output and in a file beside the
/// ledger, shows that file on Windows, where an app has no error output, and ends as failed.
fn end_without_window(folder: Option<&Path>, showing: Showing, reason: &str) -> ! {
    let language = Language::of_system();
    let title = language.with("error.window.title", "app", APP_NAME);
    let text = language.with("error.window.text", "reason", reason);
    eprintln!("{title}. {text}");
    let file = folder.map_or_else(std::env::temp_dir, Path::to_path_buf).join(NO_WINDOW_FILE);
    let written = std::fs::write(&file, format!("{title}. {text}\n"));
    if cfg!(windows) && showing == Showing::InFront && written.is_ok() {
        // There is no one left to tell when this fails too.
        let _ = std::process::Command::new("notepad.exe").arg(&file).spawn();
    }
    #[cfg(feature = "ks-selftest")]
    if showing != Showing::InFront {
        shell::selftest::no_window(reason);
    }
    std::process::exit(1);
}

const NO_WINDOW_FILE: &str = "no-window.txt";

/// The menu bar of macOS, in the app's language. On Windows gpui shows none: every item is in the
/// window or on a key as well.
pub fn set_menus(language: Language, cx: &App) {
    let item = |key: &str, action: Box<dyn gpui::Action>| MenuItem::Action { name: language.t(key), action, os_action: None, checked: false, disabled: false };
    let edit = |key: &str, action: Box<dyn gpui::Action>, os: OsAction| MenuItem::Action { name: language.t(key), action, os_action: Some(os), checked: false, disabled: false };
    cx.set_menus([
        Menu::new(APP_NAME).items([
            item("sidebar.settings", Box::new(shell::ShowSettings)),
            MenuItem::separator(),
            MenuItem::action(language.with("menu.quit", "app", APP_NAME), Quit),
        ]),
        Menu::new(language.t("menu.file")).items([item("sidebar.new_thread", Box::new(shell::NewThread)), item("sidebar.open_folder", Box::new(shell::OpenFolder))]),
        Menu::new(language.t("menu.edit")).items([
            edit("menu.undo", Box::new(field::Undo), OsAction::Undo),
            edit("menu.redo", Box::new(field::Redo), OsAction::Redo),
            MenuItem::separator(),
            edit("menu.cut", Box::new(field::Cut), OsAction::Cut),
            edit("menu.copy", Box::new(field::Copy), OsAction::Copy),
            edit("menu.paste", Box::new(field::Paste), OsAction::Paste),
            edit("menu.select_all", Box::new(field::SelectAll), OsAction::SelectAll),
        ]),
        Menu::new(language.t("menu.view")).items([
            item("menu.find", Box::new(shell::Find)),
            item("sidebar.files", Box::new(shell::ToggleFiles)),
            item("menu.next_thread", Box::new(shell::NextThread)),
            item("menu.previous_thread", Box::new(shell::PreviousThread)),
            MenuItem::separator(),
            item("menu.stop", Box::new(shell::Stop)),
        ]),
        Menu::new(language.t("menu.help")).items([
            item("problem_report.title", Box::new(shell::ReportProblem)),
        ]),
    ]);
}

/// The one line before macOS asks for the password.
const ASKING: &str = "key.asking";
/// What is wrong after the person said no to that.
const DENIED: &str = "error.key_denied";

/// What "Try again" does.
type Again = Rc<dyn Fn(&mut App)>;

/// The window when the ledger cannot be opened: it says why, and changes nothing. Also while macOS asks for the key.
pub struct Trouble {
    language: Language,
    pub(crate) key: &'static str,
    reason: String,
    /// "Try again", with its focus. Gone once it was pressed.
    again: Option<(FocusHandle, Again)>,
}

/// Syncs the OS window title bar / appearance chrome to Karya's chosen theme.
pub(crate) fn apply_window_chrome_theme(mode: ks_utility::theme::ThemeMode, dark: bool, cx: &App) {
    #[cfg(target_os = "macos")]
    {
        let _ = dark;
        let appearance = match mode {
            ks_utility::theme::ThemeMode::System => None,
            ks_utility::theme::ThemeMode::Light => Some(gpui::WindowAppearance::Light),
            ks_utility::theme::ThemeMode::Dark => Some(gpui::WindowAppearance::Dark),
        };
        cx.set_window_appearance(appearance);
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (mode, cx);
        windows_titlebar::set_dark_mode_for_current_process(dark);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (mode, dark, cx);
    }
}

#[cfg(target_os = "windows")]
mod windows_titlebar {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
    type Bool = i32;
    type Hresult = i32;
    type Lparam = isize;
    type WndEnumProc = unsafe extern "system" fn(Hwnd, Lparam) -> Bool;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: WndEnumProc, lparam: Lparam) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: Hwnd,
            attribute: u32,
            value: *const c_void,
            value_size: u32,
        ) -> Hresult;
    }

    struct State {
        pid: u32,
        dark: Bool,
    }

    unsafe extern "system" fn on_window(hwnd: Hwnd, lparam: Lparam) -> Bool {
        let state = unsafe { &*(lparam as *const State) };
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == state.pid {
                let hr = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&state.dark as *const Bool).cast(),
                    std::mem::size_of::<Bool>() as u32,
                );
                if hr < 0 {
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE_OLD,
                        (&state.dark as *const Bool).cast(),
                        std::mem::size_of::<Bool>() as u32,
                    );
                }
            }
        }
        1
    }

    pub(crate) fn set_dark_mode_for_current_process(dark: bool) {
        let state = State {
            pid: unsafe { GetCurrentProcessId() },
            dark: i32::from(dark),
        };
        unsafe {
            let _ = EnumWindows(on_window, (&state as *const State) as Lparam);
        }
    }
}

impl Trouble {
    pub fn new(language: Language, key: &'static str, reason: &str, window: &mut Window, cx: &mut Context<Self>) -> Trouble {
        set_menus(language, cx);
        let dark = shell::system_is_dark(window);
        apply_window_chrome_theme(ks_utility::theme::ThemeMode::System, dark, cx);
        cx.set_global(Look::new(language, dark));
        cx.observe_window_appearance(window, move |_, window, cx| {
            let dark = shell::system_is_dark(window);
            cx.set_global(Look::new(language, dark));
            cx.notify();
        })
        .detach();
        Trouble { language, key, reason: reason.into(), again: None }
    }

    pub(crate) fn with_again(mut self, again: impl Fn(&mut App) + 'static, window: &mut Window, cx: &mut Context<Self>) -> Trouble {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.again = Some((focus, Rc::new(again)));
        self
    }
}

impl Render for Trouble {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.global::<Look>().colors;
        let l = self.language;
        let (title, text): (SharedString, Option<SharedString>) = if self.key == ASKING {
            (l.t(ASKING), None)
        } else {
            (l.t(&format!("{}.title", self.key)), Some(l.with(&format!("{}.text", self.key), "reason", &self.reason)))
        };
        let spoken = text.as_ref().map_or_else(|| title.to_string(), |text| format!("{title}. {text}"));
        let again = self.again.as_ref().map(|(focus, _)| {
            shell::primary("trouble-again", l.t("key.try_again"), c).track_focus(focus).on_click(cx.listener(|this, _, _, cx| {
                if let Some((_, again)) = this.again.take() {
                    again(cx);
                }
                cx.notify();
            }))
        });
        div()
            .id("trouble")
            .role(gpui::Role::Alert)
            .aria_label(spoken)
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap_2()
            .p_8()
            .bg(c.bg)
            .text_color(c.text)
            .font(ui_font())
            .line_height(relative(BODY_LINE))
            .child(div().max_w(px(520.)).text_center().text_size(px(20.)).child(title))
            .children(text.map(|text| div().max_w(px(520.)).text_color(c.subtle).child(text)))
            .children(again.map(|again| div().pt_4().child(again)))
    }
}
