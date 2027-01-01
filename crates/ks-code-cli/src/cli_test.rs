// issue: CD-174
#[test]
fn parallel_cli_talks_never_collide_on_door() {
    let typed = "/update-spec\n/spec\n# Dark mode\n/update-spec\n/lock\n/spec\n# Dark mode, for all\n/update-spec\nn\n/lock --update\ny\n/exit\n";
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|i| {
                scope.spawn(move || {
                    let here = std::env::temp_dir().join(format!("ks-code-cli-parallel-{}-{i}", std::process::id()));
                    let _ = std::fs::remove_dir_all(&here);
                    std::fs::create_dir_all(&here).unwrap();
                    let (code, said, _) = talk_in(&here, Fake::instant(), Ledger::in_memory().unwrap(), true, typed, Wish::default());
                    let saved = std::fs::read_to_string(here.join("specs/dark-mode.md")).unwrap();
                    let _ = std::fs::remove_dir_all(&here);
                    assert_eq!(code, 0, "{said}");
                    assert!(saved.contains("# Dark mode, for all"), "{saved}");
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
}
