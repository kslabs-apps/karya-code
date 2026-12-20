//! None of these reads another app or makes the system ask: what needs the permission is not called here.

use super::*;
use crate::fake;

#[test]
fn texts_lists_and_errors_of_the_system_are_read() {
    let words = ["दूध 🥛", "", "x"].map(|t| Held::word(t).unwrap());
    let list = Held::list(&words).unwrap();
    assert_eq!(list.items(2).iter().map(|w| w.text().unwrap()).collect::<Vec<_>>(), ["दूध 🥛", ""]);
    assert!(list.text().is_none() && words[0].items(9).is_empty() && words[0].yes().is_none() && words[0].number().is_none() && words[0].boxed().is_none() && words[0].field("a").is_none());
    assert!(Held::word("a").unwrap() == Held::word("a").unwrap() && Held::word("a").unwrap() != words[0]);
    assert_eq!(Held::word(&"a".repeat(9_000)).unwrap().text().unwrap().len(), LONGEST as usize);
}

#[test]
fn places_and_errors_come_out_of_their_boxes() {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXValueCreate(kind: u32, from: *const c_void) -> Ref;
    }
    let (point, error) = ([3.5f64, -2.0], NO_VALUE);
    let (point, error) = unsafe { (Held::made(AXValueCreate(AX_POINT, (&raw const point).cast())).unwrap(), Held::made(AXValueCreate(AX_ERROR, (&raw const error).cast())).unwrap()) };
    assert_eq!((point.pair(AX_POINT), point.pair(AX_SIZE), point.error()), (Some([3.5, -2.0]), None, None));
    assert_eq!((error.error(), error.pair(AX_POINT)), (Some(NO_VALUE), None));
}

#[test]
fn an_app_is_known_by_its_bundle_and_a_browser_by_what_it_opens() {
    let edit = app_of(std::process::id() as i32, Path::new("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit")).unwrap();
    assert_eq!((edit.id.as_str(), edit.name.as_str(), edit.elevated, edit.browser), ("com.apple.TextEdit", "TextEdit", elevated(), false));
    assert!(app_of(1, Path::new("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit")).unwrap().elevated, "a program of the system's own user");
    assert!(app_of(1, Path::new("/usr/bin/true")).is_none() && app_of(1, Path::new("/nowhere/A.app/Contents/MacOS/A")).is_none());
    // A browser that is in no list.
    let folder = std::env::temp_dir().join(format!("karya-computer-{}", std::process::id())).join("New.app");
    std::fs::create_dir_all(folder.join("Contents/MacOS")).unwrap();
    std::fs::write(
        folder.join("Contents/Info.plist"),
        r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>org.example.new</string><key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>ftp</string><string>HTTPS</string></array></dict></array></dict></plist>"#,
    )
    .unwrap();
    let new = app_of(1, &folder.join("Contents/MacOS/New")).unwrap();
    assert!(new.browser && new.id == "org.example.new");
    std::fs::remove_dir_all(folder.parent().unwrap()).unwrap();
}

#[test]
fn running_programs_are_found_without_asking_them() {
    let me = std::process::id() as i32;
    assert_eq!(path_of(me).unwrap().canonicalize().unwrap(), std::env::current_exe().unwrap().canonicalize().unwrap());
    assert!(user_of(me).is_some() && path_of(-1).is_none() && user_of(-1).is_none());
    assert!(running().iter().all(|a| a.pid > 0 && !a.id.is_empty()));
}

#[test]
fn without_the_permission_it_says_so_and_what_is_not_built_too() {
    let mut mac = Mac::new().unwrap();
    assert_eq!(mac.ready(Need::Look).is_ok(), trusted());
    assert_eq!((mac.ready(Need::Act), mac.ready(Need::Picture)), (Err(Fault::Absent), Err(Fault::Absent)));
    assert!(matches!(mac.tree(1, 10), Err(Fault::Gone | Fault::NotPermitted(Need::Look))) && mac.again(1).is_err());
    assert_eq!((fault(NOT_PERMITTED), fault(NOT_THERE)), (Fault::NotPermitted(Need::Look), Fault::Gone));
}

#[test]
fn a_field_that_may_be_a_password_is_never_asked_for_its_value() {
    let named = |name: &str| Ok(name.to_owned());
    assert!(secure(Role::Field, &named("AXSecureTextField")) && !secure(Role::Field, &named("AXSearchField")));
    assert!(!secure(Role::Field, &Err(NO_VALUE)) && !secure(Role::Field, &Err(UNSUPPORTED)));
    assert!(secure(Role::Field, &Err(NO_ANSWER)) && !secure(Role::Text, &Err(NO_ANSWER)));
    assert_eq!((role_of("AXTextField", "AXSecureTextField"), role_of("AXRadioButton", "AXTabButton"), role_of("AXNew", "")), (Role::Field, Role::Tab, Role::Other));
}

/// A node is its number; each has the numbers that follow from `inside`.
fn walked(most: usize, until: Instant, inside: impl Fn(usize) -> Result<Vec<usize>, Fault>) -> Result<(Vec<usize>, Vec<usize>, bool), Fault> {
    let (found, whole) = walk(0, most, until, |n, _, depth| Ok((Element { depth, ..fake::element(*n as u64, Role::Group, "", Rect::default()) }, inside(*n)?)))?;
    let (numbers, depths) = found.into_iter().map(|(n, e)| (n, e.depth)).unzip();
    Ok((numbers, depths, whole))
}

#[test]
fn a_window_is_walked_from_the_top_and_always_ends() {
    let later = Instant::now() + Duration::from_secs(60);
    let small = |n| Ok(match n { 0 => vec![1, 4], 1 => vec![2, 3], _ => vec![] });
    assert_eq!(walked(9, later, small), Ok((vec![0, 1, 2, 3, 4], vec![0, 1, 2, 2, 1], true)));
    assert_eq!(walked(5, later, small).map(|w| w.2), Ok(true));
    assert_eq!(walked(3, later, small), Ok((vec![0, 1, 2], vec![0, 1, 2], false)));
    assert_eq!(walked(9, Instant::now(), small).map(|w| (w.0.len(), w.2)), Ok((0, false)));
    // An app that says it is inside itself.
    let (numbers, _, whole) = walked(1_000, later, |n| Ok(vec![n])).unwrap();
    assert!(numbers.len() == DEEPEST + 1 && !whole);
    let fails = |at: usize, fault: Fault| walked(9, later, move |n| if n == at { Err(fault.clone()) } else { small(n) });
    assert_eq!(fails(1, Fault::Gone), Ok((vec![0, 4], vec![0, 1], true)));
    assert_eq!(fails(1, super::fault(NO_ANSWER)).map(|w| w.2), Ok(false));
    assert_eq!((fails(0, Fault::Gone), fails(4, Fault::NotPermitted(Need::Look))), (Err(Fault::Gone), Err(Fault::NotPermitted(Need::Look))));
}
