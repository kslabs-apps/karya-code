//! Which apps may be seen and operated. Nothing may, until the person names an app; some never may.

use std::path::PathBuf;

use crate::desktop::{App, Element, Role, Value};
use crate::panel::Language;

/// What the person said when the program was started. A model cannot change it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Policy {
    granted: Vec<String>,
    excluded: Vec<String>,
    /// Clicks and keys too, not only looking.
    pub actions: bool,
    pub log: Option<PathBuf>,
    pub language: Language,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NotGranted,
    /// It is one of those that are never operated, also when granted.
    Never(&'static str),
    Elevated,
}

/// Bank, mail and shops are in them, with the person signed in. Until there is `karya-browser`.
const BROWSER: &str = "a browser";

/// Names are in small letters; `*` at the end stands for anything. On macOS a bundle id, on Windows the name of the
/// program's file without `.exe`, in whatever folder it is.
const NEVER: &[(&str, &[&str])] = &[
    ("a password manager", &[
        "com.1password.*", "com.agilebits.*", "com.bitwarden.*", "com.dashlane.*", "com.lastpass.*", "com.apple.passwords*", "com.apple.keychainaccess",
        "org.keepassxc.*", "com.strongbox*", "com.markmcguill.strongbox*", "me.proton.pass*", "com.nordsec.nordpass*", "in.sinew.enpass*", "com.ks.vault*",
        "1password*", "bitwarden*", "dashlane*", "lastpass*", "keepass*", "protonpass*", "proton pass*", "nordpass*", "enpass*", "kavach vault*", "ks-vault*",
    ]),
    ("a terminal or another app that runs commands", &[
        "com.apple.terminal", "com.googlecode.iterm2*", "com.mitchellh.ghostty*", "net.kovidgoyal.kitty*", "org.alacritty*", "io.alacritty*", "com.github.wez.wezterm*", "dev.warp.*", "co.zeit.hyper*",
        "com.apple.scripteditor*", "com.apple.automator*", "com.apple.shortcuts*",
        "com.microsoft.vscode*", "com.vscodium*", "com.todesktop.*", "dev.zed.*", "com.jetbrains.*", "com.google.android.studio*", "com.apple.dt.xcode*", "com.sublimetext.*",
        "cmd", "powershell*", "pwsh*", "windowsterminal*", "wt", "openconsole", "conhost", "mintty*", "git-bash*", "alacritty*", "wezterm*", "warp", "wsl*", "bash", "putty*",
        "code", "code - insiders", "cursor", "windsurf", "zed", "idea64", "pycharm64", "webstorm64", "rider64", "clion64", "rustrover64", "goland64", "phpstorm64", "studio64", "devenv", "sublime_text",
    ]),
    ("a part of the system or its settings", &[
        "com.apple.systempreferences*", "com.apple.systemsettings*", "com.apple.finder", "com.apple.dock", "com.apple.spotlight", "com.apple.loginwindow", "com.apple.securityagent*", "com.apple.localauthentication*",
        "com.apple.coreservices.uiagent", "com.apple.usernotificationcenter", "com.apple.notificationcenterui", "com.apple.controlcenter", "com.apple.activitymonitor", "com.apple.diskutility", "com.apple.installer", "com.apple.accessibility.*",
        "systemsettings", "applicationframehost", "control", "explorer", "regedit*", "mmc", "taskmgr", "msiexec", "rundll32", "consent", "logonui", "lockapp", "credentialuibroker", "securityhealth*", "searchhost", "startmenuexperiencehost", "shellexperiencehost", "systemsettingsadminflows",
    ]),
    (BROWSER, &[
        "com.apple.safari*", "com.google.chrome*", "org.chromium.*", "org.mozilla.*", "com.microsoft.edge*", "com.brave.*", "com.operasoftware.*", "com.vivaldi.*", "company.thebrowser.*", "app.zen-browser.*",
        "com.duckduckgo.*", "com.kagi.*", "org.torproject.*", "com.openai.atlas*", "ai.perplexity.comet*", "io.gitlab.librewolf*", "net.waterfox.*",
        "chrome", "chromium", "msedge*", "firefox*", "brave*", "opera*", "vivaldi*", "arc", "zen", "iexplore", "duckduckgo*", "librewolf*", "waterfox*", "tor", "comet", "atlas",
    ]),
    ("Karya Code itself", &["com.ks.code*", "karya*", "ks-code*"]),
];

impl Policy {
    /// From the program's own arguments.
    pub fn of(args: impl IntoIterator<Item = String>) -> Result<Policy, String> {
        let (mut policy, mut args) = (Policy::default(), args.into_iter());
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--allow-actions" => policy.actions = true,
                "--target-app" | "--exclude-app" | "--log" | "--language" => {
                    let given = args.next().filter(|g| !g.trim().is_empty() && !g.starts_with("--")).ok_or(format!("{arg} needs a name after it"))?;
                    if arg == "--log" {
                        policy.log = Some(given.into());
                    } else if arg == "--language" {
                        policy.language = match given.as_str() {
                            "en" => Language::English,
                            "hi" => Language::Hindi,
                            _ => return Err("--language is en or hi".into()),
                        };
                    } else if given.contains(['*', '?']) {
                        return Err(format!("{arg} takes one app, not a pattern"));
                    } else {
                        let list = if arg == "--target-app" { &mut policy.granted } else { &mut policy.excluded };
                        list.push(given.trim().to_lowercase());
                    }
                }
                // Not repeated: what stands there may be something private.
                _ => return Err("an argument is not known".into()),
            }
        }
        if policy.actions && policy.log.is_none() {
            return Err("--allow-actions needs --log and a file".into());
        }
        Ok(policy)
    }

    pub fn granted(&self) -> &[String] {
        &self.granted
    }

    pub fn judge(&self, app: &App) -> Result<(), Refusal> {
        let id = app.id.trim().to_lowercase();
        if id.is_empty() || self.excluded.contains(&id) || !self.granted.contains(&id) {
            return Err(Refusal::NotGranted);
        }
        if let Some(what) = never(&id).or(app.browser.then_some(BROWSER)) {
            return Err(Refusal::Never(what));
        }
        if app.elevated { Err(Refusal::Elevated) } else { Ok(()) }
    }
}

/// Why this app is never operated, whatever the person grants.
pub fn refused(id: &str, browser: bool) -> Option<&'static str> {
    never(&id.trim().to_lowercase()).or(browser.then_some(BROWSER))
}

fn never(id: &str) -> Option<&'static str> {
    let file = id.rsplit(['/', '\\']).next().unwrap_or(id);
    let file = file.strip_suffix(".exe").unwrap_or(file);
    let is = |name: &&str| name.strip_suffix('*').map_or(*name == file, |begin| file.starts_with(begin));
    NEVER.iter().find(|(_, names)| names.iter().any(is)).map(|(what, _)| *what)
}

/// A field that holds a secret, also when the app shows it in plain letters and only its label says so.
pub fn secret(element: &Element) -> bool {
    if element.value == Value::Secret {
        return true;
    }
    let label = element.label.to_lowercase();
    matches!(element.role, Role::Field | Role::Area | Role::Choice)
        && (["password", "passcode", "passphrase", "security code", "पासवर्ड", "ओटीपी"].iter().any(|w| label.contains(w))
            || label.split(|c: char| !c.is_alphanumeric()).any(|w| ["pin", "otp", "cvv", "cvc", "pwd", "पिन"].contains(&w)))
}
