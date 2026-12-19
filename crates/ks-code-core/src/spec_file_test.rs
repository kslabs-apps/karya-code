// A test of spec_file.rs with several writers at one moment.
use super::*;

// issue: CD-015
#[test]
fn updates_at_the_same_moment_never_share_a_file() {
    let folder = std::env::temp_dir().join(format!("ks-code-spec-same-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("a.md");
    fs::write(&file, "first").unwrap();
    let texts: Vec<String> = (0..8).map(|n| n.to_string().repeat(20_000)).collect();
    for _ in 0..10 {
        std::thread::scope(|s| {
            for text in &texts {
                s.spawn(|| replace(&file, text).unwrap());
            }
        });
        assert!(texts.contains(&fs::read_to_string(&file).unwrap()), "one of them, whole");
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "nothing is left beside it");
    let _ = fs::remove_dir_all(&folder);
}
