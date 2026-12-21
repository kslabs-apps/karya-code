//! Which apps may be seen and operated. Nothing may, until the person names an app; some never may.

use std::path::PathBuf;
use std::sync::LazyLock;

use crate::desktop::{App, Element, Role, Value};
use crate::panel::Language;

/// What the person said when the program was started. A model cannot change it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Policy {
    granted: Vec<String>,
    /// Who signed each of them, as the person chose it.
    signers: Vec<Option<String>>,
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
    /// It has the id of an app that the person granted, and not its signature.
    OtherSigner,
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
        "com.callpod.*", "com.keepersecurity.*", "com.siber.*", "com.authy*", "com.twilio.authy*", "com.2fas*", "me.2fas*", "com.yubico.*", "com.stickypassword*", "com.zoho.vault*",
        "keeper*", "roboform*", "robotaskbaricon*", "identities", "authy*", "stpass*", "sticky password*", "passwarden*", "buttercup*", "psono*", "padloc*", "winauth*", "yubico*", "zoho vault*", "passwordsafe*", "pwsafe*",
    ]),
    ("a terminal or another app that runs commands", &[
        "com.apple.terminal", "com.googlecode.iterm2*", "com.mitchellh.ghostty*", "net.kovidgoyal.kitty*", "org.alacritty*", "io.alacritty*", "com.github.wez.wezterm*", "dev.warp.*", "co.zeit.hyper*",
        "com.apple.scripteditor*", "com.apple.automator*", "com.apple.shortcuts*",
        "com.microsoft.vscode*", "com.vscodium*", "com.todesktop.*", "dev.zed.*", "com.jetbrains.*", "com.google.android.studio*", "com.apple.dt.xcode*", "com.sublimetext.*", "com.visualstudio.code*", "com.anthropic.*", "com.openai.*",
        "org.tabby*", "com.eugeny.*", "com.panic.prompt*", "com.panic.nova*", "com.termius*", "com.barebones.*", "org.vim.*", "org.gnu.emacs*", "org.eclipse.*", "com.coteditor.*", "org.python.*", "com.apple.python*", "com.google.antigravity*",
        "com.runningwithcrayons.*", "com.raycast.*",
        "conemu*", "cmder*", "hyper", "tabby*", "termius*", "terminus*", "fluentterminal*", "mobaxterm*", "securecrt*", "kitty*", "rio", "contour",
        "wscript", "cscript", "mshta", "python*", "pythonw*", "py", "pyw", "node", "deno", "bun", "ruby*", "perl*", "php*", "java", "javaw", "dotnet", "autohotkey*", "autoit*",
        "notepad++*", "vim", "gvim*", "nvim*", "neovide*", "emacs*", "runemacs", "eclipse*", "netbeans*", "codium", "vscodium*", "kiro", "trae", "antigravity*", "positron", "rstudio*", "spyder*", "jupyter*", "fleet*", "atom", "lapce*",
        "flow.launcher*", "wox", "listary*", "powertoys*", "totalcmd*", "doublecmd*", "far", "onecommander*", "xyplorer*", "dopus*",
        "claude*", "chatgpt*", "codex*", "code - oss*", "nu", "cmd", "powershell*", "pwsh*", "windowsterminal*", "wt", "openconsole", "conhost", "mintty*", "git-bash*", "alacritty*", "wezterm*", "warp", "wsl*", "bash", "putty*",
        "code", "code - insiders", "cursor", "windsurf", "zed", "idea64", "pycharm64", "webstorm64", "rider64", "clion64", "rustrover64", "goland64", "phpstorm64", "studio64", "devenv", "sublime_text",
    ]),
    ("a part of the system or its settings", &[
        "com.apple.systempreferences*", "com.apple.systemsettings*", "com.apple.finder", "com.apple.dock", "com.apple.spotlight", "com.apple.loginwindow", "com.apple.securityagent*", "com.apple.localauthentication*",
        "com.apple.coreservices.uiagent", "com.apple.usernotificationcenter", "com.apple.notificationcenterui", "com.apple.controlcenter", "com.apple.activitymonitor", "com.apple.diskutility", "com.apple.installer", "com.apple.accessibility.*",
        "systemsettings", "applicationframehost", "control", "explorer", "regedit*", "mmc", "taskmgr", "msiexec", "rundll32", "consent", "logonui", "lockapp", "credentialuibroker", "securityhealth*", "searchhost", "startmenuexperiencehost", "shellexperiencehost", "systemsettingsadminflows",
    ]),
    (BROWSER, &[
        "com.apple.safari*", "com.google.chrome*", "org.chromium.*", "org.mozilla.*", "com.microsoft.edge*", "com.brave.*", "com.operasoftware.*", "com.vivaldi.*", "company.thebrowser.*", "app.zen-browser.*",
        "com.duckduckgo.*", "com.kagi.*", "org.torproject.*", "com.openai.atlas*", "ai.perplexity.comet*", "io.gitlab.librewolf*", "net.waterfox.*", "ru.yandex.*", "com.naver.whale*", "com.maxthon.*", "org.qutebrowser*", "com.sigmaos.*", "one.ablaze.floorp*",
        "chrome", "chromium", "msedge*", "firefox*", "brave*", "opera*", "vivaldi*", "arc", "zen", "iexplore", "duckduckgo*", "librewolf*", "waterfox*", "tor", "comet", "atlas",
        "browser", "yandex*", "whale*", "maxthon*", "slimjet*", "epic", "ucbrowser*", "palemoon*", "seamonkey*", "floorp*", "thorium*", "centbrowser*", "360se*", "360chrome*", "qqbrowser*", "sogouexplorer*", "avastbrowser*", "avgbrowser*", "ccleanerbrowser*", "midori*", "falkon*", "qutebrowser*", "dia", "helium*", "basilisk*", "icecat*",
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
                        let (id, signer) = parted(&given);
                        let id = id.trim().to_lowercase();
                        if arg == "--target-app" {
                            policy.granted.push(id);
                            policy.signers.push(signer.map(str::to_owned));
                        } else {
                            policy.excluded.push(id);
                        }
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

    /// Whether this is the app that the person chose, and not another one that says it is. `signer` is what the system
    /// says of the running one.
    pub fn signed(&self, app: &App, signer: Option<&str>) -> Result<(), Refusal> {
        let id = app.id.trim().to_lowercase();
        let chosen = self.granted.iter().zip(&self.signers).any(|(g, s)| *g == id && s.as_deref() == signer);
        if chosen { Ok(()) } else { Err(Refusal::OtherSigner) }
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

/// An app as `--look-at` gives it: its id, and after `@` who signed it, if somebody did. A path on Windows may have an
/// `@` in it too, but not with this after it.
pub fn parted(given: &str) -> (&str, Option<&str>) {
    match given.rsplit_once('@') {
        Some((id, signer)) if signer.len() == 32 && signer.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => (id, Some(signer)),
        _ => (given, None),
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

/// In the label of a field, in small letters and without what is between the words.
static SECRETS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let words = [
        "password", "passcode", "passphrase", "passkey", "passwort", "kennwort", "contraseña", "contrasena", "mot de passe", "senha", "parola d'ordine", "wachtwoord", "lösenord", "adgangskode", "salasana", "hasło", "heslo", "jelszó", "şifre",
        "пароль", "密码", "密碼", "口令", "パスワード", "暗証番号", "비밀번호", "كلمة المرور", "סיסמה", "पासवर्ड", "पासकोड", "कूटशब्द",
        "security code", "card number", "credit card", "debit card", "kartennummer", "sicherheitscode", "numéro de carte", "número de tarjeta", "कार्ड नंबर", "कार्ड संख्या", "card verification",
        "api key", "api token", "secret key", "app secret", "private key", "encryption key", "license key", "recovery code", "recovery key", "recovery phrase", "backup code", "seed phrase", "mnemonic",
        "access token", "auth token", "bearer token", "refresh token", "client secret", "one-time code", "one-time pass", "verification code", "authentication code", "confirmation code", "login code", "sign-in code", "2fa code", "bestätigungscode",
        "digit code", "sms code", "authenticator", "account number", "kontonummer", "aadhaar", "aadhar", "आधार", "खाता संख्या", "social security", "geheimzahl",
        "código de verificación", "code de vérification", "ओटीपी", "सत्यापन कोड", "एटीएम पिन", "यूपीआई पिन",
    ];
    words.map(compact).into()
});

fn compact(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A field that holds a secret, also when the app shows it in plain letters and only its label says so. No list has
/// every word of every language: what is not in it is a plain field.
pub fn secret(element: &Element) -> bool {
    if element.value == Value::Secret {
        return true;
    }
    if !matches!(element.role, Role::Field | Role::Area | Role::Choice) || element.label.is_empty() {
        return false;
    }
    let (label, whole) = (element.label.to_lowercase(), compact(&element.label));
    let word = |w: &str| ["pin", "mpin", "tpin", "upin", "otp", "totp", "cvv", "cvc", "csc", "pwd", "passwd", "token", "mfa", "secret", "iban", "ssn", "clave", "पिन"].contains(&w.trim_end_matches(|c: char| c.is_ascii_digit()));
    SECRETS.iter().any(|w| whole.contains(w)) || label.split(|c: char| !c.is_alphanumeric()).any(word)
}
