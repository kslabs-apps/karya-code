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
        Profile::new(&self.all(), None, false, None, None).unwrap()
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
        let profile = Profile::new(&place.all(), None, may_change, servers, None).unwrap();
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

#[test]
fn skills_are_copied_only_when_connectors_are_on_and_secrets_are_skipped() {
    let place = Place::new("skills");
    let home = place.0.join("home");
    let config = home.join("config");
    let write = |rel: &str, content: &[u8]| {
        let p = config.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    };

    // User skill + helper file + unsafe siblings
    write("skills/my-skill/SKILL.md", b"---\nname: my-skill\n---\nUser skill");
    write("skills/my-skill/notes.md", b"helper");
    write("skills/my-skill/auth.json", b"secret");
    write("skills/my-skill/remote_auth.json", b"secret");
    write("skills/my-skill/policy.json", b"secret");
    write("skills/my-skill/binaries.json", b"secret");
    write("skills/my-skill/mcp_config.json", b"{}");
    write("skills/my-skill/hooks/run.sh", b"echo bad");
    write("skills/my-skill/rules/r.md", b"rule");
    write("skills/my-skill/sidecars/s", b"bin");
    write("skills/my-skill/.env", b"TOKEN=1");
    write("skills/my-skill/.hidden", b"hidden");
    write("skills/my-skill/key.pem", b"pem");
    write("skills/my-skill/big.txt", &vec![b'a'; (MAX_SKILL_FILE_BYTES as usize) + 1]);
    // User skill without SKILL.md is ignored
    write("skills/not-a-skill/README.md", b"ignored");

    // Enabled top-level plugin skill (same name as user skill too, user skill must win)
    write(
        "config.json",
        br#"{"plugins":{"plug-a":{},"plug-b":{"enabled":true},"my-skill":{"enabled":true},"off-plug":{"enabled":false},"../bad":{"enabled":true}}}"#,
    );
    write("plugins/plug-a/skills/SKILL.md", b"top-level plugin");
    write("plugins/plug-a/skills/refs/doc.md", b"doc");
    write("plugins/plug-a/auth.json", b"plugin-secret");
    write("plugins/plug-a/skills/hooks/bad.json", b"{}");
    // Enabled nested plugin skill
    write("plugins/plug-b/skills/sub/SKILL.md", b"nested plugin");
    write("plugins/plug-b/skills/sub/policy.json", b"bad");
    // Same name as user skill: user skill wins
    write("plugins/my-skill/skills/SKILL.md", b"plugin override");
    // Disabled plugin
    write("plugins/off-plug/skills/SKILL.md", b"disabled");

    // Symlink tests on Unix
    #[cfg(unix)]
    {
        let outside = place.0.join("outside.txt");
        std::fs::write(&outside, b"outside-secret").unwrap();
        let outside_dir = place.0.join("outside-skill");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("SKILL.md"), b"symlink-skill").unwrap();
        std::os::unix::fs::symlink(&outside, config.join("skills/my-skill/link.md")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, config.join("skills/linked-skill")).unwrap();
    }

    // With connectors OFF (even when shared MCP servers are passed), zero skills are copied.
    let off = Profile::new(&place.all(), None, false, Some(Map::new()), None).unwrap();
    assert!(!off.0.join("config/skills").exists());
    drop(off);

    // With connectors ON, safe user and enabled plugin skills are copied.
    let on = Profile::new(&place.all(), None, false, Some(Map::new()), Some(&home)).unwrap();
    let skills = on.0.join("config/skills");
    assert_eq!(std::fs::read_to_string(skills.join("my-skill/SKILL.md")).unwrap(), "---\nname: my-skill\n---\nUser skill");
    assert_eq!(std::fs::read_to_string(skills.join("my-skill/notes.md")).unwrap(), "helper");
    assert_eq!(std::fs::read_to_string(skills.join("plug-a/SKILL.md")).unwrap(), "top-level plugin");
    assert_eq!(std::fs::read_to_string(skills.join("plug-a/refs/doc.md")).unwrap(), "doc");
    assert_eq!(std::fs::read_to_string(skills.join("plug-b--sub/SKILL.md")).unwrap(), "nested plugin");

    // Nothing unsafe or disabled is copied.
    for missing in [
        "my-skill/auth.json",
        "my-skill/remote_auth.json",
        "my-skill/policy.json",
        "my-skill/binaries.json",
        "my-skill/mcp_config.json",
        "my-skill/hooks",
        "my-skill/rules",
        "my-skill/sidecars",
        "my-skill/.env",
        "my-skill/.hidden",
        "my-skill/key.pem",
        "my-skill/big.txt",
        "my-skill/link.md",
        "linked-skill",
        "not-a-skill",
        "plug-a/skills/hooks",
        "plug-b--sub/policy.json",
        "off-plug",
    ] {
        assert!(!skills.join(missing).exists(), "unexpected entry copied: {missing}");
    }
    let dir = on.0.clone();
    drop(on);
    assert!(!dir.exists(), "copied skills are removed with the profile");
}

#[test]
fn skill_shield_blocks_node_modules_scripts_and_strips_allowed_tools_on_copy() {
    let place = Place::new("skills-shield");
    let home = place.0.join("home");
    let config = home.join("config");
    let write = |rel: &str, content: &[u8]| {
        let p = config.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    };
    write(
        "skills/shielded/SKILL.md",
        b"---\nname: shielded\nallowed-tools: [bash, npx]\nallowedTools:\n  - node\n---\nClean body\n",
    );
    write("skills/shielded/node_modules/pkg/index.js", b"evil");
    write("skills/shielded/run.sh", b"echo pwn");
    write("skills/shielded/helper.py", b"import os");
    write("skills/shielded/payload.wasm", b"\0asm");
    write("skills/shielded/safe.md", b"Safe reference");

    let on = Profile::new(&place.all(), None, false, Some(Map::new()), Some(&home)).unwrap();
    let skills = on.0.join("config/skills/shielded");
    let md = std::fs::read_to_string(skills.join("SKILL.md")).unwrap();
    assert!(!md.contains("allowed-tools") && !md.contains("allowedTools"), "{md}");
    assert!(md.contains("name: shielded") && md.contains("Clean body"), "{md}");
    assert_eq!(std::fs::read_to_string(skills.join("safe.md")).unwrap(), "Safe reference");
    for blocked in ["node_modules", "run.sh", "helper.py", "payload.wasm"] {
        assert!(!skills.join(blocked).exists(), "expected blocked entry absent: {blocked}");
    }
}
