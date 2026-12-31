use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::unpack::tests::archive;
use crate::updates::{Page, Trouble as Update};

/// A key made for this test; its private half was thrown away.
const KEY: &str = "MCowBQYDK2VwAyEArOI5dUHiHAbxsHdv/qJJ7O5+Y1dP9Zx8FbrV+psNFLI=";
const SUMS: &str = "353d099b53161209b9d4bf11e16db03dbed8b0940a40fb31bfc6f9189d6b2d3f  karya-browser-v2.0.0-macos-arm64.tar\n353d099b53161209b9d4bf11e16db03dbed8b0940a40fb31bfc6f9189d6b2d3f  karya-browser-v2.0.0-windows-x64.tar\n";
const SIGNATURE: &str = "TsgXzGJXullo9oWh+qPpF7ium+1jKxI3HJ2UOm4/3YNO8AMc0XFXqo5MQCCDJvYVawdbNRcPgIoKAYDECmAhDA==";
const RELEASES: &str = "https://github.com/kslabs-apps/karya-code/releases/download/";

/// What GitHub has; everything else is "404", as curl says it.
#[derive(Default)]
struct Shelf {
    pages: Mutex<HashMap<String, Vec<u8>>>,
    asked: Mutex<Vec<String>>,
}

impl Shelf {
    fn put(&self, page: &str, body: impl Into<Vec<u8>>) {
        self.pages.lock().unwrap().insert(page.into(), body.into());
    }

    fn release(tag: &str) -> Shelf {
        let shelf = Shelf::default();
        shelf.put(&format!("{RELEASES}{tag}/SHA256SUMS"), SUMS);
        shelf.put(&format!("{RELEASES}{tag}/SHA256SUMS.sig"), SIGNATURE);
        for system in ["macos-arm64", "windows-x64"] {
            shelf.put(&format!("{RELEASES}{tag}/karya-browser-v2.0.0-{system}.tar"), browser("2.0.0"));
        }
        shelf
    }
}

impl Net for Shelf {
    fn page(&self, url: &str, _: &[(&str, &str)], most: usize, _: &Progress) -> Result<Page, updates::NetError> {
        self.asked.lock().unwrap().push(url.into());
        let body = self
            .pages
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| updates::NetError::Http { status: 404, retry_after: None, detail: "not found".into() })?;
        assert!(body.len() <= most);
        Ok(Page::ok(body))
    }

    /// Goes on where a file ends, as curl does.
    fn download(&self, url: &str, to: &Path, _resume_from: u64, most: u64, progress: &Progress) -> Result<updates::DownloadResult, updates::NetError> {
        let body = updates::get_page(self, url, &[], most as usize, progress)?;
        let there = std::fs::read(to).unwrap_or_default();
        let combined = [&there[..], &body[there.len()..]].concat();
        std::fs::write(to, &combined).map_err(|e| updates::NetError::Io(e.to_string()))?;
        Ok(updates::DownloadResult { bytes: combined.len() as u64, resumed: !there.is_empty(), restarted: false })
    }
}

fn about_json(kind: Kind, version: &str) -> String {
    format!("{{\"name\":\"{}\",\"version\":\"{version}\"}}\n", kind.folder())
}

/// The same bytes on every system, as their checksum is signed.
fn browser(version: &str) -> Vec<u8> {
    let about = about_json(Kind::Browser, version);
    archive(&[("about.json", b'0', 0o644, about.as_bytes()), ("browser-extension/", b'5', 0o755, b""), ("browser-extension/manifest.json", b'0', 0o644, b"{}"), ("karya-browser", b'0', 0o755, b"runs"), ("karya-browser.exe", b'0', 0o755, b"runs")])
}

/// Puts the archive of a DEV build into a folder for them.
pub(crate) fn dev_archive(folder: &Path, kind: Kind, version: &str, program: &[u8]) {
    let about = about_json(kind, version);
    let way = kind.program(Path::new("")).to_str().unwrap().replace('\\', "/");
    let mut entries: Vec<(&str, u8, u32, &[u8])> = way.match_indices('/').map(|(at, _)| (&way[..at], b'5', 0o755, &b""[..])).collect();
    entries.extend([(&way[..], b'0', 0o755, program), ("about.json", b'0', 0o644, about.as_bytes())]);
    if kind == Kind::Browser {
        entries.extend([("browser-extension", b'5', 0o755, &b""[..]), ("browser-extension/manifest.json", b'0', 0o644, b"{}")]);
    }
    let bytes = archive(&entries);
    let name = format!("karya-{}-dev-v{version}-{}.tar", kind.word(), if cfg!(windows) { "windows-x64" } else { "macos-arm64" });
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join(&name), &bytes).unwrap();
    let mut sums = std::fs::read_to_string(folder.join("SHA256SUMS")).unwrap_or_default();
    sums += &format!("{}  {name}\n", ks_utility::sha256::sha256_hex(&bytes));
    std::fs::write(folder.join("SHA256SUMS"), sums).unwrap();
}

pub(crate) fn place(name: &str) -> Place {
    let base = std::env::temp_dir().join(format!("ks-code-ext-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (data, chrome) = (base.join("data"), base.join("Chrome"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&chrome).unwrap();
    // A program of the tests "runs" when it says so.
    let look = |kind: Kind, folder: &Path| if std::fs::read(kind.program(folder)).unwrap() == b"runs" { Ok(()) } else { Err(Trouble::DoesNotRun) };
    Place { data, chrome: Chrome::Folder(chrome), look, free: |_| None }
}

fn away(place: &Place) {
    std::fs::remove_dir_all(place.data.parent().unwrap()).unwrap();
}

fn from(net: Shelf) -> Origin {
    Origin { net: Arc::new(net), version: "2.0.0", public_keys: vec![KEY.into()], folder: None }
}

fn dev(place: &Place) -> Origin {
    Origin { folder: Some(place.data.join("archives")), version: "0.0.0", ..from(Shelf::default()) }
}

/// Everything that lies in the app's folder, by its name.
fn all(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).map(|d| d.flatten().map(|e| e.file_name().into_string().unwrap()).collect()).unwrap_or_default();
    names.sort();
    names
}

#[test]
fn it_comes_from_the_release_of_this_app_and_only_signed() {
    let place = place("release");
    let sum = ks_utility::sha256::sha256_hex(&browser("2.0.0"));
    assert!(SUMS.starts_with(&sum), "the archive of this test is {sum}");
    let install = |origin: &Origin| place.install(Kind::Browser, origin, &Progress::default());
    let nothing = || assert!(all(&place.data.join("extensions")).is_empty() && !place.data.join(mcp::FILE).exists() && place.state(Kind::Browser).version.is_none());
    let address = |tag: &str, file: &str| format!("{RELEASES}{tag}/{file}");

    // No release of this version, or one without this extension.
    assert_eq!(install(&from(Shelf::default())), Err(Trouble::NotThere));
    assert_eq!(place.install(Kind::Computer, &from(Shelf::release("v2.0.0")), &Progress::default()), Err(Trouble::NotThere));
    nothing();
    // A build from source asks nobody.
    let source = Origin { version: "0.0.0", ..from(Shelf::release("v0.0.0")) };
    assert_eq!(install(&source), Err(Trouble::NotThere));
    // The list is changed, the suite did not sign it, the archive is another, or there is no network.
    let net = Shelf::release("v2.0.0");
    net.put(&address("v2.0.0", "SHA256SUMS"), SUMS.replace("  karya", "  Karya"));
    assert_eq!(install(&from(net)), Err(Trouble::Fetch(Update::NotVerified)));
    assert_eq!(install(&Origin { public_keys: updates::trust().public_keys, ..from(Shelf::release("v2.0.0")) }), Err(Trouble::Fetch(Update::NotVerified)));
    let net = Shelf::release("v2.0.0");
    for system in ["macos-arm64", "windows-x64"] {
        net.put(&address("v2.0.0", &format!("karya-browser-v2.0.0-{system}.tar")), browser("2.0.1"));
    }
    assert_eq!(install(&from(net)), Err(Trouble::Fetch(Update::Damaged)));
    nothing();

    let origin = from(Shelf::release("v2.0.0"));
    install(&origin).unwrap();
    assert_eq!(place.state(Kind::Browser).version.as_deref(), Some("2.0.0"));
    assert_eq!(all(&place.data.join("extensions")), ["karya-browser"], "nothing is left of the way there");
    place.uninstall(Kind::Browser).unwrap();
    // A release for one system alone.
    install(&from(Shelf::release(if cfg!(windows) { "windows-v2.0.0" } else { "mac-v2.0.0" }))).unwrap();
    away(&place);
}

#[test]
fn installing_turning_on_and_off_and_uninstalling_leaves_the_persons_file_as_it_was() {
    let place = place("whole");
    let origin = dev(&place);
    let file = place.data.join(mcp::FILE);
    let own = "# mine\n[[server]]\nname = \"tickets\"\ncommand = \"tickets\"\n";
    std::fs::write(&file, own).unwrap();
    for kind in Kind::ALL {
        dev_archive(origin.folder.as_ref().unwrap(), kind, "1.0.0", b"runs");
        place.install(kind, &origin, &Progress::default()).unwrap();
        assert!(place.state(kind).bytes > 0 && !place.state(kind).is_on(), "off until the person turns it on");
    }
    let hosts = place.host_file();
    let host: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&hosts).unwrap()).unwrap();
    assert_eq!((host["path"].as_str(), host["name"].as_str()), (place.program(Kind::Browser).to_str(), Some(HOST_NAME)));
    assert!(mcp::enabled(&place.data).is_empty());
    let servers = mcp::load(&place.data).unwrap();
    assert_eq!(servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["tickets", "browser", "computer"]);
    assert!(!place.is_ours(&servers[0]) && place.is_ours(&servers[1]) && servers[1].args == ["--mcp"] && servers[2].program().is_some());

    let seen = |kind| place.state(kind).server.unwrap();
    // karya-computer: first an app, and nothing changes while it is on.
    assert_eq!(place.switch(Kind::Computer, &seen(Kind::Computer), "hi"), Err(Trouble::NoApp));
    place.choose(&seen(Kind::Computer), &with_app(&seen(Kind::Computer).args, "com.example.notes")).unwrap();
    place.choose(&seen(Kind::Computer), &with_actions(&seen(Kind::Computer).args, true)).unwrap();
    place.switch(Kind::Computer, &seen(Kind::Computer), "hi").unwrap();
    assert!(place.state(Kind::Computer).is_on());
    assert_eq!(place.choose(&seen(Kind::Computer), &[]), Err(Trouble::Changed));
    assert_eq!(seen(Kind::Computer).args, ["--log", place.log().to_str().unwrap(), "--target-app", "com.example.notes", ACTIONS, "--language", "hi"]);
    // The browser: Chrome is told again when its file is gone or changed.
    std::fs::write(&hosts, "{}").unwrap();
    let old = seen(Kind::Browser);
    place.switch(Kind::Browser, &old, "hi").unwrap();
    assert!(std::fs::read_to_string(&hosts).unwrap().contains("karya-browser") && place.state(Kind::Browser).is_on());
    assert_eq!(place.switch(Kind::Browser, &old, "hi"), Err(Trouble::Changed), "the page showed something old");

    // Another version: the switch and the apps stay.
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Computer, "1.1.0", b"runs");
    let before = seen(Kind::Computer);
    place.install(Kind::Computer, &origin, &Progress::default()).unwrap();
    assert_eq!((place.state(Kind::Computer).version.as_deref(), seen(Kind::Computer)), (Some("1.1.0"), before));
    // One that does not run: the one that was there stays.
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Computer, "1.2.0", b"broken");
    assert_eq!(place.install(Kind::Computer, &origin, &Progress::default()), Err(Trouble::DoesNotRun));
    assert_eq!(place.state(Kind::Computer).version.as_deref(), Some("1.1.0"));
    assert_eq!(all(&place.data.join("extensions")), ["karya-browser", "karya-codesweep", "karya-computer", "karya-connected", "karya-voice"]);

    for made in [place.log(), place.log().with_extension("old")] {
        std::fs::write(made, "x").unwrap();
    }
    std::fs::create_dir_all(place.data.join("browser")).unwrap();
    std::fs::create_dir_all(place.models()).unwrap();
    // issue: CD-160
    // Connected Computers has no entry, and its paired computers go with it.
    assert!(place.state(Kind::Connected).server.is_none() && place.state(Kind::Connected).trouble.is_none());
    std::fs::create_dir_all(place.data.join("connected")).unwrap();
    std::fs::write(place.data.join("connected").join("computers"), "sealed").unwrap();
    for kind in Kind::ALL {
        place.uninstall(kind).unwrap();
        place.uninstall(kind).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), own);
    assert_eq!(all(&place.data), ["archives", "extensions", "mcp.toml"]);
    assert!(all(&place.data.join("extensions")).is_empty() && !hosts.exists());
    away(&place);
}

#[test]
fn a_file_that_is_not_clear_stops_it_before_anything_is_fetched_or_removed() {
    let place = place("unclear");
    let origin = dev(&place);
    let file = place.data.join(mcp::FILE);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, "1.0.0", b"runs");
    let install = || place.install(Kind::Browser, &origin, &Progress::default());
    std::fs::write(&file, "[[server]]\nname = 1\n").unwrap();
    assert!(matches!(install(), Err(Trouble::File(Wrong::Line(2)))));
    let theirs = "[[server]]\nname = \"browser\"\ncommand = \"my-browser\"\n";
    std::fs::write(&file, theirs).unwrap();
    assert_eq!((install(), place.state(Kind::Browser).trouble), (Err(Trouble::Taken), Some(Trouble::Taken)));
    place.uninstall(Kind::Browser).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs, "what is the person's stays");
    // The entry cannot be written: all is as before.
    std::fs::write(&file, "server = []\n").unwrap();
    assert_eq!(install(), Err(Trouble::Changed));
    assert!(place.state(Kind::Browser).version.is_none() && all(&place.data.join("extensions")).is_empty());
    // Written by the person in a way in which it is not clear what belongs to it.
    std::fs::remove_file(&file).unwrap();
    install().unwrap();
    let command = toml::Value::String(place.program(Kind::Browser).to_str().unwrap().into());
    std::fs::write(&file, format!("server = [{{ name = \"browser\", command = {command} }}]\n")).unwrap();
    assert_eq!(place.uninstall(Kind::Browser), Err(Trouble::Changed));
    assert!(place.state(Kind::Browser).version.is_some());
    std::fs::write(&file, "x").unwrap();
    assert!(matches!(place.uninstall(Kind::Browser), Err(Trouble::File(_))) && place.state(Kind::Browser).version.is_some());
    away(&place);
}

#[test]
fn an_update_that_was_cut_off_leaves_the_old_one() {
    let place = place("cut");
    let origin = dev(&place);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Voice, "1.0.0", b"runs");
    place.install(Kind::Voice, &origin, &Progress::default()).unwrap();
    std::fs::rename(place.of(Kind::Voice), place.beside(Kind::Voice, "old")).unwrap();
    std::fs::create_dir(place.beside(Kind::Voice, "new")).unwrap();
    assert_eq!(place.state(Kind::Voice).version.as_deref(), Some("1.0.0"));
    place.install(Kind::Voice, &origin, &Progress::default()).unwrap();
    assert_eq!(all(&place.data.join("extensions")), ["karya-voice"]);
    away(&place);
}

/// A folder of ours that leads elsewhere is not followed, neither to write nor to delete.
#[cfg(unix)]
#[test]
fn no_link_is_followed() {
    let place = place("links");
    let origin = dev(&place);
    let other = place.data.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("keep"), "x").unwrap();
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, "1.0.0", b"runs");
    let link = |at: PathBuf| std::os::unix::fs::symlink(&other, at).unwrap();
    let install = || place.install(Kind::Browser, &origin, &Progress::default());
    link(place.data.join("extensions"));
    assert!(matches!(install(), Err(Trouble::Link(_))) && matches!(place.uninstall(Kind::Browser), Err(Trouble::Link(_))));
    std::fs::remove_file(place.data.join("extensions")).unwrap();
    std::fs::create_dir(place.data.join("extensions")).unwrap();
    for at in [place.of(Kind::Browser), place.beside(Kind::Browser, "new"), place.beside(Kind::Browser, "tar")] {
        link(at.clone());
        assert!(matches!(install(), Err(Trouble::Link(_))), "{at:?}");
        assert!(matches!(place.uninstall(Kind::Browser), Err(Trouble::Link(_))), "{at:?}");
        std::fs::remove_file(at).unwrap();
    }
    link(place.data.join("browser"));
    assert!(matches!(place.uninstall(Kind::Browser), Err(Trouble::Link(_))));
    assert_eq!(std::fs::read_to_string(other.join("keep")).unwrap(), "x");
    away(&place);
}

/// Made-up bytes are no model: what came is thrown away, and nothing of a model that is there goes before.
#[test]
fn a_model_that_is_not_the_one_is_thrown_away() {
    let place = place("model");
    let net = Shelf::default();
    net.put(DETECTOR.url, "no model");
    let fetch = || place.fetch_model(&net, Model::Small, &Progress::default());
    assert_eq!((fetch(), all(&place.models())), (Err(Trouble::Fetch(Update::Damaged)), Vec::new()));
    let there = |m: &ks_code_voice_wire::model::File| std::fs::File::create(place.models().join(m.name)).unwrap().set_len(m.bytes).unwrap();
    there(&DETECTOR);
    there(&Model::Turbo.file());
    assert!(matches!(fetch(), Err(Trouble::Fetch(Update::Download(_)))));
    assert_eq!(place.state(Kind::Voice).models, [Model::Turbo]);
    // As if it had come whole.
    there(&Model::Small.file());
    fetch().unwrap();
    assert_eq!(place.state(Kind::Voice).models, [Model::Small], "another one makes room");
    away(&place);
}

/// Said before anything is asked over the network. A system that does not say how much is free stops nobody.
#[test]
fn without_room_on_the_disk_nothing_is_fetched() {
    let mut place = place("room");
    let net = Arc::new(Shelf::release("v2.0.0"));
    let origin = Origin { net: net.clone(), ..from(Shelf::default()) };
    place.free = |_| Some(ROOM - 1);
    assert_eq!(place.install(Kind::Browser, &origin, &Progress::default()), Err(Trouble::NoRoom(135)));
    let fetch = |place: &Place| place.fetch_model(&*net, Model::Small, &Progress::default());
    assert_eq!(fetch(&place), Err(Trouble::NoRoom((DETECTOR.bytes + Model::Small.file().bytes + LEFT).div_ceil(1_000_000))));
    assert!(net.asked.lock().unwrap().is_empty() && !place.data.join("extensions").exists());
    // What came before counts, and what is there whole needs no room.
    let half = |name: &str, bytes: u64| std::fs::File::create(place.models().join(name)).unwrap().set_len(bytes).unwrap();
    half(&format!("{}.part", Model::Small.file().name), 100_000_000);
    assert_eq!(fetch(&place), Err(Trouble::NoRoom((DETECTOR.bytes + Model::Small.file().bytes - 100_000_000 + LEFT).div_ceil(1_000_000))));
    half(DETECTOR.name, DETECTOR.bytes);
    half(Model::Small.file().name, Model::Small.file().bytes);
    assert_eq!(fetch(&place), Ok(()));
    place.free = |_| Some(ROOM);
    place.install(Kind::Browser, &origin, &Progress::default()).unwrap();
    away(&place);
}

#[test]
fn the_arguments_of_karya_computer() {
    let args: Vec<String> = ["--log", "x", "--target-app", "a", "--target-app", "B"].map(String::from).into();
    assert_eq!(granted(&args), ["a", "B"]);
    assert_eq!(with_app(&args, "b"), ["--log", "x", "--target-app", "a", "--target-app", "b"], "once");
    assert_eq!(without_app(&args, "a"), ["--log", "x", "--target-app", "B"]);
    // Chosen again: the grant for the id alone is gone, which also let in an unsigned app that says it has this id, and
    // the one for an older signature. Another app stays.
    let (old, new) = (format!("com.example.notes@{}", "0a".repeat(16)), format!("com.example.notes@{}", "f9".repeat(16)));
    let both = |one: &str, two: &str| ["--target-app", one, "--target-app", two].map(String::from).to_vec();
    let next = "com.example.notes2";
    assert_eq!(with_app(&both("com.example.notes", next), &new), both(next, &new));
    assert_eq!(with_app(&both(&old, next), &new), both(next, &new));
    assert_eq!(with_app(&both(&old, next), "Com.Example.Notes"), both(next, "Com.Example.Notes"));
    // Taken off: the entry that was shown and no other, also when a person wrote two for one app.
    for (gone, left) in [("com.example.notes", &new), (&new, &"com.example.notes".to_owned())] {
        assert_eq!(without_app(&both("com.example.notes", &new), gone), ["--target-app", left]);
    }
    assert_eq!(without_app(&args, "b"), args, "not what was shown");
}

#[test]
fn the_id_of_an_app_is_told_from_its_signature() {
    let signed = format!("com.example.notes@{}", "0a".repeat(16));
    assert_eq!(app_id(&signed), "com.example.notes");
    // A path on Windows may have such a sign in it too.
    for whole in ["com.example.notes", r"C:\me@home\notes.exe", "a@0a0a", &format!("a@{}", "0A".repeat(16)), &format!("a@{}", "é".repeat(16))] {
        assert_eq!(app_id(whole), whole);
    }
    let said = format!(r#"{{"permission":true,"apps":{{"{signed}":false}}}}"#);
    assert_eq!(serde_json::from_str::<Permission>(&said).unwrap().missing(), Some(vec!["com.example.notes"]), "what a person reads");
}

#[test]
fn the_actions_and_the_language_of_karya_computer() {
    let args: Vec<String> = ["--log", "x"].map(String::from).into();
    let on = with_actions(&args, true);
    assert_eq!((with_actions(&on, true), with_actions(&on, false)), (on.clone(), args));
    assert_eq!(with_language(&with_language(&on, "hi"), "en")[on.len()..], ["--language", "en"], "once");
}

#[test]
fn what_macos_says_of_the_permission() {
    let of = |text: &str| serde_json::from_str::<Permission>(text).unwrap().missing().map(|m| m.join(" "));
    assert_eq!(of(r#"{"permission":false,"apps":{"a":false}}"#), None);
    assert_eq!(of(r#"{"permission":true,"apps":{"a":true,"b":false,"c":null}}"#).as_deref(), Some("b"));
    assert_eq!(of(r#"{"permission":true,"apps":{}}"#).as_deref(), Some(""));
}

/// The archives that `scripts/pack-archives.mjs dev` made, with their real programs, in a folder of their own:
/// `KS_CODE_ARCHIVES=<folder> cargo test --features ks-selftest --lib -- --ignored the_real_archives`.
/// Archives of any version are taken, also those that GitHub made. With `KS_CODE_ARCHIVES_VERSION=1.0.5` they have to be of that one.
#[cfg(feature = "dev")]
#[test]
#[ignore = "needs packed archives"]
fn the_real_archives_are_installed_started_and_removed() {
    let place = Place { look: look_at_new, ..place("real") };
    let origin = Origin { folder: Some(std::env::var_os("KS_CODE_ARCHIVES").unwrap().into()), ..dev(&place) };
    let version = std::env::var("KS_CODE_ARCHIVES_VERSION").ok();
    for kind in Kind::ALL {
        let begun = Instant::now();
        place.install(kind, &origin, &Progress::default()).unwrap_or_else(|e| panic!("{kind:?}: {e:?}"));
        let state = place.state(kind);
        assert!(version.is_none() || state.version == version, "{kind:?} is {:?}", state.version);
        eprintln!("{} {}: {} bytes, {} ms", kind.folder(), state.version.unwrap(), state.bytes, begun.elapsed().as_millis());
    }
    if cfg!(target_os = "macos") {
        let look = |path: &str| place.app_at(Path::new(path));
        // With who signed it, the same each time, and another one for another app. It takes the place of the id alone.
        let edit = look("/System/Applications/TextEdit.app").unwrap();
        assert!(edit.starts_with("com.apple.TextEdit@") && app_id(&edit) == "com.apple.TextEdit", "{edit}");
        assert_eq!(look("/System/Applications/TextEdit.app").unwrap(), edit);
        let sum = look("/System/Applications/Calculator.app").unwrap();
        assert!(app_id(&sum).eq_ignore_ascii_case("com.apple.calculator") && sum[app_id(&sum).len()..] != edit[app_id(&edit).len()..], "{sum}");
        let seen = || place.state(Kind::Computer).server.unwrap();
        for app in ["com.apple.TextEdit", &sum, &edit] {
            place.choose(&seen(), &with_app(&seen().args, app)).unwrap();
        }
        assert_eq!(granted(&seen().args), [&sum, &edit]);
        place.choose(&seen(), &without_app(&seen().args, &sum)).unwrap();
        assert_eq!(granted(&seen().args), [&edit]);
        assert_eq!((look("/System/Library/CoreServices/Finder.app"), look("/System")), (Err(Trouble::Never), Err(Trouble::NotAnApp)));
        // One byte of a program is another: its signature does not hold.
        let program = place.program(Kind::Browser);
        let mut bytes = std::fs::read(&program).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        std::fs::write(&program, bytes).unwrap();
        assert_eq!(look_at_new(Kind::Browser, &place.of(Kind::Browser)), Err(Trouble::Fetch(Update::NotVerified)));
    }
    for kind in Kind::ALL {
        place.uninstall(kind).unwrap();
    }
    assert!(all(&place.data.join("extensions")).is_empty() && mcp::load(&place.data).unwrap().is_empty());
    away(&place);
}

/// Chrome on Windows reads one key for this user alone. It is written by the installing, with nothing else, and goes
/// with the uninstalling. A script stands in for `reg.exe`: it keeps a file for the key and writes down what it is told.
#[cfg(unix)]
#[test]
fn the_key_for_chrome_on_windows_comes_with_install_and_goes_with_uninstall() {
    let made = place("registry");
    let base = made.data.parent().unwrap().to_owned();
    let (reg, told, there, chrome) = (base.join("reg"), base.join("told"), base.join("there"), base.join("Chrome"));
    std::fs::create_dir_all(&chrome).unwrap();
    let script = format!("#!/bin/sh\nprintf '%s|' \"$@\" >> '{0}'\necho >> '{0}'\ncase \"$1\" in add) touch '{1}';; query) test -f '{1}';; delete) rm '{1}';; esac\n", told.display(), there.display());
    std::fs::write(&reg, script).unwrap();
    std::fs::set_permissions(&reg, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let key = format!(r"HKCU\Software\Google\Chrome\NativeMessagingHosts\{HOST_NAME}");
    let with = |reg: Option<PathBuf>| Place { chrome: Chrome::Registry { chrome: chrome.clone(), key: key.clone(), reg }, ..made.clone() };
    let place = with(Some(reg.clone()));
    let origin = Origin { net: Arc::new(crate::updates::tests::Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(made.data.join("archives")) };
    dev_archive(&made.data.join("archives"), Kind::Browser, "1.0.0", b"runs");
    let said = || std::fs::read_to_string(&told).unwrap_or_default();
    let file = made.data.join("browser-extension-host").join(format!("{HOST_NAME}.json"));

    place.state(Kind::Browser);
    assert_eq!(said(), "", "looking writes nothing");
    place.install(Kind::Browser, &origin, &Progress::default()).unwrap();
    let added = format!("add|{key}|/ve|/t|REG_SZ|/d|{}|/f|\n", file.display());
    assert_eq!(said(), added);
    let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((manifest["name"].as_str(), manifest["path"].as_str()), (Some(HOST_NAME), place.program(Kind::Browser).to_str()));
    for _ in 0..2 {
        place.switch(Kind::Browser, &place.state(Kind::Browser).server.unwrap(), "en").unwrap();
    }
    assert_eq!(said(), added, "on and off write nothing");
    place.uninstall(Kind::Browser).unwrap();
    assert_eq!(said(), format!("{added}query|{key}|\ndelete|{key}|/f|\n"));
    assert!(!there.exists() && !file.exists() && !file.parent().unwrap().exists());
    // Somebody took the key away before.
    place.install(Kind::Browser, &origin, &Progress::default()).unwrap();
    std::fs::remove_file(&there).unwrap();
    place.uninstall(Kind::Browser).unwrap();

    // A build that may not: no key, no file, and the card says so.
    let before = said();
    let silent = with(None);
    assert!(!silent.chrome.may_be_told() && place.chrome.may_be_told());
    silent.install(Kind::Browser, &origin, &Progress::default()).unwrap();
    silent.uninstall(Kind::Browser).unwrap();
    assert!(said() == before && !file.exists());
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
fn closed(folder: &Path, closed: bool) {
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(if closed { 0o500 } else { 0o700 })).unwrap();
}

/// An old version that an update could not delete, and a file that cannot go now: nothing comes back, nothing is on,
/// and the rest goes the next time.
#[cfg(unix)]
#[test]
fn an_uninstalling_that_stops_can_be_finished() {
    let place = place("stops");
    let origin = dev(&place);
    let install = |version: &str| {
        dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, version, b"runs");
        place.install(Kind::Browser, &origin, &Progress::default())
    };
    install("2.0.0").unwrap();
    let on = || place.switch(Kind::Browser, &place.state(Kind::Browser).server.unwrap(), "en").unwrap();
    on();
    let old = || {
        let old = place.beside(Kind::Browser, "old");
        std::fs::create_dir_all(old.join("x")).unwrap();
        std::fs::write(Kind::Browser.program(&old), "runs").unwrap();
        std::fs::write(old.join("about.json"), r#"{"name":"karya-browser","version":"1.0.0"}"#).unwrap();
    };
    old();
    let held = |at: PathBuf| at.join("held");
    std::fs::create_dir(held(place.of(Kind::Browser))).unwrap();
    std::fs::write(held(place.of(Kind::Browser)).join("f"), "x").unwrap();
    closed(&held(place.of(Kind::Browser)), true);
    assert!(matches!(place.uninstall(Kind::Browser), Err(Trouble::Files(_))));
    let state = place.state(Kind::Browser);
    assert_eq!((state.version, state.server, state.left), (None, None, true));
    closed(&held(place.beside(Kind::Browser, "gone")), false);
    place.uninstall(Kind::Browser).unwrap();
    assert!(!place.state(Kind::Browser).left && all(&place.data.join("extensions")).is_empty());

    // The app ended in the middle, as an earlier version did it: the program is away, its entry is on.
    for finish in [false, true] {
        install("2.0.0").unwrap();
        on();
        std::fs::rename(place.of(Kind::Browser), place.beside(Kind::Browser, "gone")).unwrap();
        old();
        let state = place.state(Kind::Browser);
        assert!(state.version.is_none() && state.left, "the old one stays away");
        if finish {
            place.uninstall(Kind::Browser).unwrap();
            assert!(!place.state(Kind::Browser).left);
        } else {
            install("2.1.0").unwrap();
            let state = place.state(Kind::Browser);
            assert!(state.version.as_deref() == Some("2.1.0") && !state.is_on() && !state.left, "a new one is off");
        }
    }
    away(&place);
}

/// The apps that were chosen for an earlier one are not chosen for a new one.
#[test]
fn a_new_one_takes_no_choices_from_one_that_is_gone() {
    let place = place("choices");
    let origin = dev(&place);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Computer, "1.0.0", b"runs");
    let seen = || place.state(Kind::Computer).server.unwrap();
    place.install(Kind::Computer, &origin, &Progress::default()).unwrap();
    place.choose(&seen(), &with_app(&seen().args, "com.example.notes")).unwrap();
    place.switch(Kind::Computer, &seen(), "en").unwrap();
    std::fs::remove_dir_all(place.of(Kind::Computer)).unwrap();
    place.install(Kind::Computer, &origin, &Progress::default()).unwrap();
    assert_eq!(Some(seen()), place.entry(Kind::Computer));
    // And one whose entry the person took out gets it again, off.
    std::fs::write(place.data.join(mcp::FILE), "# mine\n").unwrap();
    assert!(place.state(Kind::Computer).server.is_none());
    assert_eq!(place.enter(Kind::Computer).unwrap(), seen());
    assert!(!seen().enabled && std::fs::read_to_string(place.data.join(mcp::FILE)).unwrap().starts_with("# mine\n"));
    away(&place);
}

/// The person keeps it closed to others, and perhaps behind a link to where their other such files are.
#[cfg(unix)]
#[test]
fn the_persons_file_keeps_its_mode_and_its_link() {
    let place = place("mode");
    let origin = dev(&place);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, "1.0.0", b"runs");
    let (file, real) = (place.data.join(mcp::FILE), place.data.parent().unwrap().join("dotfiles.toml"));
    let mode = || std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777;
    for link in [false, true] {
        let at = if link { &real } else { &file };
        std::fs::write(at, "# mine\n").unwrap();
        std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
        if link {
            std::os::unix::fs::symlink(&real, &file).unwrap();
        }
        let kept = || assert!(mode() == 0o640 && std::fs::symlink_metadata(&file).unwrap().is_symlink() == link);
        place.install(Kind::Browser, &origin, &Progress::default()).unwrap();
        kept();
        place.switch(Kind::Browser, &place.state(Kind::Browser).server.unwrap(), "en").unwrap();
        kept();
        place.uninstall(Kind::Browser).unwrap();
        kept();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "# mine\n");
        std::fs::remove_file(&file).unwrap();
    }
    // A link that leads nowhere is not turned into a file.
    std::os::unix::fs::symlink(place.data.join("nowhere"), &file).unwrap();
    assert!(place.install(Kind::Browser, &origin, &Progress::default()).is_err());
    assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink() && place.state(Kind::Browser).version.is_none());
    away(&place);
}

/// Chrome's file never names a program that is not there.
#[cfg(unix)]
#[test]
fn a_first_install_that_fails_leaves_nothing() {
    let made = place("first");
    let origin = dev(&made);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, "1.0.0", b"runs");
    let nothing = |place: &Place| {
        assert!(!place.host_file().exists() && place.state(Kind::Browser).version.is_none() && !place.state(Kind::Browser).left);
        assert!(all(&place.data.join("extensions")).is_empty());
    };
    std::fs::write(made.data.join(mcp::FILE), "server = []\n").unwrap();
    assert_eq!(made.install(Kind::Browser, &origin, &Progress::default()), Err(Trouble::Changed));
    nothing(&made);
    // The last step fails: the key for Chrome on Windows. The person's file is as it was, or is not there.
    let chrome = made.data.parent().unwrap().join("Chrome");
    let place = Place { chrome: Chrome::Registry { chrome, key: "key".into(), reg: Some("/usr/bin/false".into()) }, ..made.clone() };
    for text in [Some("# mine\n"), None] {
        std::fs::remove_file(made.data.join(mcp::FILE)).unwrap();
        if let Some(text) = text {
            std::fs::write(made.data.join(mcp::FILE), text).unwrap();
        }
        assert!(place.install(Kind::Browser, &origin, &Progress::default()).is_err());
        nothing(&place);
        assert_eq!(std::fs::read_to_string(made.data.join(mcp::FILE)).ok().as_deref(), text);
    }
    away(&made);
}

#[test]
fn a_released_app_that_does_not_know_its_certificate_takes_nothing() {
    let leaf = "0123456789abcdef0123456789abcdef01234567";
    for dev in [false, true] {
        assert_eq!(wanted("a.b", Some(leaf), dev).unwrap(), format!("-R=identifier \"a.b\" and certificate leaf = H\"{leaf}\""));
    }
    assert_eq!((wanted("a.b", None, false), wanted("a.b", None, true).as_deref()), (None, Some("-R=identifier \"a.b\"")));
}

/// A crash while Chrome's file is written leaves a half one beside it, in the person's own folder.
#[test]
fn a_half_written_file_for_chrome_goes_too() {
    let place = place("half-host");
    let origin = dev(&place);
    dev_archive(origin.folder.as_ref().unwrap(), Kind::Browser, "1.0.0", b"runs");
    place.install(Kind::Browser, &origin, &Progress::default()).unwrap();
    let hosts = place.host_file().parent().unwrap().to_owned();
    let others = ["com.example.other.json", "com.example.other.json.tmp"];
    for name in others.into_iter().chain([&*format!("{HOST_NAME}.json.tmp")]) {
        std::fs::write(hosts.join(name), "{").unwrap();
    }
    place.uninstall(Kind::Browser).unwrap();
    assert_eq!(all(&hosts), others, "those of others stay");
    // Alone it is a part that is left, and can go.
    std::fs::write(hosts.join(format!("{HOST_NAME}.json.tmp")), "{").unwrap();
    assert!(place.state(Kind::Browser).left);
    place.uninstall(Kind::Browser).unwrap();
    assert!(!place.state(Kind::Browser).left && all(&hosts) == others);
    away(&place);
}

/// A file that may not be written stops it before anything is fetched, and no half file stays beside it.
#[test]
fn a_file_that_may_only_be_read_is_said_before_the_download() {
    let place = place("read-only");
    let file = place.data.join(mcp::FILE);
    let only_read = |yes: bool| {
        let mut mode = std::fs::metadata(&file).unwrap().permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, if yes { 0o400 } else { 0o600 });
        #[cfg(windows)]
        mode.set_readonly(yes);
        std::fs::set_permissions(&file, mode).unwrap();
    };
    std::fs::write(&file, "# mine\n").unwrap();
    only_read(true);
    let net = Arc::new(Shelf::release("v2.0.0"));
    let origin = Origin { net: net.clone(), ..from(Shelf::default()) };
    let install = || place.install(Kind::Browser, &origin, &Progress::default());
    assert!(matches!(install(), Err(Trouble::Files(why)) if why.starts_with("mcp.toml: ")));
    assert!(net.asked.lock().unwrap().is_empty() && all(&place.data) == ["mcp.toml"]);
    // Once it is there: an update writes nothing into the file, and the switch says why it does nothing.
    only_read(false);
    install().unwrap();
    only_read(true);
    install().unwrap();
    let seen = place.state(Kind::Browser).server.unwrap();
    assert!(matches!(place.switch(Kind::Browser, &seen, "en"), Err(Trouble::Files(_))));
    assert!(matches!(place.uninstall(Kind::Browser), Err(Trouble::Files(_))) && place.state(Kind::Browser).version.is_some());
    assert_eq!(all(&place.data), ["extensions", "mcp.toml"]);
    only_read(false);
    place.uninstall(Kind::Browser).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# mine\n");
    away(&place);
}
