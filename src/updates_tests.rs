use std::collections::HashMap;
use std::sync::Mutex;

use std::time::Duration;
use ks_utility::app_update::manifest::MANIFEST_URL;

use super::*;

// A key made for this test; its private half was thrown away.
pub(crate) const KEY: &str = "MCowBQYDK2VwAyEA4JL3VXnWoyCnUCrmyfeqIR9BOJ0exVYTjXYpkddN4I8=";
const FILE: &[u8] = b"the installer of version 2";
const SUMS: &str = "75673e44451649de586573ac315fab06deab1f9e56104b55ca4699d248200884  ks-code-v2.0.0-macos-arm64.dmg\n75673e44451649de586573ac315fab06deab1f9e56104b55ca4699d248200884  ks-code-v2.0.0-windows-x64.msi\n";
const SIGNATURE: &str = "icwJaR5YcXsDYuQ25DlKA+ls3QvER3t+tpSz/zMCB/O1Dz2UNiBXXeOAN//kFWvcO/nLb3CrPC6sgARiRlFsDA==";
const BASE: &str = "https://github.com/kslabs-apps/karya-code/releases/download/v2.0.0/";
const MAC: Option<Platform> = Some(Platform::MacosArm64);

/// Answers from a list, and remembers what was asked.
#[derive(Default)]
pub(crate) struct Answers {
    pub bodies: Mutex<HashMap<String, Vec<u8>>>,
    pub asked: Mutex<Vec<String>>,
    /// The ETag of every page; a request that names it gets a `304`.
    pub etag: Mutex<Option<String>>,
}

impl Answers {
    pub fn put(&self, url: &str, body: impl Into<Vec<u8>>) {
        self.bodies.lock().unwrap().insert(url.into(), body.into());
    }

    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl Net for Answers {
    fn page(&self, url: &str, headers: &[(&str, &str)], max: usize, _progress: &Progress) -> Result<Page, NetError> {
        self.asked.lock().unwrap().push(url.into());
        let body = self
            .bodies
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| NetError::Io("no answer".into()))?;
        assert!(body.len() <= max);
        let etag = self.etag.lock().unwrap().clone();
        let named = headers.iter().find(|(name, _)| *name == "If-None-Match").map(|(_, value)| *value);
        if named.is_some() && named == etag.as_deref() {
            return Ok(Page::not_modified(etag));
        }
        Ok(Page { status: 200, body, etag, retry_after: None, unchanged: false })
    }

    fn download(&self, url: &str, to: &Path, _resume_from: u64, most: u64, progress: &Progress) -> Result<DownloadResult, NetError> {
        let body = get_page(self, url, &[], most as usize, progress)?;
        progress.set_percent(100);
        std::fs::write(to, &body).map_err(|e| NetError::Io(e.to_string()))?;
        Ok(DownloadResult { bytes: body.len() as u64, resumed: false, restarted: false })
    }
}

/// Version 2.0.0 as the KS Labs site and its release show it.
pub(crate) fn release_two() -> Answers {
    let net = Answers::default();
    let file = |asset: &str| format!(r#"{{"version":"2.0.0","tag":"v2.0.0","asset":"{asset}","sha256":"{}"}}"#, &SUMS[..64]);
    let (mac, windows) = ("ks-code-v2.0.0-macos-arm64.dmg", "ks-code-v2.0.0-windows-x64.msi");
    let app = format!(r#"{{"app":{{"macos":{},"windows":{}}},"summary":["Gemini","Faster start"]}}"#, file(mac), file(windows));
    net.put(MANIFEST_URL, format!(r#"{{"schema":1,"generated":"2026-12-21T09:00:00Z","apps":{{"karya-code":{app}}}}}"#));
    net.put(&format!("{BASE}SHA256SUMS"), SUMS);
    net.put(&format!("{BASE}SHA256SUMS.sig"), SIGNATURE);
    net.put(&format!("{BASE}{mac}"), FILE);
    net.put(&format!("{BASE}{windows}"), FILE);
    net
}

fn at(hours: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + hours * 3600)
}

fn learned(net: &Answers, version: &str, asked: bool, hours: u64) -> (Memory, Answer) {
    let mut m = Memory { automatic: true, ..Memory::default() };
    let l = check(net, &m, version, MAC, asked, at(hours));
    let answer = l.answer;
    m.learn(l);
    (m, answer)
}

#[test]
fn nothing_is_due_with_the_switch_off_or_in_a_dev_build() {
    let off = Memory::default();
    assert!(!off.automatic && !off.is_due("1.0.0", at(0)));
    let on = Memory { automatic: true, ..Memory::default() };
    assert!(on.is_due("1.0.0", at(0)) && !on.is_due("0.0.0", at(0)) && !on.is_due("1.0.0-dev+1", at(0)));
}

#[test]
fn an_answer_counts_for_three_days_and_a_failure_for_one() {
    let (m, answer) = learned(&release_two(), "1.0.0", false, 0);
    assert_eq!(answer, Answer::Available);
    assert!(!m.is_due("1.0.0", at(71)) && m.is_due("1.0.0", at(73)));
    let nobody = Answers::default();
    let (m, answer) = learned(&nobody, "1.0.0", false, 0);
    assert_eq!((answer, nobody.asked()), (Answer::CouldNotCheck, vec![MANIFEST_URL.to_owned()]), "no second request by itself");
    assert!(!m.is_due("1.0.0", at(23)) && m.is_due("1.0.0", at(25)));
}

#[test]
fn an_update_is_known_until_it_runs_and_a_failed_check_forgets_nothing() {
    let (mut m, _) = learned(&release_two(), "1.0.0", false, 0);
    assert_eq!(m.known("1.0.0").unwrap().summary, ["Gemini", "Faster start"]);
    m.learn(check(&Answers::default(), &m, "1.0.0", MAC, false, at(80)));
    assert!(m.known("1.0.0").is_some() && m.known("2.0.0").is_none() && m.known("0.0.0").is_none());
    assert_eq!(learned(&release_two(), "2.0.0", true, 0).1, Answer::UpToDate);
    // Changed by hand: never a part of an address.
    let m: Memory = toml::from_str("[found]\nversion = \"9.0.0\"\ntag = \"../x\"\nasset = \"a.dmg\"").unwrap();
    assert!(m.known("1.0.0").is_none());
}

#[test]
fn an_unchanged_list_is_not_sent_again_and_keeps_its_answer() {
    let net = release_two();
    let set = |etag: &str| *net.etag.lock().unwrap() = Some(etag.to_owned());
    set("W/\"one\"");
    let (mut m, _) = learned(&net, "1.0.0", false, 0);
    let first = m.known("1.0.0").cloned();
    // Nothing can be read now: only a 304 gives an answer.
    net.put(MANIFEST_URL, "gone");
    let again = check(&net, &m, "1.0.0", MAC, false, at(80));
    assert_eq!(again.answer, Answer::Available);
    m.learn(again);
    assert!(m.known("1.0.0").cloned() == first && first.is_some() && !m.is_due("1.0.0", at(150)));
    // Another version of the app asks for the list itself, also one that got older.
    assert_eq!(check(&net, &m, "1.1.0", MAC, false, at(81)).answer, Answer::CouldNotCheck);
    // It is in the settings file, and a changed one goes into no request.
    let kept: Memory = toml::from_str(&toml::to_string(&m).unwrap()).unwrap();
    assert_eq!(kept, m);
    for etag in ["one", "\"", "\"a\r\nb\"", "\"a b\""] {
        assert!(!Seen { etag: etag.into(), by: "1.0.0".into() }.is_good(), "{etag}");
    }
    // A changed list is read.
    let net = release_two();
    *net.etag.lock().unwrap() = Some("\"two\"".into());
    m.learn(check(&net, &m, "1.0.0", MAC, false, at(160)));
    assert_eq!(m.seen.as_ref().unwrap().etag, "\"two\"");
    assert_eq!(check(&net, &Memory::default(), "2.0.0", MAC, false, at(0)).answer, Answer::UpToDate);
}

#[test]
fn a_person_who_asks_gets_githubs_list_when_the_site_has_no_answer() {
    let (net, list) = (Answers::default(), repo().releases_api_url());
    let asset = "ks-code-v2.0.0-macos-arm64.dmg";
    let body = format!(r#"[{{"tag_name":"v2.0.0","assets":[{{"name":"{asset}","size":26,"browser_download_url":"{BASE}{asset}","digest":"sha256:{}"}}]}}]"#, &SUMS[..64]);
    net.put(&list, body);
    let (m, answer) = learned(&net, "1.0.0", true, 0);
    assert_eq!((answer, net.asked()), (Answer::Available, vec![MANIFEST_URL.to_owned(), list]));
    assert_eq!(m.known("1.0.0").unwrap().asset, asset);
    assert_eq!(m.known("1.0.0").unwrap().notes_url(), "https://github.com/kslabs-apps/karya-code/releases/tag/v2.0.0");
    assert_eq!(learned(&net, "2.0.0", true, 0).1, Answer::UpToDate);
    assert_eq!(learned(&Answers::default(), "1.0.0", true, 0).1, Answer::CouldNotCheck);
}

#[test]
fn only_the_file_of_a_signed_list_stays() {
    let base = std::env::temp_dir().join(format!("ks-code-updates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let found = learned(&release_two(), "1.0.0", true, 0).0.found.unwrap();
    let files = |dir: &Path| std::fs::read_dir(dir).unwrap().count();

    let ok_dir = base.join("ok");
    let net = release_two();
    let update = download(&net, &found, &ok_dir, &[KEY.to_owned()], &Progress::default()).unwrap();
    assert_eq!(std::fs::read(&update.file).unwrap(), FILE);
    // Reusing a verified cached download makes zero network requests.
    let _ = net.asked();
    let cached = download(&net, &found, &ok_dir, &[KEY.to_owned()], &Progress::default()).unwrap();
    assert_eq!(cached.file, update.file);
    assert!(net.asked().is_empty(), "cached verified installer should not refetch");
    // The suite's own keys did not sign it.
    let wrong_key_dir = base.join("wrong-key");
    assert_eq!(download(&release_two(), &found, &wrong_key_dir, &trust().public_keys, &Progress::default()).unwrap_err(), Trouble::NotVerified);
    assert_eq!(files(&wrong_key_dir), 0, "no file fetched when signature is invalid");

    let damaged_dir = base.join("damaged");
    let net = release_two();
    net.put(&format!("{BASE}ks-code-v2.0.0-macos-arm64.dmg"), "something else");
    assert_eq!(download(&net, &found, &damaged_dir, &[KEY.to_owned()], &Progress::default()).unwrap_err(), Trouble::Damaged);
    assert_eq!(files(&damaged_dir), 0, "damaged download and sidecar are deleted");

    let bad_sums_dir = base.join("bad-sums");
    let net = release_two();
    net.put(&format!("{BASE}SHA256SUMS"), SUMS.replace('7', "8"));
    assert_eq!(download(&net, &found, &bad_sums_dir, &[KEY.to_owned()], &Progress::default()).unwrap_err(), Trouble::NotVerified);
    assert_eq!(files(&bad_sums_dir), 0);

    let missing_dir = base.join("missing");
    assert!(matches!(download(&Answers::default(), &found, &missing_dir, &[KEY.to_owned()], &Progress::default()), Err(Trouble::Download(_))));

    let stopped_dir = base.join("stopped");
    let stopped = Progress::default();
    stopped.stop();
    assert_eq!(download(&release_two(), &found, &stopped_dir, &[KEY.to_owned()], &stopped).unwrap_err(), Trouble::Stopped);
    assert!(!stopped_dir.exists() || files(&stopped_dir) == 0);
    std::fs::remove_dir_all(&base).unwrap();
}

/// Nothing is asked: a refused address ends before any connection.
#[test]
fn curl_is_there_and_takes_https_only() {
    let refused = get_page(&Curl::new(), "http://127.0.0.1:9/", &[], 10, &Progress::new()).unwrap_err().to_string();
    assert!(refused.contains("refused URL scheme"), "{refused}");
}

/// The real network, by hand: `cargo test -- --ignored the_real`.
#[test]
#[ignore = "asks github.com and the KS Labs site"]
fn the_real_network_answers() {
    let dir = std::env::temp_dir().join(format!("ks-code-net-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let curl = Curl::new();
    let progress = Progress::default();
    let base = "https://github.com/kslabs-apps/jaiplayer/releases/latest/download/";
    let sums = get_page(&curl, &format!("{base}SHA256SUMS"), &[], MAX_SUMS_BYTES, &progress).unwrap();
    let signature = String::from_utf8(get_page(&curl, &format!("{base}SHA256SUMS.sig"), &[], MAX_SUMS_BYTES, &progress).unwrap()).unwrap();
    let keys = trust().public_keys;
    assert_eq!(signature::check(&sums, &signature, &keys.iter().map(String::as_str).collect::<Vec<_>>()), Check::Valid);
    // The site's pages have an ETag, and a request that names it gets a 304 without the page.
    let site = "https://kslabs-apps.github.io/apps.json";
    let page = curl.page(site, &[], 1 << 20, &progress).unwrap();
    let seen = Seen { etag: page.etag.unwrap(), by: String::new() };
    assert!(seen.is_good() && !page.unchanged && !page.body.is_empty(), "{seen:?}");
    let again = curl.page(site, &[("If-None-Match", seen.etag.as_str())], 1 << 20, &progress).unwrap();
    assert!(again.unchanged && again.body.is_empty());
    // A small page of ours stands for the installer.
    let file = dir.join("page.html");
    curl.download("https://kslabs-apps.github.io/", &file, 0, 1 << 20, &progress).unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().contains("KS Labs"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the headers are gone");
    assert!(get_page(&curl, &format!("{base}SHA256SUMS"), &[], 10, &progress).is_err());
    assert!(get_page(&curl, &format!("{base}nothing-here"), &[], 10, &progress).unwrap_err().to_string().contains("404"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn models_keys_and_settings_survive_an_in_app_update() {
    use std::cell::RefCell;
    use ks_code_cli::credentials::{Store, key_for, target};
    use ks_code_cli::logs::Extension;
    use ks_code_cli::place::{Place, Shape};
    use ks_code_cli::settings::{APP_ID, APP_NAME, ConnectedSwitch, Settings};
    use ks_code_cli::strings::{Language, LanguageChoice};
    use ks_code_core::ledger::{Body, Locked, Mode, ModelRef, Role, TurnOutcome};
    use ks_code_core::provider::{Connectors, Kind, Secret, Source};
    use ks_utility::theme::ThemeMode;
    use zeroize::Zeroizing;

    #[derive(Default)]
    struct FakeStore(RefCell<HashMap<String, (String, Vec<u8>)>>);

    impl Store for FakeStore {
        fn read(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            Ok(self.0.borrow().get(name).map(|(_, v)| Zeroizing::new(v.clone())))
        }

        fn write(&self, name: &str, user: &str, secret: &[u8]) -> Result<(), String> {
            assert_eq!(user, APP_NAME);
            self.0.borrow_mut().insert(name.to_owned(), (user.to_owned(), secret.to_vec()));
            Ok(())
        }
    }

    let dir = std::env::temp_dir().join(format!("ks-code-update-preserve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings_path = dir.join("settings.toml");
    let dl_dir = dir.join("update-download");
    let fake_key = "sk-fake-update-test-123456";
    let store = FakeStore::default();

    // Version 1.3.1: create ledger, store ledger key, save all settings + custom model + made-up key.
    let source = Source::new("own-131", Kind::OpenAi, "https://api.example.org/v1", "test-model", "32000", true).unwrap();
    let before = Settings {
        language: LanguageChoice::Fixed(Language::Hindi),
        theme: ThemeMode::Dark,
        thread: Some("thread-131".into()),
        model: Some(ModelRef::new("own-131", "test-model")),
        window: Some(Place { display: Some("main".into()), x: 40.0, y: 50.0, width: 1200.0, height: 800.0, shape: Shape::Maximized }),
        updates: Memory { automatic: true, ..Memory::default() },
        no_helpers: false,
        max_helpers: 8,
        helpers_unasked: true,
        logs: Extension::Off,
        connected: ConnectedSwitch { on: true, tailscale: false },
        connectors: Connectors { claude: true, gemini: true, ..Default::default() },
        own: vec![source.clone()],
        pinned: vec!["note-1".into()],
        ..Settings::default()
    };

    let user_text = "Remember this chat across the update.";
    let assistant_text = "I will still be here after the update.";
    let (key_id, project_id, thread_id) = {
        let locked = Locked::open(&dir).unwrap();
        let key = key_for(&locked, &store).unwrap();
        let key_name = crate::keys::name(key.id());
        assert_eq!(key_name, format!("{APP_ID}/ledger-key/{}", key.id()), "key name must not contain a version");
        assert_eq!(target(&key_name), format!("zed:url={APP_ID}/ledger-key/{}", key.id()), "Windows target must stay stable");
        let mut ledger = locked.unlock(&key).unwrap();
        let project_id = ledger.add_project("kept-project", None).unwrap();
        let model_ref = ModelRef::new("own-131", "test-model");
        let thread_id = ledger.start_thread(&project_id, Some(model_ref.clone())).unwrap();
        let turn_id = ledger.begin_turn(&thread_id, user_text, &model_ref, Mode::Quick).unwrap();
        ledger.end_turn(&thread_id, &turn_id, &model_ref, assistant_text, TurnOutcome::Done, "").unwrap();
        before.save(&settings_path).unwrap();
        crate::keys::keep_model_key(&ledger, &dir, &source, &Secret::new(fake_key).unwrap()).unwrap();
        (key.id().to_owned(), project_id, thread_id)
    };

    let model_keys_path = dir.join("model-keys.json");
    let raw_model_keys = std::fs::read(&model_keys_path).unwrap();
    assert!(!String::from_utf8_lossy(&raw_model_keys).contains(fake_key));
    assert!(!std::fs::read_to_string(&settings_path).unwrap().contains(fake_key));

    // Perform check + download of signed update from 1.3.1 -> 2.0.0.
    let net = release_two();
    let mut running_131 = Settings::load(&settings_path);
    let found_update = check(&net, &running_131.updates, "1.3.1", MAC, true, at(0));
    assert_eq!(found_update.answer, Answer::Available);
    running_131.updates.learn(found_update);
    running_131.save(&settings_path).unwrap();
    let verified = download(&net, running_131.updates.known("1.3.1").unwrap(), &dl_dir, &[KEY.to_owned()], &Progress::default()).unwrap();
    assert!(verified.file.exists());

    // After update (2.0.0 starts against the same data folder and key store).
    assert_eq!(store.0.borrow().len(), 1, "no duplicate ledger key created");
    let reopened = Locked::open(&dir).unwrap();
    assert_eq!(reopened.key_id(), Some(key_id.as_str()));
    let same_key = key_for(&reopened, &store).unwrap();
    let reopened_ledger = reopened.unlock(&same_key).unwrap();

    // Project, thread, and both chat messages survive unchanged.
    let projects = reopened_ledger.projects().unwrap();
    assert!(projects.iter().any(|p| p.id == project_id && p.name == "kept-project"), "project missing after update");
    let threads = reopened_ledger.threads(&project_id, false).unwrap();
    assert!(threads.iter().any(|t| t.id == thread_id), "thread missing after update");
    let messages: Vec<(Role, String)> = reopened_ledger
        .entries(&thread_id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.body {
            Body::Message { role, text, .. } => Some((role, text)),
            _ => None,
        })
        .collect();
    assert_eq!(messages, vec![(Role::User, user_text.to_owned()), (Role::Assistant, assistant_text.to_owned())]);

    let mut after = Settings::load(&settings_path);
    assert_eq!(after.language, before.language);
    assert_eq!(after.theme, before.theme);
    assert_eq!(after.thread, before.thread);
    assert_eq!(after.model, before.model);
    assert_eq!(after.window, before.window);
    assert_eq!(after.max_helpers, before.max_helpers);
    assert_eq!(after.helpers_unasked, before.helpers_unasked);
    assert_eq!(after.logs, before.logs);
    assert_eq!(after.connected, before.connected);
    assert_eq!(after.connectors, before.connectors);
    assert_eq!(after.own, before.own);
    assert_eq!(after.pinned, before.pinned);
    assert!(after.updates.automatic);
    assert!(after.updates.known("2.0.0").is_none());

    // Subsequent update check on the new version saves cleanly without touching models or keys.
    let up_to_date = check(&net, &after.updates, "2.0.0", MAC, false, at(1));
    assert_eq!(up_to_date.answer, Answer::UpToDate);
    after.updates.learn(up_to_date);
    after.save(&settings_path).unwrap();

    let reloaded = Settings::load(&settings_path);
    assert_eq!(reloaded.own, before.own);
    assert_eq!(reloaded.connectors, before.connectors);
    assert_eq!(reloaded.pinned, before.pinned);
    assert_eq!(std::fs::read(&model_keys_path).unwrap(), raw_model_keys, "model-keys.json untouched by update");
    assert_eq!(crate::keys::model_key(&reopened_ledger, &dir, &reloaded.own[0]).unwrap().reveal(), fake_key);
    assert_eq!(crate::keys::own_models(&reopened_ledger, &dir, &reloaded.own).len(), 1);

    drop(reopened_ledger);
    std::fs::remove_dir_all(&dir).unwrap();
}
