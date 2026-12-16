//! Starting the app: the ledger, the keys, the menu bar and the one window.

use std::io;
use std::path::PathBuf;

use gpui::{App, AppContext, Context, KeyBinding, Menu, MenuItem, OsAction, QuitMode, Render, TitlebarOptions, Window, WindowOptions, actions, div, prelude::*, px, relative, size};
use ks_code_core::ledger::{Ledger, LedgerError};
use ks_code_core::provider::Providers;

use crate::field;
use crate::place;
use crate::settings::{APP_ID, APP_NAME, Settings, data_folder};
use crate::shell::{self, Look, Shell};
use crate::strings::Language;
use crate::theme::{BODY_LINE, ui_font};

actions!(app, [Quit]);

pub fn run() {
    #[cfg(feature = "ks-selftest")]
    if let Some(code) = shell::selftest::run() {
        std::process::exit(code);
    }
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(|cx: &mut App| {
        start(data_folder(), Showing::InFront, cx);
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
}

impl Showing {
    fn shown(self) -> bool {
        #[cfg(feature = "ks-selftest")]
        return self != Showing::Hidden;
        #[cfg(not(feature = "ks-selftest"))]
        true
    }
}

/// Everything from the keys to the window.
pub(crate) fn start(folder: io::Result<PathBuf>, showing: Showing, cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    bind_keys(cx);
    open(folder, showing, cx);
}

pub fn bind_keys(cx: &mut App) {
    field::bind_keys(cx);
    shell::bind_keys(cx);
    cx.bind_keys([KeyBinding::new(main_key!("q"), Quit, None)]);
}

fn open(folder: io::Result<PathBuf>, showing: Showing, cx: &mut App) {
    let system = Language::of_system();
    let opened = folder.map_err(|e| e.to_string()).map(|folder| {
        let settings = Settings::load(&folder.join("settings.toml"));
        (Ledger::open(&folder.join("ledger.db")), settings, folder)
    });
    let (ledger, settings, folder) = match opened {
        Ok(all) => all,
        Err(reason) => return open_window(None, showing, cx, move |window, cx| Trouble::new(system, "error.open", &reason, window, cx)),
    };
    let language = settings.language.language(system);
    let at = settings.window.clone();
    match ledger {
        Ok(ledger) => open_window(at.as_ref(), showing, cx, move |window, cx| {
            Shell::new(ledger, Providers::of_this_build(), settings, Some(folder.join("settings.toml")), system, window, cx)
        }),
        Err(e) => {
            let key = match e {
                LedgerError::InUse => "error.in_use",
                LedgerError::TooNew { .. } => "error.too_new",
                _ => "error.open",
            };
            open_window(at.as_ref(), showing, cx, move |window, cx| Trouble::new(language, key, &e.to_string(), window, cx));
        }
    }
}

/// The options of the app's window, also for a test that opens it out of sight.
pub fn window_options(at: Option<&place::Place>, cx: &App) -> WindowOptions {
    let (bounds, display_id) = place::opening(at, cx);
    WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
        window_min_size: Some(size(px(place::SMALLEST.0), px(place::SMALLEST.1))),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

fn open_window<V: Render>(at: Option<&place::Place>, showing: Showing, cx: &mut App, build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static) {
    let options = WindowOptions { show: showing.shown(), focus: showing == Showing::InFront, ..window_options(at, cx) };
    let opening = cx.open_window(options, |window, cx| cx.new(|cx| build(window, cx)));
    cx.spawn(async move |cx| {
        if let Err(e) = opening.await {
            // Without a window there is no other place to say it.
            eprintln!("{APP_NAME}: no window: {e}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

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
            item("menu.next_thread", Box::new(shell::NextThread)),
            item("menu.previous_thread", Box::new(shell::PreviousThread)),
            MenuItem::separator(),
            item("menu.stop", Box::new(shell::Stop)),
        ]),
    ]);
}

/// The window when the ledger cannot be opened: it says why, and changes nothing.
pub struct Trouble {
    language: Language,
    key: &'static str,
    reason: String,
}

impl Trouble {
    pub fn new(language: Language, key: &'static str, reason: &str, window: &mut Window, cx: &mut Context<Self>) -> Trouble {
        set_menus(language, cx);
        cx.set_global(Look::new(language, shell::system_is_dark(window)));
        cx.observe_window_appearance(window, move |_, window, cx| {
            cx.set_global(Look::new(language, shell::system_is_dark(window)));
            cx.notify();
        })
        .detach();
        Trouble { language, key, reason: reason.into() }
    }
}

impl Render for Trouble {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.global::<Look>().colors;
        let title = self.language.t(&format!("{}.title", self.key));
        let text = self.language.with(&format!("{}.text", self.key), "reason", &self.reason);
        div()
            .id("trouble")
            .role(gpui::Role::Alert)
            .aria_label(format!("{title}. {text}"))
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
            .child(div().text_size(px(20.)).child(title))
            .child(div().max_w(px(520.)).text_color(c.subtle).child(text))
    }
}
