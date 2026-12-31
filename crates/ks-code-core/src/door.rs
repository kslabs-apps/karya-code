//! Local viewer door (`Spec 28 §§4–5, 7`).
//!
//! Whichever program owns an answer (the desktop app or a `karya` terminal running locally) opens a
//! user-only local link via [`crate::link`]: `<data>/live.sock` (`0600` in a `0700` dir) on Unix,
//! or a hashed user-only named pipe on Windows. No network port and no new crate.
//!
//! Every viewer receives a [`DoorSnapshot`] followed by sequenced [`DoorDelta`] events pushed over
//! a bounded per-viewer queue. A slow or stuck viewer drops old deltas, receives a [`DoorServerMsg::Lagged`]
//! notice plus a fresh snapshot, and never stalls the owning process.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use ks_utility::sha256::Sha256;
use serde::{Deserialize, Serialize};

use crate::attention::{AnswerFrom, AnswerOutcome, AnswerReply, AttentionHub, Waiting};
use crate::ledger::{ProjectId, ThreadId};
use crate::link::{self, Listener, Stream};

/// Wire protocol version for the viewer door.
pub const PROTOCOL_VERSION: u32 = 1;
/// Unix domain socket filename inside `<data>/`.
pub const SOCKET_NAME: &str = "live.sock";
/// Windows named pipe prefix; the suffix is derived from `<data>/` so DEV and prod never collide.
pub const PIPE_PREFIX: &str = r"\\.\pipe\karya-live-";
/// Maximum single JSON line accepted over the door (1 MiB).
pub const MAX_LINE_BYTES: usize = 1 << 20;
/// Default bounded event queue capacity per viewer.
pub const DEFAULT_QUEUE_CAPACITY: usize = 256;
/// Default bounded delta history ring for `Subscribe { after_seq }` catch-up.
pub const DEFAULT_HISTORY_CAPACITY: usize = 256;
/// Default bounded idempotency window for `cmd_id`.
pub const DEFAULT_SEEN_COMMANDS: usize = 1024;
/// Maximum simultaneous viewers attached to one owner.
pub const MAX_VIEWERS: usize = 32;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Unix socket path inside `data_dir`.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_NAME)
}

/// Deterministic Windows named-pipe name hashed from `data_dir` so DEV and prod never collide.
pub fn pipe_name(data_dir: &Path) -> String {
    let key = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut h = Sha256::new();
    h.update(b"karya-live-door-v1\0");
    h.update(key.to_string_lossy().as_bytes());
    let digest = h.finish();
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{PIPE_PREFIX}{hex}")
}

/// Human-readable endpoint location for `data_dir`.
pub fn endpoint_for(data_dir: &Path) -> String {
    if cfg!(windows) {
        pipe_name(data_dir)
    } else {
        socket_path(data_dir).to_string_lossy().into_owned()
    }
}

/// Generates a fresh 128-bit hex command id for idempotent door requests.
pub fn new_cmd_id() -> String {
    link::random_hex_16().unwrap_or_else(|_| format!("{:016x}", crate::attention::now_ms()))
}

/// Which program currently owns the running answer behind the door.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoorOwnerKind {
    App,
    Terminal,
}

impl DoorOwnerKind {
    /// Label used when telling another viewer where a question was answered.
    pub fn answer_from(self) -> AnswerFrom {
        match self {
            DoorOwnerKind::App => if cfg!(windows) { AnswerFrom::Windows } else { AnswerFrom::Mac },
            DoorOwnerKind::Terminal => AnswerFrom::Terminal,
        }
    }
}

/// Initial handshake sent by a connecting viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorHello {
    pub protocol_version: u32,
    pub app_version: String,
}

/// Handshake info returned by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeInfo {
    pub protocol_version: u32,
    pub app_version: String,
    pub owner: DoorOwnerKind,
    pub list_only: bool,
    pub notice: Option<String>,
}

/// One open, running, or waiting conversation shown in the list / picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorConversationSummary {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_folder: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub trust_label: String,
    pub running: bool,
    pub waiting_count: usize,
    pub updated_ms: u64,
}

/// Snapshot sent immediately on join / catch-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorSnapshot {
    pub owner: DoorOwnerKind,
    pub seq: u64,
    pub conversations: Vec<DoorConversationSummary>,
    pub waiting: Vec<Waiting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_thread: Option<ThreadId>,
    #[serde(default)]
    pub active_text: String,
    #[serde(default)]
    pub active_running: bool,
    #[serde(default)]
    pub recent_lines: Vec<String>,
}

/// Sequenced incremental event pushed to viewers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorDelta {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub kind: DoorDeltaKind,
}

/// Payload variants of [`DoorDelta`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DoorDeltaKind {
    Text { text: String },
    ToolStarted { id: String, name: String, input: String },
    ToolEnded { id: String, good: bool },
    WaitingAdded { waiting: Box<Waiting> },
    WaitingAnswered { thread_id: ThreadId, id: String, by: AnswerFrom, message: String },
    WaitingGone { thread_id: ThreadId, ask_id: String },
    TurnStarted { thread_id: ThreadId, model: Option<String>, trust_label: String },
    TurnEnded { thread_id: ThreadId, outcome: String },
    TrustChanged { thread_id: ThreadId, trust_label: String },
    ConversationsChanged,
}

/// Result status returned for a back-channel command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommandStatus {
    Ok,
    Duplicate,
    AlreadyAnswered { by: AnswerFrom, message: String },
    NotFound,
    Refused { reason: String },
}

/// Commands sent from a viewer back to the owning process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DoorCommand {
    List,
    Subscribe {
        thread_id: ThreadId,
        #[serde(default)]
        after_seq: u64,
    },
    Send {
        cmd_id: String,
        thread_id: ThreadId,
        text: String,
    },
    Answer {
        cmd_id: String,
        thread_id: ThreadId,
        ask_id: String,
        reply: AnswerReply,
    },
    Stop {
        cmd_id: String,
        thread_id: ThreadId,
    },
    BypassOff {
        cmd_id: String,
        thread_id: ThreadId,
    },
    OpenFolder {
        cmd_id: String,
        path: String,
    },
}

impl DoorCommand {
    fn cmd_id(&self) -> Option<&str> {
        match self {
            DoorCommand::List | DoorCommand::Subscribe { .. } => None,
            DoorCommand::Send { cmd_id, .. }
            | DoorCommand::Answer { cmd_id, .. }
            | DoorCommand::Stop { cmd_id, .. }
            | DoorCommand::BypassOff { cmd_id, .. }
            | DoorCommand::OpenFolder { cmd_id, .. } => Some(cmd_id.as_str()),
        }
    }
}

/// Messages sent from the owning process to a viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum DoorServerMsg {
    Welcome {
        protocol_version: u32,
        app_version: String,
        owner: DoorOwnerKind,
        list_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<String>,
    },
    Snapshot {
        snapshot: DoorSnapshot,
    },
    Delta {
        delta: DoorDelta,
    },
    Lagged {
        latest_seq: u64,
        message: String,
    },
    Ack {
        cmd_id: String,
        result: CommandStatus,
    },
    ListResult {
        conversations: Vec<DoorConversationSummary>,
        waiting: Vec<Waiting>,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cmd_id: Option<String>,
        code: String,
        message: String,
    },
}

/// Callbacks implemented by the owning process (desktop app or local `karya` terminal).
pub trait DoorHandler: Send + Sync + 'static {
    fn snapshot(&self, thread_id: Option<&ThreadId>) -> DoorSnapshot;
    fn send(&self, thread_id: &ThreadId, text: &str) -> CommandStatus;
    fn answer(&self, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply, from: AnswerFrom) -> CommandStatus;
    fn stop(&self, thread_id: &ThreadId) -> CommandStatus;
    fn bypass_off(&self, thread_id: &ThreadId) -> CommandStatus;
    fn open_folder(&self, path: &Path) -> CommandStatus {
        let _ = path;
        CommandStatus::Refused { reason: "Open folder is only available in the app.".into() }
    }
}

/// Routes a viewer's answer through [`AttentionHub`] scoped strictly to `(thread_id, ask_id)`.
/// Keeps a bounded record of answered `(thread_id, ask_id)` pairs so concurrent callers using a
/// provider `Ask.id` (instead of the generated `Waiting.id`) receive `AlreadyAnswered`.
#[derive(Default)]
pub struct DoorAnswerTracker {
    answered: Mutex<HashMap<(ThreadId, String), (AnswerFrom, String)>>,
    order: Mutex<VecDeque<(ThreadId, String)>>,
}

impl DoorAnswerTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn answer_through_hub(
        &self,
        hub: &AttentionHub,
        thread_id: &ThreadId,
        ask_id: &str,
        reply: AnswerReply,
        from: AnswerFrom,
    ) -> CommandStatus {
        let key = (thread_id.clone(), ask_id.to_owned());
        let mut map = lock(&self.answered);
        if let Some((by, message)) = map.get(&key).cloned() {
            return CommandStatus::AlreadyAnswered { by, message };
        }
        // Match strictly by BOTH thread_id and (waiting.id OR waiting.ask_id).
        let target = hub
            .pending()
            .into_iter()
            .find(|row| &row.thread == thread_id && (row.id == ask_id || row.ask_id.as_deref() == Some(ask_id)));
        let Some(row) = target else {
            // Also check hub's own answered record in case ask_id was a waiting.id answered directly in the app.
            if let Ok(AnswerOutcome::AlreadyAnswered { by, message, .. }) = hub.answer(ask_id, reply, from) {
                return CommandStatus::AlreadyAnswered { by, message };
            }
            return CommandStatus::NotFound;
        };
        let row_ask_id = row.ask_id.clone();
        match hub.answer(&row.id, reply, from) {
            Ok(AnswerOutcome::Accepted { .. }) => {
                let message = format!("already answered on {}", from.place());
                self.record_locked(&mut map, key, from, message.clone());
                self.record_locked(&mut map, (thread_id.clone(), row.id), from, message.clone());
                if let Some(orig) = row_ask_id {
                    self.record_locked(&mut map, (thread_id.clone(), orig), from, message);
                }
                CommandStatus::Ok
            }
            Ok(AnswerOutcome::AlreadyAnswered { by, message, .. }) => {
                self.record_locked(&mut map, key, by, message.clone());
                CommandStatus::AlreadyAnswered { by, message }
            }
            Ok(AnswerOutcome::NotFound) => {
                if let Some((by, message)) = map.get(&key).cloned() {
                    CommandStatus::AlreadyAnswered { by, message }
                } else {
                    CommandStatus::NotFound
                }
            }
            Err(e) => CommandStatus::Refused { reason: e.to_string() },
        }
    }

    fn record_locked(
        &self,
        map: &mut HashMap<(ThreadId, String), (AnswerFrom, String)>,
        key: (ThreadId, String),
        by: AnswerFrom,
        message: String,
    ) {
        let mut order = lock(&self.order);
        if !map.contains_key(&key) {
            order.push_back(key.clone());
        }
        map.insert(key, (by, message));
        while order.len() > DEFAULT_SEEN_COMMANDS {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    }
}

/// Tuning knobs for [`DoorServer`].
#[derive(Debug, Clone, Copy)]
pub struct DoorOptions {
    pub queue_capacity: usize,
    pub history_capacity: usize,
    pub seen_capacity: usize,
}

impl Default for DoorOptions {
    fn default() -> Self {
        Self {
            queue_capacity: DEFAULT_QUEUE_CAPACITY,
            history_capacity: DEFAULT_HISTORY_CAPACITY,
            seen_capacity: DEFAULT_SEEN_COMMANDS,
        }
    }
}

struct SeenCommands {
    capacity: usize,
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenCommands {
    fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), set: HashSet::new(), order: VecDeque::new() }
    }

    /// Returns `true` if `cmd_id` is new and was recorded; `false` if already seen.
    fn record_if_new(&mut self, cmd_id: &str) -> bool {
        if cmd_id.is_empty() {
            return true;
        }
        if self.set.contains(cmd_id) {
            return false;
        }
        if self.order.len() >= self.capacity
            && let Some(old) = self.order.pop_front()
        {
            self.set.remove(&old);
        }
        self.set.insert(cmd_id.to_owned());
        self.order.push_back(cmd_id.to_owned());
        true
    }
}

struct ViewerQueueState {
    items: VecDeque<DoorServerMsg>,
    lagged: bool,
    lagged_to_seq: u64,
    closed: bool,
    subscribed_thread: Option<ThreadId>,
}

struct ViewerSlot {
    id: u64,
    capacity: usize,
    state: Mutex<ViewerQueueState>,
    wake: Condvar,
}

impl ViewerSlot {
    fn new(id: u64, capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            id,
            capacity: capacity.max(1),
            state: Mutex::new(ViewerQueueState {
                items: VecDeque::new(),
                lagged: false,
                lagged_to_seq: 0,
                closed: false,
                subscribed_thread: None,
            }),
            wake: Condvar::new(),
        })
    }

    fn set_subscribed(&self, thread_id: Option<ThreadId>) {
        lock(&self.state).subscribed_thread = thread_id;
    }

    /// Non-blocking enqueue for streaming deltas. If full, drops the oldest pending delta and marks
    /// the viewer as lagged so it receives `Lagged` + a fresh snapshot once it reads again.
    fn push_delta(&self, delta: &DoorDelta) {
        let mut st = lock(&self.state);
        if st.closed {
            return;
        }
        if let Some(sub) = &st.subscribed_thread
            && let Some(dt) = &delta.thread_id
            && dt != sub
        {
            return;
        }
        if st.items.len() >= self.capacity {
            st.items.pop_front();
            st.lagged = true;
            st.lagged_to_seq = delta.seq;
            // Drop any other queued deltas when already lagged; the fresh snapshot will catch up.
            st.items.retain(|m| !matches!(m, DoorServerMsg::Delta { .. }));
        } else if st.lagged {
            st.lagged_to_seq = delta.seq;
        } else {
            st.items.push_back(DoorServerMsg::Delta { delta: delta.clone() });
        }
        self.wake.notify_one();
    }

    /// Enqueues a direct reply (`Ack`, `ListResult`, `Snapshot`, `Error`).
    /// Never blocks the caller: if full, evicts the oldest delta first.
    fn push_direct(&self, msg: DoorServerMsg) {
        let mut st = lock(&self.state);
        if st.closed {
            return;
        }
        if st.items.len() >= self.capacity
            && let Some(pos) = st.items.iter().position(|m| matches!(m, DoorServerMsg::Delta { .. }))
        {
            st.items.remove(pos);
            st.lagged = true;
        }
        if st.items.len() >= self.capacity {
            st.items.pop_front();
            st.lagged = true;
        }
        st.items.push_back(msg);
        self.wake.notify_one();
    }

    fn close(&self) {
        let mut st = lock(&self.state);
        st.closed = true;
        self.wake.notify_all();
    }

    #[cfg(unix)]
    fn pop(&self, stop: &AtomicBool) -> Option<NextOutgoing> {
        let mut st = lock(&self.state);
        loop {
            if st.closed || stop.load(Ordering::Acquire) {
                return None;
            }
            if st.lagged {
                let latest_seq = st.lagged_to_seq;
                let sub = st.subscribed_thread.clone();
                st.lagged = false;
                return Some(NextOutgoing::Lagged { latest_seq, subscribed: sub });
            }
            if let Some(msg) = st.items.pop_front() {
                return Some(NextOutgoing::Msg(Box::new(msg)));
            }
            let (guard, _) = self.wake.wait_timeout(st, Duration::from_millis(200)).unwrap_or_else(PoisonError::into_inner);
            st = guard;
        }
    }
}

enum NextOutgoing {
    Msg(Box<DoorServerMsg>),
    Lagged { latest_seq: u64, subscribed: Option<ThreadId> },
}

struct SharedState {
    owner: DoorOwnerKind,
    app_version: String,
    handler: Arc<dyn DoorHandler>,
    opts: DoorOptions,
    seq: AtomicU64,
    next_viewer_id: AtomicU64,
    active_viewers: AtomicUsize,
    viewers: Mutex<Vec<Arc<ViewerSlot>>>,
    history: Mutex<VecDeque<DoorDelta>>,
    seen: Mutex<SeenCommands>,
    stop: AtomicBool,
}

impl SharedState {
    fn broadcast(&self, kind: DoorDeltaKind, thread_id: Option<ThreadId>) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let delta = DoorDelta { seq, thread_id, kind };
        {
            let mut history = lock(&self.history);
            if history.len() >= self.opts.history_capacity {
                history.pop_front();
            }
            history.push_back(delta.clone());
        }
        let viewers: Vec<Arc<ViewerSlot>> = lock(&self.viewers).clone();
        for viewer in viewers {
            viewer.push_delta(&delta);
        }
        seq
    }

    fn remove_viewer(&self, id: u64) {
        let mut viewers = lock(&self.viewers);
        viewers.retain(|v| v.id != id);
    }

    fn replay_or_snapshot(&self, thread_id: &ThreadId, after_seq: u64) -> Vec<DoorServerMsg> {
        let current = self.seq.load(Ordering::Acquire);
        if after_seq > 0 && after_seq <= current {
            let history = lock(&self.history);
            let oldest = history.front().map_or(current + 1, |d| d.seq);
            if after_seq >= oldest.saturating_sub(1) {
                return history
                    .iter()
                    .filter(|d| d.seq > after_seq && (d.thread_id.is_none() || d.thread_id.as_ref() == Some(thread_id)))
                    .cloned()
                    .map(|delta| DoorServerMsg::Delta { delta })
                    .collect();
            }
        }
        let mut snap = self.handler.snapshot(Some(thread_id));
        snap.seq = current;
        vec![DoorServerMsg::Snapshot { snapshot: snap }]
    }
}

/// Running local viewer door hosted by the process that owns an answer.
pub struct DoorServer {
    data_dir: PathBuf,
    endpoint: String,
    shared: Arc<SharedState>,
    accept_thread: Option<JoinHandle<()>>,
}

impl DoorServer {
    /// Starts the door with default queue/history capacities.
    pub fn start(
        data_dir: &Path,
        owner: DoorOwnerKind,
        app_version: impl Into<String>,
        handler: Arc<dyn DoorHandler>,
    ) -> io::Result<DoorServer> {
        Self::start_with_options(data_dir, owner, app_version, handler, DoorOptions::default())
    }

    /// Starts the door with explicit tuning options.
    pub fn start_with_options(
        data_dir: &Path,
        owner: DoorOwnerKind,
        app_version: impl Into<String>,
        handler: Arc<dyn DoorHandler>,
        opts: DoorOptions,
    ) -> io::Result<DoorServer> {
        link::make_private(data_dir)?;
        let (listener, endpoint) = open_listener(data_dir)?;
        #[cfg(unix)]
        let _ = listener.set_nonblocking(true);

        let shared = Arc::new(SharedState {
            owner,
            app_version: app_version.into(),
            handler,
            opts,
            seq: AtomicU64::new(0),
            next_viewer_id: AtomicU64::new(1),
            active_viewers: AtomicUsize::new(0),
            viewers: Mutex::new(Vec::new()),
            history: Mutex::new(VecDeque::with_capacity(opts.history_capacity.min(1024))),
            seen: Mutex::new(SeenCommands::new(opts.seen_capacity)),
            stop: AtomicBool::new(false),
        });

        let accept_shared = Arc::clone(&shared);
        let accept_thread = std::thread::Builder::new()
            .name("karya-door-accept".into())
            .spawn(move || accept_loop(listener, accept_shared))?;

        Ok(DoorServer {
            data_dir: data_dir.to_path_buf(),
            endpoint,
            shared,
            accept_thread: Some(accept_thread),
        })
    }

    /// Pushes a sequenced delta to all connected viewers without blocking.
    pub fn broadcast_delta(&self, kind: DoorDeltaKind, thread_id: Option<ThreadId>) -> u64 {
        self.shared.broadcast(kind, thread_id)
    }

    /// Current highest sequence number emitted by this door.
    pub fn current_seq(&self) -> u64 {
        self.shared.seq.load(Ordering::Acquire)
    }

    /// Number of currently connected viewers.
    pub fn viewer_count(&self) -> usize {
        self.shared.active_viewers.load(Ordering::Relaxed)
    }

    /// Filesystem socket path (Unix) or named pipe path (Windows).
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Stops accepting new viewers, disconnects active viewers, and removes the Unix socket.
    pub fn shutdown(&mut self) {
        if self.shared.stop.swap(true, Ordering::AcqRel) {
            return;
        }
        let viewers: Vec<Arc<ViewerSlot>> = lock(&self.shared.viewers).drain(..).collect();
        for v in viewers {
            v.close();
        }
        #[cfg(windows)]
        let _ = try_connect_stream(&self.data_dir);
        if let Some(h) = self.accept_thread.take() {
            let deadline = std::time::Instant::now() + Duration::from_secs(1);
            while !h.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(socket_path(&self.data_dir));
    }
}

impl Drop for DoorServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn open_listener(data_dir: &Path) -> io::Result<(Listener, String)> {
    #[cfg(unix)]
    {
        Listener::open_socket(data_dir, SOCKET_NAME)
    }
    #[cfg(windows)]
    {
        Listener::open_pipe(&pipe_name(data_dir))
    }
}

fn accept_loop(listener: Listener, shared: Arc<SharedState>) {
    while !shared.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok(stream) => {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                if shared.active_viewers.fetch_add(1, Ordering::Relaxed) >= MAX_VIEWERS {
                    shared.active_viewers.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let s = Arc::clone(&shared);
                let _ = std::thread::Builder::new()
                    .name("karya-door-viewer".into())
                    .spawn(move || {
                        serve_viewer(stream, Arc::clone(&s));
                        s.active_viewers.fetch_sub(1, Ordering::Relaxed);
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn send_msg(stream: &mut Stream, msg: &DoorServerMsg) -> io::Result<()> {
    let bytes = serde_json::to_vec(msg).map_err(io::Error::other)?;
    link::write_line(stream, &bytes)
}

/// Buffered line reader over [`Stream`] so coalesced multi-line reads never lose trailing bytes.
struct LineReader {
    stream: Stream,
    pending: Vec<u8>,
}

impl LineReader {
    fn new(stream: Stream) -> Self {
        Self { stream, pending: Vec::new() }
    }

    fn write_line(&mut self, bytes: &[u8]) -> io::Result<()> {
        link::write_line(&mut self.stream, bytes)
    }

    #[cfg(unix)]
    fn try_clone_stream(&self) -> io::Result<Stream> {
        self.stream.try_clone()
    }

    fn read_line(&mut self, most: usize, time: Duration) -> io::Result<Vec<u8>> {
        let until = std::time::Instant::now() + time;
        let mut piece = [0u8; 16 << 10];
        loop {
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..end).collect();
                self.pending.drain(..1);
                return Ok(line);
            }
            if self.pending.len() > most {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let rest = until.saturating_duration_since(std::time::Instant::now());
            if rest.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = self.stream.read_within(&mut piece, rest)?;
            if n == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.pending.extend_from_slice(&piece[..n]);
        }
    }
}

fn serve_viewer(stream: Stream, shared: Arc<SharedState>) {
    let mut conn = LineReader::new(stream);
    let Ok(hello_line) = conn.read_line(MAX_LINE_BYTES, HANDSHAKE_TIMEOUT) else {
        return;
    };
    let Ok(hello) = serde_json::from_slice::<DoorHello>(&hello_line) else {
        let _ = send_msg(
            &mut conn.stream,
            &DoorServerMsg::Error {
                cmd_id: None,
                code: "bad_handshake".into(),
                message: "Expected handshake line.".into(),
            },
        );
        return;
    };

    let version_mismatch = hello.protocol_version != PROTOCOL_VERSION || hello.app_version != shared.app_version;
    let notice = version_mismatch.then(|| {
        format!(
            "Version mismatch (owner {} p{}, viewer {} p{}). Showing list only.",
            shared.app_version, PROTOCOL_VERSION, hello.app_version, hello.protocol_version
        )
    });
    let welcome = DoorServerMsg::Welcome {
        protocol_version: PROTOCOL_VERSION,
        app_version: shared.app_version.clone(),
        owner: shared.owner,
        list_only: version_mismatch,
        notice,
    };
    if send_msg(&mut conn.stream, &welcome).is_err() {
        return;
    }

    let viewer_id = shared.next_viewer_id.fetch_add(1, Ordering::Relaxed);
    let slot = ViewerSlot::new(viewer_id, shared.opts.queue_capacity);
    lock(&shared.viewers).push(Arc::clone(&slot));

    let result = {
        #[cfg(unix)]
        {
            serve_viewer_duplex(conn, &shared, &slot, version_mismatch)
        }
        #[cfg(windows)]
        {
            serve_viewer_shared(conn, &shared, &slot, version_mismatch)
        }
    };
    let _ = result;
    slot.close();
    shared.remove_viewer(viewer_id);
}

#[cfg(unix)]
fn serve_viewer_duplex(mut reader: LineReader, shared: &Arc<SharedState>, slot: &Arc<ViewerSlot>, list_only: bool) -> io::Result<()> {
    let mut writer = reader.try_clone_stream()?;
    let w_shared = Arc::clone(shared);
    let w_slot = Arc::clone(slot);
    let writer_handle = std::thread::Builder::new()
        .name("karya-door-writer".into())
        .spawn(move || {
            while let Some(next) = w_slot.pop(&w_shared.stop) {
                match next {
                    NextOutgoing::Msg(msg) => {
                        if send_msg(&mut writer, &msg).is_err() {
                            w_slot.close();
                            break;
                        }
                    }
                    NextOutgoing::Lagged { latest_seq, subscribed } => {
                        let lag = DoorServerMsg::Lagged {
                            latest_seq,
                            message: "Fell behind; catching up with latest snapshot.".into(),
                        };
                        if send_msg(&mut writer, &lag).is_err() {
                            w_slot.close();
                            break;
                        }
                        let mut snap = w_shared.handler.snapshot(subscribed.as_ref());
                        snap.seq = w_shared.current_seq();
                        if send_msg(&mut writer, &DoorServerMsg::Snapshot { snapshot: snap }).is_err() {
                            w_slot.close();
                            break;
                        }
                    }
                }
            }
        })?;

    while !shared.stop.load(Ordering::Acquire) {
        match reader.read_line(MAX_LINE_BYTES, Duration::from_millis(250)) {
            Ok(line) => handle_command_line(&line, shared, slot, list_only),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
            Err(_) => break,
        }
    }
    slot.close();
    let _ = writer_handle.join();
    Ok(())
}

#[cfg(windows)]
fn serve_viewer_shared(mut conn: LineReader, shared: &Arc<SharedState>, slot: &Arc<ViewerSlot>, list_only: bool) -> io::Result<()> {
    while !shared.stop.load(Ordering::Acquire) {
        // Drain pending outgoing messages first without blocking.
        loop {
            let next = {
                let mut st = lock(&slot.state);
                if st.closed {
                    return Ok(());
                }
                if st.lagged {
                    let latest_seq = st.lagged_to_seq;
                    let sub = st.subscribed_thread.clone();
                    st.lagged = false;
                    Some(NextOutgoing::Lagged { latest_seq, subscribed: sub })
                } else {
                    st.items.pop_front().map(|m| NextOutgoing::Msg(Box::new(m)))
                }
            };
            match next {
                Some(NextOutgoing::Msg(msg)) => send_msg(&mut conn.stream, &msg)?,
                Some(NextOutgoing::Lagged { latest_seq, subscribed }) => {
                    send_msg(
                        &mut conn.stream,
                        &DoorServerMsg::Lagged {
                            latest_seq,
                            message: "Fell behind; catching up with latest snapshot.".into(),
                        },
                    )?;
                    let mut snap = shared.handler.snapshot(subscribed.as_ref());
                    snap.seq = shared.current_seq();
                    send_msg(&mut conn.stream, &DoorServerMsg::Snapshot { snapshot: snap })?;
                }
                None => break,
            }
        }
        match conn.read_line(MAX_LINE_BYTES, Duration::from_millis(20)) {
            Ok(line) => handle_command_line(&line, shared, slot, list_only),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
            Err(_) => break,
        }
    }
    Ok(())
}

impl SharedState {
    fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }
}

fn handle_command_line(line: &[u8], shared: &Arc<SharedState>, slot: &Arc<ViewerSlot>, list_only: bool) {
    let cmd = match serde_json::from_slice::<DoorCommand>(line) {
        Ok(cmd) => cmd,
        Err(e) => {
            slot.push_direct(DoorServerMsg::Error {
                cmd_id: None,
                code: "bad_command".into(),
                message: format!("Unrecognized command: {e}"),
            });
            return;
        }
    };

    if list_only && !matches!(cmd, DoorCommand::List) {
        let cmd_id = cmd.cmd_id().map(str::to_owned);
        let msg = "Version mismatch: only listing is allowed.".to_owned();
        if let Some(id) = cmd_id {
            slot.push_direct(DoorServerMsg::Ack {
                cmd_id: id,
                result: CommandStatus::Refused { reason: msg },
            });
        } else {
            slot.push_direct(DoorServerMsg::Error { cmd_id: None, code: "list_only".into(), message: msg });
        }
        return;
    }

    if let Some(cmd_id) = cmd.cmd_id()
        && !lock(&shared.seen).record_if_new(cmd_id)
    {
        slot.push_direct(DoorServerMsg::Ack {
            cmd_id: cmd_id.to_owned(),
            result: CommandStatus::Duplicate,
        });
        return;
    }

    match cmd {
        DoorCommand::List => {
            let snap = shared.handler.snapshot(None);
            slot.push_direct(DoorServerMsg::ListResult {
                conversations: snap.conversations,
                waiting: snap.waiting,
            });
        }
        DoorCommand::Subscribe { thread_id, after_seq } => {
            slot.set_subscribed(Some(thread_id.clone()));
            for msg in shared.replay_or_snapshot(&thread_id, after_seq) {
                slot.push_direct(msg);
            }
        }
        DoorCommand::Send { cmd_id, thread_id, text } => {
            let result = shared.handler.send(&thread_id, &text);
            slot.push_direct(DoorServerMsg::Ack { cmd_id, result });
        }
        DoorCommand::Answer { cmd_id, thread_id, ask_id, reply } => {
            let result = shared.handler.answer(&thread_id, &ask_id, reply, AnswerFrom::Terminal);
            slot.push_direct(DoorServerMsg::Ack { cmd_id, result });
        }
        DoorCommand::Stop { cmd_id, thread_id } => {
            let result = shared.handler.stop(&thread_id);
            slot.push_direct(DoorServerMsg::Ack { cmd_id, result });
        }
        DoorCommand::BypassOff { cmd_id, thread_id } => {
            let result = shared.handler.bypass_off(&thread_id);
            slot.push_direct(DoorServerMsg::Ack { cmd_id, result });
        }
        DoorCommand::OpenFolder { cmd_id, path } => {
            let result = shared.handler.open_folder(Path::new(&path));
            slot.push_direct(DoorServerMsg::Ack { cmd_id, result });
        }
    }
}

/// Client connected to a running [`DoorServer`].
pub struct DoorClient {
    conn: LineReader,
    welcome: WelcomeInfo,
    buffered: VecDeque<DoorServerMsg>,
}

impl DoorClient {
    /// Connects to the door in `data_dir` and completes the version handshake.
    pub fn connect(data_dir: &Path, app_version: &str) -> io::Result<DoorClient> {
        let mut conn = LineReader::new(connect_stream(data_dir)?);
        let hello = DoorHello {
            protocol_version: PROTOCOL_VERSION,
            app_version: app_version.to_owned(),
        };
        conn.write_line(&serde_json::to_vec(&hello).map_err(io::Error::other)?)?;
        let line = conn.read_line(MAX_LINE_BYTES, HANDSHAKE_TIMEOUT)?;
        match serde_json::from_slice::<DoorServerMsg>(&line).map_err(io::Error::other)? {
            DoorServerMsg::Welcome { protocol_version, app_version, owner, list_only, notice } => Ok(DoorClient {
                conn,
                welcome: WelcomeInfo { protocol_version, app_version, owner, list_only, notice },
                buffered: VecDeque::new(),
            }),
            DoorServerMsg::Error { message, .. } => Err(io::Error::other(message)),
            _ => Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected handshake reply")),
        }
    }

    pub fn welcome(&self) -> &WelcomeInfo {
        &self.welcome
    }

    fn write_cmd(&mut self, cmd: &DoorCommand) -> io::Result<()> {
        let bytes = serde_json::to_vec(cmd).map_err(io::Error::other)?;
        self.conn.write_line(&bytes)
    }

    /// Reads the next server message (draining any buffered events first).
    /// Returns `Ok(None)` on timeout.
    pub fn next_event(&mut self, timeout: Duration) -> io::Result<Option<DoorServerMsg>> {
        if let Some(msg) = self.buffered.pop_front() {
            return Ok(Some(msg));
        }
        match self.conn.read_line(MAX_LINE_BYTES, timeout) {
            Ok(line) => {
                let msg = serde_json::from_slice::<DoorServerMsg>(&line).map_err(io::Error::other)?;
                Ok(Some(msg))
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn read_raw(&mut self, timeout: Duration) -> io::Result<DoorServerMsg> {
        let line = self.conn.read_line(MAX_LINE_BYTES, timeout)?;
        serde_json::from_slice::<DoorServerMsg>(&line).map_err(io::Error::other)
    }

    /// Requests all open/running/waiting conversations and waiting rows.
    pub fn list(&mut self) -> io::Result<(Vec<DoorConversationSummary>, Vec<Waiting>)> {
        self.write_cmd(&DoorCommand::List)?;
        loop {
            match self.read_raw(REPLY_TIMEOUT)? {
                DoorServerMsg::ListResult { conversations, waiting } => return Ok((conversations, waiting)),
                DoorServerMsg::Error { message, .. } => return Err(io::Error::other(message)),
                other => self.buffered.push_back(other),
            }
        }
    }

    /// Subscribes to live deltas for `thread_id`, requesting replay after `after_seq` (or snapshot).
    pub fn subscribe(&mut self, thread_id: &ThreadId, after_seq: u64) -> io::Result<()> {
        self.write_cmd(&DoorCommand::Subscribe { thread_id: thread_id.clone(), after_seq })
    }

    fn send_ack_cmd(&mut self, cmd_id: &str, cmd: &DoorCommand) -> io::Result<CommandStatus> {
        self.write_cmd(cmd)?;
        loop {
            match self.read_raw(REPLY_TIMEOUT)? {
                DoorServerMsg::Ack { cmd_id: got, result } if got == cmd_id => return Ok(result),
                DoorServerMsg::Error { cmd_id: Some(got), message, .. } if got == cmd_id => {
                    return Ok(CommandStatus::Refused { reason: message });
                }
                other => self.buffered.push_back(other),
            }
        }
    }

    pub fn send_text(&mut self, cmd_id: &str, thread_id: &ThreadId, text: &str) -> io::Result<CommandStatus> {
        self.send_ack_cmd(
            cmd_id,
            &DoorCommand::Send {
                cmd_id: cmd_id.to_owned(),
                thread_id: thread_id.clone(),
                text: text.to_owned(),
            },
        )
    }

    pub fn answer(&mut self, cmd_id: &str, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply) -> io::Result<CommandStatus> {
        self.send_ack_cmd(
            cmd_id,
            &DoorCommand::Answer {
                cmd_id: cmd_id.to_owned(),
                thread_id: thread_id.clone(),
                ask_id: ask_id.to_owned(),
                reply,
            },
        )
    }

    pub fn stop(&mut self, cmd_id: &str, thread_id: &ThreadId) -> io::Result<CommandStatus> {
        self.send_ack_cmd(
            cmd_id,
            &DoorCommand::Stop {
                cmd_id: cmd_id.to_owned(),
                thread_id: thread_id.clone(),
            },
        )
    }

    pub fn bypass_off(&mut self, cmd_id: &str, thread_id: &ThreadId) -> io::Result<CommandStatus> {
        self.send_ack_cmd(
            cmd_id,
            &DoorCommand::BypassOff {
                cmd_id: cmd_id.to_owned(),
                thread_id: thread_id.clone(),
            },
        )
    }

    pub fn open_folder(&mut self, cmd_id: &str, path: &Path) -> io::Result<CommandStatus> {
        self.send_ack_cmd(
            cmd_id,
            &DoorCommand::OpenFolder {
                cmd_id: cmd_id.to_owned(),
                path: path.to_string_lossy().into_owned(),
            },
        )
    }
}

const DOOR_BUSY_TIMEOUT: Duration = Duration::from_secs(2);
const DOOR_BUSY_INITIAL_WAIT: Duration = Duration::from_millis(1);
const DOOR_BUSY_MAX_WAIT: Duration = Duration::from_millis(25);

fn try_connect_stream(data_dir: &Path) -> io::Result<Option<Stream>> {
    #[cfg(unix)]
    {
        let sock = socket_path(data_dir);
        let at = sock.to_str().ok_or_else(|| io::Error::other("socket path is not UTF-8"))?;
        Stream::to(at)
    }
    #[cfg(windows)]
    {
        Stream::to_with_prefix(&pipe_name(data_dir), PIPE_PREFIX)
    }
}

/// Connects using `try_connect`, retrying transient busy states (`Ok(None)` on Windows
/// `ERROR_PIPE_BUSY`, or `WouldBlock`) with bounded exponential backoff up to `max_wait`.
/// All other errors are returned immediately.
fn connect_with_retry<T>(
    max_wait: Duration,
    mut try_connect: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    let deadline = std::time::Instant::now() + max_wait;
    let mut wait = DOOR_BUSY_INITIAL_WAIT;
    loop {
        match try_connect() {
            Ok(Some(stream)) => return Ok(stream),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "door busy"));
        }
        std::thread::sleep(wait.min(remaining));
        wait = wait.saturating_mul(2).min(DOOR_BUSY_MAX_WAIT);
    }
}

fn connect_stream(data_dir: &Path) -> io::Result<Stream> {
    connect_with_retry(DOOR_BUSY_TIMEOUT, || try_connect_stream(data_dir))
}

/// Result of installing the user-local `karya` symlink on macOS (no password needed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymlinkInstallResult {
    pub link_path: PathBuf,
    pub target_dir: PathBuf,
    pub in_path: bool,
}

/// Checks whether `target_dir` appears in a `PATH` environment value.
pub fn dir_in_path(target_dir: &Path, path_env: Option<&std::ffi::OsStr>) -> bool {
    let Some(path_env) = path_env else { return false };
    let target_norm = std::fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    std::env::split_paths(path_env).any(|entry| {
        let entry_norm = std::fs::canonicalize(&entry).unwrap_or(entry);
        entry_norm == target_norm
    })
}

/// Installs `<target_dir>/<command_name>` as a symlink pointing to `bin_path` without `sudo`.
/// Defaults to `~/.local/bin/karya` in Settings on macOS and reports whether `target_dir` is in `PATH`.
pub fn install_mac_cli_symlink(bin_path: &Path, target_dir: &Path, command_name: &str) -> io::Result<SymlinkInstallResult> {
    std::fs::create_dir_all(target_dir)?;
    let link_path = target_dir.join(command_name);
    if let Ok(meta) = std::fs::symlink_metadata(&link_path) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(&link_path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a symlink", link_path.display()),
            ));
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(bin_path, &link_path)?;
        let in_path = dir_in_path(target_dir, std::env::var_os("PATH").as_deref());
        Ok(SymlinkInstallResult {
            link_path,
            target_dir: target_dir.to_path_buf(),
            in_path,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = bin_path;
        Err(io::Error::new(io::ErrorKind::Unsupported, "symlinks are only used on macOS"))
    }
}

/// Minimum Agni Forge version that supports running commands (`.command` on macOS, `--dir/--cmd` on Windows).
pub const AGNI_FORGE_MIN_CMD_VERSION: (u64, u64, u64) = (0, 8, 0);

/// Parses a `major.minor.patch` version prefix (allowing optional leading `v` or trailing prerelease).
pub fn parse_semver(text: &str) -> Option<(u64, u64, u64)> {
    let clean = text.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+', ' ']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `found` parses as a version `>= min`.
pub fn version_at_least(found: &str, min: (u64, u64, u64)) -> bool {
    parse_semver(found).is_some_and(|v| v >= min)
}

/// Reads the installed Agni Forge version from `Info.plist` (macOS) or file version (Windows).
pub fn agni_forge_version(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let plist = path.join("Contents/Info.plist");
        if !plist.is_file() {
            return None;
        }
        let out = std::process::Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleShortVersionString"])
            .arg(&plist)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!v.is_empty()).then_some(v)
    }
    #[cfg(windows)]
    {
        let script = "(Get-Item -LiteralPath $env:KS_AGNI_EXE).VersionInfo.ProductVersion";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .env("KS_AGNI_EXE", path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!v.is_empty()).then_some(v)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

/// Returns `true` only when the Agni Forge at `path` is version `0.8.0` or later (Spec 30 §6).
pub fn agni_forge_supports_command(path: &Path) -> bool {
    agni_forge_version(path).is_some_and(|v| version_at_least(&v, AGNI_FORGE_MIN_CMD_VERSION))
}

/// Terminal option shown in the "Open in terminal" picker (`Spec 28 §7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalApp {
    pub id: &'static str,
    pub name: &'static str,
    pub path: Option<PathBuf>,
}

/// Orders terminal picker options with Agni Forge first when installed, preserving relative order
/// for all other terminals.
pub fn order_terminals(mut candidates: Vec<TerminalApp>) -> Vec<TerminalApp> {
    candidates.sort_by_key(|t| if t.id == "agni-forge" { 0 } else { 1 });
    candidates
}

/// Returns the installed terminals on this computer, with Agni Forge first when present.
pub fn available_terminals() -> Vec<TerminalApp> {
    let mut found = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let first_existing = |paths: &[PathBuf]| paths.iter().find(|p| p.exists()).cloned();

        let mut agni = vec![PathBuf::from("/Applications/Agni Forge.app")];
        if let Some(h) = &home {
            agni.push(h.join("Applications/Agni Forge.app"));
        }
        if let Some(p) = first_existing(&agni) {
            found.push(TerminalApp { id: "agni-forge", name: "Agni Forge", path: Some(p) });
        }

        let terminal = PathBuf::from("/System/Applications/Utilities/Terminal.app");
        if terminal.exists() {
            found.push(TerminalApp { id: "terminal", name: "Terminal", path: Some(terminal) });
        }

        let mut ghostty = vec![PathBuf::from("/Applications/Ghostty.app")];
        if let Some(h) = &home {
            ghostty.push(h.join("Applications/Ghostty.app"));
        }
        if let Some(p) = first_existing(&ghostty) {
            found.push(TerminalApp { id: "ghostty", name: "Ghostty", path: Some(p) });
        }

        let mut warp = vec![PathBuf::from("/Applications/Warp.app")];
        if let Some(h) = &home {
            warp.push(h.join("Applications/Warp.app"));
        }
        if let Some(p) = first_existing(&warp) {
            found.push(TerminalApp { id: "warp", name: "Warp", path: Some(p) });
        }
    }
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let agni = [
            local.as_ref().map(|d| d.join(r"Agni Forge\ks-forge.exe")),
            pf.as_ref().map(|d| d.join(r"Agni Forge\ks-forge.exe")),
            local.as_ref().map(|d| d.join(r"Programs\Agni Forge\Agni Forge.exe")),
            pf.as_ref().map(|d| d.join(r"Agni Forge\Agni Forge.exe")),
        ]
        .into_iter()
        .flatten()
        .find(|p| p.exists());
        if let Some(p) = agni {
            found.push(TerminalApp { id: "agni-forge", name: "Agni Forge", path: Some(p) });
        }
        let wt = local
            .as_ref()
            .map(|d| d.join(r"Microsoft\WindowsApps\wt.exe"))
            .filter(|p| p.exists());
        if let Some(p) = wt {
            found.push(TerminalApp { id: "windows-terminal", name: "Windows Terminal", path: Some(p) });
        }
    }
    order_terminals(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::{Reason, now_ms};
    use crate::provider::{Ask, AskKind};

    struct TestHandler {
        hub: Arc<AttentionHub>,
        tracker: DoorAnswerTracker,
        sent: Mutex<Vec<(ThreadId, String)>>,
        stopped: Mutex<Vec<ThreadId>>,
        bypass_off_calls: Mutex<Vec<ThreadId>>,
        opened: Mutex<Vec<PathBuf>>,
    }

    impl TestHandler {
        fn new(hub: Arc<AttentionHub>) -> Self {
            Self {
                hub,
                tracker: DoorAnswerTracker::new(),
                sent: Mutex::new(Vec::new()),
                stopped: Mutex::new(Vec::new()),
                bypass_off_calls: Mutex::new(Vec::new()),
                opened: Mutex::new(Vec::new()),
            }
        }
    }

    impl DoorHandler for TestHandler {
        fn snapshot(&self, thread_id: Option<&ThreadId>) -> DoorSnapshot {
            DoorSnapshot {
                owner: DoorOwnerKind::App,
                seq: 0,
                conversations: vec![DoorConversationSummary {
                    thread_id: ThreadId("t1".into()),
                    project_id: ProjectId("p1".into()),
                    project_name: "KS App".into(),
                    project_folder: Some("/work/ks".into()),
                    title: "Fix build".into(),
                    model: Some("claude/sonnet".into()),
                    trust_label: "Ask".into(),
                    running: true,
                    waiting_count: self.hub.total_count(),
                    updated_ms: now_ms(),
                }],
                waiting: self.hub.pending(),
                active_thread: thread_id.cloned(),
                active_text: "hello".into(),
                active_running: true,
                recent_lines: vec!["line 1".into()],
            }
        }

        fn send(&self, thread_id: &ThreadId, text: &str) -> CommandStatus {
            lock(&self.sent).push((thread_id.clone(), text.to_owned()));
            CommandStatus::Ok
        }

        fn answer(&self, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply, from: AnswerFrom) -> CommandStatus {
            self.tracker.answer_through_hub(&self.hub, thread_id, ask_id, reply, from)
        }

        fn stop(&self, thread_id: &ThreadId) -> CommandStatus {
            lock(&self.stopped).push(thread_id.clone());
            CommandStatus::Ok
        }

        fn bypass_off(&self, thread_id: &ThreadId) -> CommandStatus {
            lock(&self.bypass_off_calls).push(thread_id.clone());
            CommandStatus::Ok
        }

        fn open_folder(&self, path: &Path) -> CommandStatus {
            lock(&self.opened).push(path.to_path_buf());
            CommandStatus::Ok
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from("/tmp").join(format!("kc-door-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        link::make_private(&dir).unwrap();
        dir
    }

    #[test]
    fn live_stream_handles_1000_rapid_lines_without_stalling_owner() {
        let dir = temp_dir("rapid");
        let hub = Arc::new(AttentionHub::in_memory());
        let handler = Arc::new(TestHandler::new(hub));
        let opts = DoorOptions { queue_capacity: 16, history_capacity: 32, seen_capacity: 64 };
        let mut server = DoorServer::start_with_options(&dir, DoorOwnerKind::App, "1.6.0", handler, opts).unwrap();

        let mut slow = DoorClient::connect(&dir, "1.6.0").unwrap();
        slow.subscribe(&ThreadId("t1".into()), 0).unwrap();
        let first = slow.next_event(Duration::from_secs(2)).unwrap().unwrap();
        assert!(matches!(first, DoorServerMsg::Snapshot { .. }));

        // Blast 1,000 deltas while slow viewer reads nothing.
        let started = std::time::Instant::now();
        for i in 0..1_000 {
            server.broadcast_delta(DoorDeltaKind::Text { text: format!("line-{i}") }, Some(ThreadId("t1".into())));
        }
        assert!(started.elapsed() < Duration::from_secs(2), "owner stalled: {:?}", started.elapsed());
        assert_eq!(server.current_seq(), 1_000);

        // Slow viewer drains what entered the kernel buffer and reaches either Lagged+Snapshot or seq 1,000.
        let mut saw_lagged = false;
        let mut saw_catchup_snapshot = false;
        let mut last_seq = 0u64;
        for _ in 0..2_000 {
            match slow.next_event(Duration::from_millis(500)).unwrap() {
                Some(DoorServerMsg::Delta { delta }) => {
                    last_seq = delta.seq;
                    if last_seq == 1_000 {
                        break;
                    }
                }
                Some(DoorServerMsg::Lagged { latest_seq, .. }) => {
                    assert!(latest_seq >= 1);
                    saw_lagged = true;
                }
                Some(DoorServerMsg::Snapshot { snapshot }) => {
                    last_seq = snapshot.seq;
                    saw_catchup_snapshot = true;
                    if last_seq == 1_000 {
                        break;
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
        assert!(
            last_seq == 1_000 || (saw_lagged && saw_catchup_snapshot),
            "last_seq={last_seq}, lagged={saw_lagged}, snap={saw_catchup_snapshot}"
        );

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_answers_and_same_ask_id_across_threads_and_idempotency() {
        let dir = temp_dir("ans");
        let hub = Arc::new(AttentionHub::in_memory());
        let ask1 = Ask {
            id: "ask-1".into(),
            call: "c1".into(),
            kind: AskKind::Command,
            what: "cargo test".into(),
            also: Vec::new(),
            detail: String::new(),
            files: false,
            server: None,
        };
        let ask2 = Ask { what: "ls".into(), ..ask1.clone() };
        let w1 = hub.push_ask(ProjectId("p1".into()), ThreadId("t1".into()), None, &ask1, now_ms()).unwrap();
        let w2 = hub.push_ask(ProjectId("p1".into()), ThreadId("t2".into()), None, &ask2, now_ms()).unwrap();
        assert_eq!(w1.reason, Reason::Permission);

        let handler = Arc::new(TestHandler::new(Arc::clone(&hub)));
        let mut server = DoorServer::start(&dir, DoorOwnerKind::App, "1.6.0", Arc::clone(&handler) as Arc<dyn DoorHandler>).unwrap();

        // Two simultaneous answers for (t1, ask-1): exactly one wins!
        let d1 = dir.clone();
        let d2 = dir.clone();
        let h1 = std::thread::spawn(move || {
            let mut c = DoorClient::connect(&d1, "1.6.0").unwrap();
            c.answer("cmd-a", &ThreadId("t1".into()), "ask-1", AnswerReply::AllowOnce).unwrap()
        });
        let h2 = std::thread::spawn(move || {
            let mut c = DoorClient::connect(&d2, "1.6.0").unwrap();
            c.answer("cmd-b", &ThreadId("t1".into()), "ask-1", AnswerReply::Deny).unwrap()
        });
        let results = [h1.join().unwrap(), h2.join().unwrap()];
        let ok_count = results.iter().filter(|r| matches!(r, CommandStatus::Ok)).count();
        let already_count = results.iter().filter(|r| matches!(r, CommandStatus::AlreadyAnswered { .. })).count();
        assert_eq!((ok_count, already_count), (1, 1), "{results:?}");

        // Thread t2 with the SAME ask_id ("ask-1") is still pending and answered cleanly!
        assert!(hub.get(&w2.id).is_some());
        let mut client = DoorClient::connect(&dir, "1.6.0").unwrap();
        assert_eq!(
            client.answer("cmd-t2", &ThreadId("t2".into()), "ask-1", AnswerReply::AllowOnce).unwrap(),
            CommandStatus::Ok
        );
        assert!(hub.get(&w2.id).is_none());

        // Repeated cmd_id is executed once and returns Duplicate!
        assert_eq!(client.send_text("cmd-dup", &ThreadId("t1".into()), "hi").unwrap(), CommandStatus::Ok);
        assert_eq!(client.send_text("cmd-dup", &ThreadId("t1".into()), "hi").unwrap(), CommandStatus::Duplicate);
        assert_eq!(lock(&handler.sent).len(), 1);

        // OpenFolder & Stop & BypassOff work cleanly.
        assert_eq!(client.stop("cmd-stop", &ThreadId("t1".into())).unwrap(), CommandStatus::Ok);
        assert_eq!(client.bypass_off("cmd-boff", &ThreadId("t1".into())).unwrap(), CommandStatus::Ok);
        assert_eq!(client.open_folder("cmd-open", Path::new("/work/ks")).unwrap(), CommandStatus::Ok);
        assert_eq!(lock(&handler.stopped).len(), 1);
        assert_eq!(lock(&handler.bypass_off_calls).len(), 1);
        assert_eq!(lock(&handler.opened).len(), 1);

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_mismatch_enters_list_only_mode() {
        let dir = temp_dir("ver");
        let hub = Arc::new(AttentionHub::in_memory());
        let handler = Arc::new(TestHandler::new(hub));
        let mut server = DoorServer::start(&dir, DoorOwnerKind::App, "1.6.0", handler).unwrap();

        let mut client = DoorClient::connect(&dir, "1.5.0").unwrap();
        assert!(client.welcome().list_only);
        assert!(client.welcome().notice.as_deref().unwrap_or("").contains("Version mismatch"));
        let (convs, _) = client.list().unwrap();
        assert_eq!(convs.len(), 1);
        assert!(matches!(
            client.send_text("cmd-1", &ThreadId("t1".into()), "nope").unwrap(),
            CommandStatus::Refused { .. }
        ));
        assert!(matches!(
            client.stop("cmd-2", &ThreadId("t1".into())).unwrap(),
            CommandStatus::Refused { .. }
        ));

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn install_mac_cli_symlink_works_without_password_and_checks_path() {
        let base = temp_dir("sym");
        let bin = base.join("karya-bin");
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let target = base.join("local-bin");
        let res = install_mac_cli_symlink(&bin, &target, "karya").unwrap();
        assert_eq!(res.link_path, target.join("karya"));
        assert_eq!(std::fs::read_link(&res.link_path).unwrap(), bin);
        assert!(!dir_in_path(&target, Some(std::ffi::OsStr::new("/usr/bin:/bin"))));
        assert!(dir_in_path(&target, Some(target.as_os_str())));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shutdown_returns_within_two_seconds_idle_and_after_viewer() {
        // (a) Idle server, nobody connects.
        let dir_idle = temp_dir("shutdown-idle");
        let hub_idle = Arc::new(AttentionHub::in_memory());
        let handler_idle = Arc::new(TestHandler::new(hub_idle));
        let mut server_idle = DoorServer::start(&dir_idle, DoorOwnerKind::App, "1.6.0", handler_idle).unwrap();
        let started_idle = std::time::Instant::now();
        server_idle.shutdown();
        let elapsed_idle = started_idle.elapsed();
        assert!(elapsed_idle < Duration::from_secs(2), "idle shutdown took {elapsed_idle:?}");
        let _ = std::fs::remove_dir_all(&dir_idle);

        // (b) Server after a viewer connects and disconnects.
        let dir_after = temp_dir("shutdown-after-viewer");
        let hub_after = Arc::new(AttentionHub::in_memory());
        let handler_after = Arc::new(TestHandler::new(hub_after));
        let mut server_after = DoorServer::start(&dir_after, DoorOwnerKind::App, "1.6.0", handler_after).unwrap();
        let client = DoorClient::connect(&dir_after, "1.6.0").unwrap();
        drop(client);
        std::thread::sleep(Duration::from_millis(50));
        let started_after = std::time::Instant::now();
        server_after.shutdown();
        let elapsed_after = started_after.elapsed();
        assert!(elapsed_after < Duration::from_secs(2), "post-viewer shutdown took {elapsed_after:?}");
        let _ = std::fs::remove_dir_all(&dir_after);
    }

    #[test]
    fn connect_with_retry_handles_busy_pipes_and_stops_on_fatal_errors() {
        // 1. Transient Ok(None) (Windows ERROR_PIPE_BUSY) and WouldBlock retry and succeed.
        let mut attempts = 0usize;
        let connected = connect_with_retry(Duration::from_millis(500), || {
            attempts += 1;
            match attempts {
                1 | 2 => Ok(None),
                3 => Err(io::Error::new(io::ErrorKind::WouldBlock, "busy")),
                _ => Ok(Some("ok")),
            }
        })
        .unwrap();
        assert_eq!(connected, "ok");
        assert_eq!(attempts, 4);

        // 2. Persistent busy times out with WouldBlock ("door busy").
        let mut busy_attempts = 0usize;
        let err = connect_with_retry::<()>(Duration::from_millis(30), || {
            busy_attempts += 1;
            Ok(None)
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(err.to_string(), "door busy");
        assert!(busy_attempts >= 2, "expected multiple retry attempts, got {busy_attempts}");

        // 3. Fatal errors return immediately without retrying.
        let mut fatal_attempts = 0usize;
        let err = connect_with_retry::<()>(Duration::from_secs(2), || {
            fatal_attempts += 1;
            Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(fatal_attempts, 1);

        // 4. Concurrent callers sharing a single-slot listener all connect once busy clears.
        let single_slot = Arc::new(AtomicBool::new(false));
        let handles: Vec<_> = (0..4)
            .map(|id| {
                let slot = Arc::clone(&single_slot);
                let mut tries = 0usize;
                std::thread::spawn(move || {
                    connect_with_retry(Duration::from_millis(500), || {
                        tries += 1;
                        if tries == 1
                            || slot
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                        {
                            return Ok(None);
                        }
                        std::thread::sleep(Duration::from_millis(2));
                        slot.store(false, Ordering::Release);
                        Ok(Some(id))
                    })
                })
            })
            .collect();
        let mut got: Vec<_> = handles.into_iter().map(|h| h.join().unwrap().unwrap()).collect();
        got.sort_unstable();
        assert_eq!(got, vec![0, 1, 2, 3]);
    }

    #[test]
    fn order_terminals_puts_agni_forge_first_when_present() {
        let list = vec![
            TerminalApp { id: "terminal", name: "Terminal", path: None },
            TerminalApp { id: "ghostty", name: "Ghostty", path: None },
            TerminalApp { id: "agni-forge", name: "Agni Forge", path: None },
            TerminalApp { id: "warp", name: "Warp", path: None },
        ];
        let ordered = order_terminals(list);
        assert_eq!(ordered.iter().map(|t| t.id).collect::<Vec<_>>(), ["agni-forge", "terminal", "ghostty", "warp"]);
    }
}
