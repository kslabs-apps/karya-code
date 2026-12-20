//! The part that Chrome starts. It lives as long as the person has given a tab: it passes the calls of the other
//! part on to the extension, after the rules, and the answers back.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::approvals::{self, Approvals};
use crate::link::{self, Answer, Home, Stream, Wish};
use crate::message::{Call, FromChrome, ToChrome, VERSION, heard};
use crate::policy::Policy;
use crate::{frame, lock};

/// The longest that the extension may take. A page that hangs does not answer at all.
const TO_DO_IT: Duration = Duration::from_secs(60);
/// Each call may have a second line beside it, with its approval.
const MOST_CALLERS: usize = 48;

struct Host<W> {
    home: Home,
    approvals: Approvals,
    policy: Mutex<Policy>,
    output: Mutex<W>,
    /// Who waits for which call.
    waiting: Mutex<HashMap<u64, Sender<Answer>>>,
    last: AtomicU64,
    callers: AtomicUsize,
}

/// Serves until Chrome closes the input, which it does when the person stops it, or when Chrome ends.
pub fn serve(input: &mut impl Read, mut output: impl Write + Send + 'static, folder: &Path) -> io::Result<()> {
    let first = frame::read(input).map_err(io::Error::other)?;
    if !first.is_some_and(|f| matches!(heard(&f), Some(FromChrome::Hello { .. }))) {
        return Err(io::Error::other("the extension is of another version"));
    }
    let Some(home) = Home::open(folder)? else { return say(&mut output, &ToChrome::Busy {}) };
    say(&mut output, &ToChrome::Welcome { v: VERSION })?;
    let host = Arc::new(Host { home, approvals: Default::default(), policy: Default::default(), output: Mutex::new(output), waiting: Default::default(), last: AtomicU64::new(0), callers: AtomicUsize::new(0) });
    let door = Arc::clone(&host);
    std::thread::spawn(move || door.take_callers());
    let ended = host.listen(input);
    // The thread at the door still holds the host, so its file and socket would stay.
    host.home.leave();
    ended
}

fn say(output: &mut impl Write, message: &ToChrome) -> io::Result<()> {
    frame::write(output, &serde_json::to_vec(message)?).map_err(io::Error::other)
}

impl<W: Write + Send + 'static> Host<W> {
    /// What the extension says. Anything that is not understood ends the host: nothing is guessed.
    fn listen(&self, input: &mut impl Read) -> io::Result<()> {
        while let Some(body) = frame::read(input).map_err(io::Error::other)? {
            let (id, answer) = match heard(&body) {
                Some(FromChrome::State { sites, tabs, stopped }) => {
                    lock(&self.policy).now(&sites, tabs, stopped);
                    continue;
                }
                Some(FromChrome::Done { id, result }) => (id, Answer::Done(result)),
                Some(FromChrome::Refused { id, why }) => (id, Answer::Refused(why)),
                Some(FromChrome::Hello { .. }) | None => return Err(io::Error::other("the extension said something unknown")),
            };
            // Nobody may wait any more.
            if let Some(caller) = lock(&self.waiting).remove(&id) {
                let _ = caller.send(answer);
            }
        }
        Ok(())
    }

    fn take_callers(self: Arc<Self>) {
        while let Ok(mut caller) = self.home.accept() {
            if self.callers.fetch_add(1, Ordering::Relaxed) >= MOST_CALLERS {
                self.callers.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let host = Arc::clone(&self);
            std::thread::spawn(move || {
                let answer = match host.home.hear(&mut caller) {
                    // Before anything else: not even the list of tabs is there for who was not approved.
                    Some((answer, Wish::Call(call))) if !host.approvals.take(&answer, &call) => Some(Answer::Refused("not_approved".into())),
                    Some((_, Wish::Call(call))) => host.run(&call, &mut caller),
                    Some((answer, Wish::Approve(call))) => host.approved(answer, call, &mut caller),
                    None => None,
                };
                if let Some(answer) = answer {
                    let _ = link::answer(&mut caller, &answer);
                }
                host.callers.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    /// Keeps the approval while its app is there. An answer only when it is not taken.
    fn approved(&self, answer: String, call: Call, app: &mut Stream) -> Option<Answer> {
        if !app.is_app() {
            return Some(Answer::Refused("not_the_app".into()));
        }
        let until = Instant::now() + approvals::FOR;
        let Some(number) = self.approvals.add(answer, call, until) else { return Some(Answer::Refused("busy".into())) };
        if link::noted(app).is_ok() {
            while self.approvals.has(number) && Instant::now() < until && !link::left_in(app, Duration::from_millis(5)) {}
        }
        self.approvals.drop(number);
        None
    }

    /// `None` when the caller left meanwhile.
    fn run(&self, call: &Call, caller: &mut Stream) -> Option<Answer> {
        {
            let policy = lock(&self.policy);
            if let Err(no) = policy.check(call) {
                return Some(Answer::Refused(no.word().into()));
            }
            if matches!(call, Call::Tabs {}) {
                return Some(Answer::Done(serde_json::json!(policy.tabs())));
            }
        }
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let (tell, told) = channel();
        lock(&self.waiting).insert(id, tell);
        if say(&mut *lock(&self.output), &ToChrome::Call { id, call: call.clone() }).is_err() {
            return Some(Answer::Refused("ended".into()));
        }
        let until = Instant::now() + TO_DO_IT;
        loop {
            match told.recv_timeout(Duration::from_millis(10)) {
                Ok(answer) => return Some(answer),
                Err(RecvTimeoutError::Disconnected) => return Some(Answer::Refused("ended".into())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let (late, gone) = (Instant::now() > until, link::left(caller));
            if late || gone {
                lock(&self.waiting).remove(&id);
                let _ = say(&mut *lock(&self.output), &ToChrome::Cancel { id });
                return late.then(|| Answer::Refused("slow".into()));
            }
        }
    }
}
