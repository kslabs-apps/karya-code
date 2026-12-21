//! What one message may cost, whatever the other computer puts into it. Alone in this program, since the
//! count is of all memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use ks_code_connected_wire::{LARGEST_MESSAGE, Message};

struct Counted;
static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: everything is passed on to the system's allocator as it came.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MOST.fetch_max(NOW.fetch_add(layout.size(), SeqCst) + layout.size(), SeqCst);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), SeqCst);
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static MEMORY: Counted = Counted;

/// A message of the largest size with `part` in it as often as it fits, and whether it may be read.
fn cost(before: &str, part: &str, after: &str) -> (bool, usize) {
    let count = (LARGEST_MESSAGE - before.len() - after.len()) / part.len();
    let mut json = before.to_owned();
    json.extend(std::iter::repeat_n(part, count));
    json.truncate(json.len() - usize::from(part.ends_with(',')));
    json.push_str(after);
    let start = NOW.load(SeqCst);
    MOST.store(start, SeqCst);
    let read = Message::read(json.as_bytes()).is_ok();
    (read, MOST.load(SeqCst) - start)
}

#[test]
fn a_message_takes_little_more_memory_than_its_size() {
    let event = r#"{"at_ms":0,"version":1,"payload":""},"#;
    for (before, part, after, fine) in [
        (r#"{"say":"stop","thread":["#, "0,", "]}", false),
        (r#"{"say":"stop","thread":"t","more":["#, "{},", "]}", false),
        (r#"{"say":"stop","#, r#""a":0,"#, "}", false),
        (r#"{"say":"offer","threads":[],"more":false,"projects":["#, r#"{"id":"a","name":""},"#, "]}", false),
        (r#"{"say":"events","thread":"t","events":["#, event, "]}", false),
        (r#"{"say":"live","thread":"t","turn":"t","from":0,"text":""#, "x", r#""}"#, true),
        (r#"{"say":"live","thread":"t","turn":"t","from":0,"text":""#, r"\n", r#""}"#, true),
    ] {
        let (read, most) = cost(before, part, after);
        assert_eq!(read, fine, "{before}");
        assert!(most <= 3 * LARGEST_MESSAGE, "{before} {part}: {} MB", most >> 20);
    }
}
