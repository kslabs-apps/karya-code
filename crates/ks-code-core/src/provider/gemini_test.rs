// Tests of the profiles in gemini.rs, on every system. No program runs.
use super::*;

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let folder = std::env::temp_dir().join(format!("ks-code-profiles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Place(folder)
    }

    fn all(&self) -> PathBuf {
        self.0.join("antigravity")
    }

    fn profile(&self) -> Profile {
        Profile::new(&self.all(), None, false, None).unwrap()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// issue: CD-013
#[test]
fn what_a_crash_left_goes_with_the_next_question_and_what_is_in_use_stays() {
    let place = Place::new("crash");
    let running = place.profile();
    let settings = running.0.join("antigravity-cli/settings.json");
    // As a killed app leaves it: the file is there, and nobody holds it.
    let left = place.all().join("1-0");
    std::fs::create_dir_all(left.join("config")).unwrap();
    std::fs::write(left.join("config/mcp_config.json"), "a key").unwrap();
    std::fs::write(left.join(IN_USE), "").unwrap();
    // Of an app before 1.0.2, which may still run.
    let older = place.all().join("1-1");
    std::fs::create_dir_all(&older).unwrap();
    let next = place.profile();
    assert!(!left.exists() && older.exists() && settings.exists() && next.0 != running.0);
    let (a, b) = (running.0.clone(), next.0.clone());
    drop((running, next));
    assert!(!a.exists() && !b.exists(), "nothing of an answer stays");
}

// issue: CD-013
#[test]
fn many_at_once_never_take_each_others_profile() {
    let place = Place::new("many");
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    let profile = place.profile();
                    std::thread::yield_now();
                    assert!(profile.0.join("antigravity-cli/settings.json").exists() && profile.empty().exists());
                }
            });
        }
    });
    assert_eq!(std::fs::read_dir(place.all()).unwrap().count(), 0);
}

// issue: CD-014
#[test]
fn tools_of_servers_are_refused_in_every_way_of_working_unless_they_are_turned_on() {
    let place = Place::new("rules");
    for (may_change, servers, rule) in [(false, None, "deny"), (true, None, "deny"), (false, Some(Map::new()), "ask"), (true, Some(Map::new()), "ask")] {
        let profile = Profile::new(&place.all(), None, may_change, servers).unwrap();
        let settings: Value = serde_json::from_slice(&std::fs::read(profile.0.join("antigravity-cli/settings.json")).unwrap()).unwrap();
        for list in ["ask", "deny"] {
            let rules = settings["permissions"][list].as_array().unwrap();
            assert_eq!(rules.contains(&OF_SERVERS.into()), list == rule, "{may_change} {settings}");
            assert_eq!(rules.contains(&"write_file(*)".into()), list == if may_change { "ask" } else { "deny" }, "{may_change} {settings}");
        }
    }
}

// issue: CD-017
#[test]
fn a_tool_of_a_server_that_was_not_given_is_never_asked_about() {
    let of = |server: &str| serde_json::json!({ "ServerName": server, "ToolName": "look", "Arguments": {} });
    let shared = ["shared-tickets".to_owned()];
    for may_change in [false, true] {
        assert!(!may_ask(&of("x"), may_change, false, &shared) && !may_ask(&of("shared-tickets"), may_change, false, &[]));
        assert!(may_ask(&of("shared-tickets"), may_change, false, &shared) && may_ask(&of("x"), may_change, true, &[]));
        assert_eq!(may_ask(&serde_json::json!({ "command": "ls" }), may_change, true, &shared), may_change);
    }
}
