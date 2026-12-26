//! With a made-up store that behaves as the Keychain did in the trial (Spec 44, section 11): a build reads what it made
//! itself, everything else asks. It can stop after any change, as when the app is killed there.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;

use ks_code_core::ledger::Locked;

use super::*;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

#[derive(Clone)]
struct Entry {
    /// The build that made it: only that one reads it without a question.
    maker: &'static str,
    note: String,
    secret: Vec<u8>,
}

#[derive(Default)]
struct Store {
    entries: RefCell<BTreeMap<String, Entry>>,
    build: Cell<&'static str>,
    /// The person's answer when they are asked.
    says_no: Cell<bool>,
    asked: Cell<usize>,
    /// Changes that still work; then the app is "killed".
    left: Cell<Option<usize>>,
    /// Every step, for its order.
    steps: RefCell<Vec<String>>,
    forgets: bool,
}

impl Store {
    fn as_build(&self, build: &'static str) -> &Store {
        self.build.set(build);
        self.left.set(None);
        self
    }

    fn put(&self, name: &str, maker: &'static str, note: &str, secret: &[u8]) {
        self.entries.borrow_mut().insert(name.into(), Entry { maker, note: note.into(), secret: secret.into() });
    }

    fn list(&self) -> Vec<String> {
        self.entries.borrow().keys().cloned().collect()
    }

    fn maker(&self, name: &str) -> Option<&'static str> {
        self.entries.borrow().get(name).map(|e| e.maker)
    }

    fn change(&self, step: String) -> Result<(), Failure> {
        match self.left.get() {
            Some(0) => return Err(Failure::Other("killed".into())),
            Some(n) => self.left.set(Some(n - 1)),
            None => {}
        }
        self.steps.borrow_mut().push(step);
        Ok(())
    }
}

impl Entries for Store {
    fn note(&self, name: &str) -> Result<Option<String>, Failure> {
        Ok(self.entries.borrow().get(name).map(|e| e.note.clone()))
    }

    fn read(&self, name: &str, ask: bool) -> Result<Option<Zeroizing<Vec<u8>>>, Failure> {
        let Some(entry) = self.entries.borrow().get(name).cloned() else { return Ok(None) };
        if entry.maker != self.build.get() {
            if !ask {
                return Err(Failure::Asks);
            }
            self.asked.set(self.asked.get() + 1);
            if self.says_no.get() {
                return Err(Failure::Denied);
            }
        }
        self.steps.borrow_mut().push(format!("read {name}"));
        Ok(Some(Zeroizing::new(entry.secret)))
    }

    fn add(&self, name: &str, note: &str, secret: &[u8]) -> Result<bool, Failure> {
        assert!(is_ours(name), "{name}");
        self.change(format!("add {name}"))?;
        if self.entries.borrow().contains_key(name) {
            return Ok(false);
        }
        if !self.forgets {
            self.put(name, self.build.get(), note, secret);
        }
        Ok(true)
    }

    fn remove(&self, name: &str) -> Result<(), Failure> {
        assert!(is_ours(name), "{name}");
        self.change(format!("remove {name}"))?;
        self.entries.borrow_mut().remove(name);
        Ok(())
    }

    fn names(&self, start: &str) -> Result<Vec<String>, Failure> {
        Ok(self.list().into_iter().filter(|n| n.starts_with(start)).collect())
    }
}

/// A ledger in a folder of its own whose key build A made, and the names of its entries.
struct World {
    folder: PathBuf,
    store: Store,
    key: Key,
    usual: String,
}

impl World {
    fn new(name: &str) -> World {
        let folder = std::env::temp_dir().join("aiDevTest").join(format!("ks-code-own-key-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let store = Store::default();
        store.build.set(A);
        let held = new_key(&store, A).unwrap();
        Locked::open(&folder).unwrap().unlock(&held).unwrap().add_project("p", None).unwrap();
        World { folder, store, usual: super::name(held.id()), key: held.key }
    }

    fn next(&self, build: &str) -> String {
        next_name(self.key.id(), build)
    }

    /// One start of a build as the app does it: the key, the ledger, and then the entries. How often it asked.
    fn start(&self, build: &'static str, waits: bool) -> (usize, Result<(), Failure>) {
        self.start_with(build, &|| waits)
    }

    fn start_with(&self, build: &'static str, waits: &dyn Fn() -> bool) -> (usize, Result<(), Failure>) {
        let before = self.store.asked.get();
        let left = self.store.left.get();
        self.store.as_build(build).left.set(left);
        let locked = Locked::open(&self.folder).unwrap();
        let proof = locked.proof().unwrap().unwrap();
        let held = match find(&self.store, &proof, build).unwrap() {
            Found::Key(held) => held,
            Found::Asks(entries) => ask(&self.store, &proof, &entries).unwrap(),
        };
        assert_eq!(held.secret(), self.key.secret());
        let ledger = locked.unlock(&held).unwrap();
        assert_eq!(ledger.projects().unwrap().len(), 1);
        let result = make_own(&self.store, ledger.is_owner(), &held, build, waits);
        (self.store.asked.get() - before, result)
    }

    /// Everything is in order for this build: one entry, its own, and no question.
    fn settled(&self, build: &'static str) {
        self.store.left.set(None);
        assert_eq!(self.start(build, false), (0, Ok(())));
        assert_eq!(self.store.list(), std::slice::from_ref(&self.usual));
        assert_eq!(self.store.maker(&self.usual), Some(build));
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_first_installation_and_its_later_starts_ask_nothing() {
    let world = World::new("first");
    world.settled(A);
    assert_eq!(world.store.asked.get(), 0);
}

#[test]
fn a_new_version_asks_once_and_then_never_again() {
    let world = World::new("once");
    assert_eq!(world.start(B, false), (1, Ok(())));
    world.settled(B);
    world.settled(B);
}

/// The key would be gone for good if the usual entry went before the second one was read back.
#[test]
fn the_usual_entry_goes_only_after_the_second_one_was_read_back() {
    let world = World::new("order");
    world.store.steps.borrow_mut().clear();
    world.start(B, false).1.unwrap();
    let (usual, next) = (&world.usual, world.next(B));
    let steps = world.store.steps.borrow();
    let expected = [
        format!("read {usual}"), format!("add {next}"), format!("read {next}"), format!("remove {usual}"),
        format!("add {usual}"), format!("read {usual}"), format!("remove {next}"),
    ];
    assert_eq!(*steps, expected);
}

/// Killed after each single change: the key is there after every one, and the next start puts all in order.
#[test]
fn stopped_after_any_change_the_chats_open_and_the_work_goes_on() {
    for changes in 0..5 {
        let world = World::new(&format!("killed-{changes}"));
        world.store.left.set(Some(changes));
        let (_, result) = world.start(B, false);
        assert_eq!(result.is_ok(), changes == 4, "{changes}: add, remove, add, remove");
        assert!(world.store.entries.borrow().values().any(|e| e.secret == world.key.secret()), "the key is there");
        world.store.left.set(None);
        let (asked, result) = world.start(B, false);
        assert_eq!((asked, result), (usize::from(changes == 0), Ok(())), "{changes}");
        world.settled(B);
    }
}

#[test]
fn stopped_after_writing_the_second_entry() {
    let world = World::new("row-1");
    world.store.left.set(Some(1));
    world.start(B, false).1.unwrap_err();
    assert_eq!(world.store.list(), [world.usual.clone(), world.next(B)]);
    world.store.left.set(None);
    assert_eq!(world.start(B, false), (0, Ok(())), "its own is taken");
    world.settled(B);
}

#[test]
fn stopped_after_removing_the_usual_entry() {
    let world = World::new("row-2");
    world.store.left.set(Some(2));
    world.start(B, false).1.unwrap_err();
    assert_eq!(world.store.list(), [world.next(B)]);
    world.store.left.set(None);
    assert_eq!(world.start(B, false), (0, Ok(())));
    world.settled(B);
}

#[test]
fn stopped_after_writing_the_usual_entry() {
    let world = World::new("row-3");
    world.store.left.set(Some(3));
    world.start(B, false).1.unwrap_err();
    assert_eq!(world.store.list(), [world.usual.clone(), world.next(B)]);
    assert_eq!(world.store.maker(&world.usual), Some(B));
    world.settled(B);
}

/// Version 1.6.1 knows only the usual name.
#[test]
fn back_to_the_previous_version_the_usual_entry_is_there() {
    let world = World::new("row-4");
    // An update that is not confirmed yet, also at several starts: the old version's entry is untouched, so its way back asks nothing.
    for _ in 0..2 {
        assert_eq!(world.start(B, true).1, Ok(()));
        assert_eq!(world.store.maker(&world.usual), Some(A));
    }
    world.settled_for_old(A, 0);
    // Confirmed: the old version by hand finds the usual name and asks once.
    assert_eq!(world.start(B, false), (0, Ok(())));
    world.settled_for_old(A, 1);
}

impl World {
    /// What 1.6.1 does: it reads the usual entry and changes nothing.
    fn settled_for_old(&self, build: &'static str, asks: usize) {
        let before = self.store.asked.get();
        let secret = self.store.as_build(build).read(&self.usual, true).unwrap().unwrap();
        assert_eq!(secret[..], self.key.secret()[..]);
        assert_eq!(self.store.asked.get() - before, asks);
    }
}

#[test]
fn of_two_copies_only_the_one_with_the_lock_changes_entries() {
    let world = World::new("row-5");
    let owner = Locked::open(&world.folder).unwrap().unlock(&world.key).unwrap();
    assert!(owner.is_owner());
    assert_eq!(world.start(B, false), (1, Ok(())));
    assert_eq!((world.store.list(), world.store.maker(&world.usual)), (vec![world.usual.clone()], Some(A)));
    drop(owner);
    assert_eq!(world.start(B, false), (1, Ok(())));
    world.settled(B);
}

/// The added row: 1.6.1 finds nothing under the usual name then and says so; the newer version opens the chats again,
/// also when it is another build than the one that was stopped.
#[test]
fn stopped_without_a_usual_entry_and_gone_back_the_key_is_still_in_the_second_one() {
    let world = World::new("row-6");
    world.store.left.set(Some(2));
    world.start(B, false).1.unwrap_err();
    assert_eq!(world.store.as_build(A).read(&world.usual, true), Ok(None), "1.6.1 finds nothing, and makes nothing");
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
    assert_eq!(world.start(C, false), (1, Ok(())));
    world.settled(C);
}

/// Guard 1 of section 12.
#[test]
fn a_second_entry_that_does_not_open_the_ledger_is_passed_over_and_removed() {
    // Damaged, or written by somebody else, who gave it this build's note.
    for (maker, asks) in [(B, 0), ("somebody", 0)] {
        let world = World::new(&format!("bad-{maker}"));
        world.settled(A);
        world.store.put(&world.next(A), if maker == B { A } else { maker }, A, &[9; 32]);
        world.store.steps.borrow_mut().clear();
        assert_eq!(world.start(A, false), (asks, Ok(())));
        assert_eq!(world.store.list(), std::slice::from_ref(&world.usual));
        assert!(!world.store.steps.borrow().iter().any(|s| *s == format!("remove {}", world.usual) || *s == format!("add {}", world.usual)), "the usual entry is untouched");
    }
    // The same at the first start after an update: the usual entry is asked for, and nothing is lost.
    let world = World::new("bad-update");
    world.store.put(&world.next(B), B, B, &[9; 32]);
    assert_eq!(world.start(B, true), (1, Ok(())));
    assert_eq!(world.store.maker(&world.usual), Some(A));
    world.settled(B);
}

/// Guard 4: with the update confirmed at last, once and again.
#[test]
fn an_update_asks_nothing_and_the_usual_entry_waits_for_its_confirmation() {
    let world = World::new("update");
    for (old, new) in [(A, B), (B, A), (A, B)] {
        world.store.as_build(new);
        assert!(take(&world.store, &message(&world.key).unwrap()[..], new));
        assert!(take(&world.store, &message(&world.key).unwrap()[..], new), "an update that is tried again");
        assert_eq!(world.start(new, true), (0, Ok(())));
        assert_eq!(world.store.maker(&world.usual), Some(old), "still the old version's");
        assert_eq!(world.start(new, true), (0, Ok(())));
        assert_eq!(world.store.maker(&world.usual), Some(old));
        world.settled(new);
        world.settled(new);
    }
}

#[test]
fn what_stopped_updates_left_goes_and_nothing_of_another_ledger() {
    let world = World::new("leftovers");
    let left = [world.next("111111111111"), world.next("222222222222")];
    for name in &left {
        world.store.put(name, "gone", "gone", world.key.secret());
    }
    let others = [format!("{}/next-111111111111", super::name(&"f".repeat(32))), world.usual.replace(crate::settings::APP_ID, "com.other.app") + "/next-111111111111"];
    for name in &others {
        world.store.put(name, "gone", "gone", b"another");
    }
    // Not before the usual entry is this build's own.
    assert_eq!(world.start(B, true).1, Ok(()));
    assert!(left.iter().all(|n| world.store.list().contains(n)));
    assert_eq!(world.start(B, false).1, Ok(()));
    let list = world.store.list();
    assert!(!left.iter().any(|n| list.contains(n)) && others.iter().all(|n| list.contains(n)), "{list:?}");
    assert_eq!(list.len(), 3);
}

/// The work on the entries goes on beside the window, so an update can begin at any point of it. First the updater
/// says so, then its version makes an entry.
#[test]
fn an_update_that_begins_meanwhile_keeps_its_entry_and_the_way_back() {
    // Before which look at the update it begins; with this version's own entry in place, and after an update to it.
    for (first, begins) in [(A, 0), (A, 1), (B, 0), (B, 1), (B, 2)] {
        let world = World::new(&format!("meanwhile-{first}-{begins}"));
        for left in ["111111111111", "222222222222"] {
            world.store.put(&world.next(left), "gone", "gone", world.key.secret());
        }
        let looks = Cell::new(0);
        let new = world.next(C);
        let waits = || {
            let look = looks.replace(looks.get() + 1);
            if look == begins {
                world.store.put(&new, C, C, world.key.secret());
            }
            look >= begins
        };
        let before = world.store.maker(&world.usual);
        assert_eq!(world.start_with(first, &waits).1, Ok(()));
        assert!(looks.get() > begins, "it began");
        assert_eq!(world.store.maker(&new), Some(C), "{first} {begins}");
        if first == B && begins == 0 {
            assert_eq!(world.store.maker(&world.usual), before, "the way back");
        }
        // This version, if the update comes back, and the new one: neither has to ask.
        assert_eq!(world.start(first, true).0, 0);
        assert_eq!(world.start(C, false), (0, Ok(())));
        world.settled(C);
    }
}

/// The new version got the key, did not start, and the updater put this one back.
#[test]
fn what_an_update_that_came_back_left_goes_at_the_next_start() {
    let world = World::new("came-back");
    world.store.put(&world.next(B), B, B, world.key.secret());
    assert_eq!(world.start(A, true), (0, Ok(())));
    assert!(world.store.list().contains(&world.next(B)), "the update is not over");
    assert_eq!(world.start(A, false), (0, Ok(())));
    assert_eq!(world.store.list(), std::slice::from_ref(&world.usual));
    world.settled(A);
}

#[test]
fn a_no_is_said_and_changes_nothing() {
    let world = World::new("no");
    let proof = Locked::open(&world.folder).unwrap().proof().unwrap().unwrap();
    world.store.as_build(B).says_no.set(true);
    let Found::Asks(entries) = find(&world.store, &proof, B).unwrap() else { panic!("it asks") };
    assert_eq!(world.store.asked.get(), 0, "looking asks nothing");
    assert_eq!(ask(&world.store, &proof, &entries).err(), Some(NoKey::Denied));
    assert_eq!((world.store.asked.get(), world.store.list(), world.store.maker(&world.usual)), (1, vec![world.usual.clone()], Some(A)));
    // Try again.
    world.store.says_no.set(false);
    assert_eq!(world.start(B, false), (1, Ok(())));
    world.settled(B);
}

#[test]
fn without_any_entry_the_key_is_missing_and_none_is_made() {
    let world = World::new("missing");
    world.store.entries.borrow_mut().clear();
    let proof = Locked::open(&world.folder).unwrap().proof().unwrap().unwrap();
    assert_eq!(find(&world.store, &proof, A).err(), Some(NoKey::Missing));
    assert!(world.store.list().is_empty());
}

#[test]
fn a_store_that_forgets_is_not_trusted() {
    let store = Store { forgets: true, ..Store::default() };
    assert!(matches!(new_key(&store, A), Err(NoKey::Refused(why)) if why.contains("did not keep")));
}

#[test]
fn only_an_id_and_a_key_are_taken_and_never_under_the_usual_name() {
    let store = Store::default();
    store.as_build(B);
    let key = Key::generate().unwrap();
    let good = message(&key).unwrap();
    for bad in [&good[..64], &[&good[..], b"x"].concat(), b"", &[b"../", &good[3..]].concat(), &[&good[..32], b" ", &good[33..]].concat()] {
        assert!(!take(&store, bad, B));
    }
    assert!(!take(&store, &good[..], ""), "a program without a signature");
    assert!(store.list().is_empty());
    assert!(take(&store, &good[..], B));
    assert_eq!(store.list(), [next_name(key.id(), B)]);
    // Another key under the same id: the first one stays, and this one is not taken.
    let other = Key::new(key.id(), &[1; 32]).unwrap();
    assert!(!take(&store, &message(&other).unwrap()[..], B));
    assert_eq!(store.entries.borrow()[&next_name(key.id(), B)].secret, key.secret());
}

#[test]
fn only_this_variants_names_are_touched() {
    let usual = super::name(&"0a".repeat(16));
    assert!(is_ours(&usual) && is_ours(&next_name(&"0a".repeat(16), A)));
    let other = if crate::settings::APP_ID == "com.ks.code" { "com.ks.code.dev" } else { "com.ks.code" };
    for bad in [
        super::name(""), super::name("short"), super::name(&"0A".repeat(16)), format!("{usual}/"), format!("{usual}/next-"), format!("{usual}/next-xyz"),
        format!("{usual}/next-{A}"), format!("{usual} -a"), format!("-{usual}"), usual.replace(crate::settings::APP_ID, other), "github.com".into(), String::new(),
    ] {
        assert!(!is_ours(&bad), "{bad}");
    }
}
