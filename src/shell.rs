//! The window: projects and threads on the left, the conversation and the composer on the right.
//! Everything it shows is read from the ledger, and everything a person does is written there first.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle, Focusable, FollowMode, Global, KeyBinding, ListAlignment, ListState, MouseButton, PathPromptOptions, Pixels,
    Role, SharedString, Stateful, Subscription, Task, Window, WindowAppearance, actions, anchored, deferred, div, list, prelude::*, px, relative, text,
};
use ks_code_core::attention::{AnswerFrom, AnswerOutcome, AnswerReply, AttentionHub, Reason, Waiting};
use ks_code_core::fallback::{self, FallbackDecision, FallbackEntry, FallbackState};
use ks_code_core::ledger::{Body, Entry, Hit, Ledger, Mode, ModelRef, Project, ProjectId, Role as Writer, Seq, SessionHit, SessionHitKind, SpecChange, Standing, Thread, ThreadId, TurnOutcome};
use ks_code_core::provider::{Approver, Ask, AskKind, Connectors, Delta, PRESETS, ProviderError, Providers, Reply, Stopper};
use ks_code_core::swarm::{self, AT_ONCE_CHOICES, BudgetPreset};
use ks_code_core::tool_summary::{self, ToolSummary};
use ks_code_core::turn::{Next, Turn};
use ks_code_core::helpers_store::{HelperRecord, HelperRecordState, HelperStore};
use ks_code_core::workers::{AT_ONCE, Helper, HelperState, Workers};
use std::sync::Mutex;
use ks_code_voice_wire::model::Model;
use ks_utility::theme::ThemeMode;

use self::updates_view::{Updater, Updating};
use extensions_view::{ExtensionsPage, card_button};
use files_view::Files;
use settings_view::{Page, Section};
use logs_view::LogsPage;
use models_view::OwnForm;
use voice_settings::{VOICE_LANGUAGES, voice_language, voice_model};
use voice_view::Dictation;
use crate::app::set_menus;
use crate::field::{Field, FieldEvent};
use crate::handoff;
use crate::place;
use crate::settings::{APP_NAME, Settings};
use crate::strings::{Language, LanguageChoice, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors, code_font, ui_font};

/// Maps a [`SessionHitKind`] to its localized sidebar tag key (`Spec 84 §3.4`).
pub(crate) fn session_hit_tag_key(kind: SessionHitKind) -> &'static str {
    match kind {
        SessionHitKind::Title => "search.tag.title",
        SessionHitKind::Message => "search.tag.message",
        SessionHitKind::Thinking => "search.tag.thinking",
        SessionHitKind::ToolCall => "search.tag.tool_call",
        SessionHitKind::ToolOutput => "search.tag.tool_output",
    }
}

actions!(shell, [NewThread, OpenFolder, Find, FindSessions, TogglePalette, NextThread, PreviousThread, ToggleFiles, ShowSettings, ReportProblem, Stop, FocusNext, FocusPrevious, Dismiss, MenuUp, MenuDown, MenuChoose, Dictate, CopyChatSelection, SelectAllChat]);

pub fn bind_keys(cx: &mut App) {
    let shell = Some("Shell");
    let popup = Some("Popup");
    cx.bind_keys([
        KeyBinding::new(main_key!("n"), NewThread, shell),
        KeyBinding::new(main_key!("o"), OpenFolder, shell),
        KeyBinding::new(main_key!("f"), Find, shell),
        KeyBinding::new(main_key!("shift-f"), FindSessions, shell),
        KeyBinding::new(main_key!("k"), TogglePalette, shell),
        KeyBinding::new(main_key!("shift-e"), ToggleFiles, shell),
        KeyBinding::new(main_key!(","), ShowSettings, shell),
        KeyBinding::new(main_key!("."), Stop, shell),
        KeyBinding::new("ctrl-tab", NextThread, shell),
        KeyBinding::new("ctrl-shift-tab", PreviousThread, shell),
        KeyBinding::new("ctrl-shift-space", Dictate, shell),
        KeyBinding::new(main_key!("c"), CopyChatSelection, Some("Chat")),
        KeyBinding::new(main_key!("a"), SelectAllChat, Some("Chat")),
        KeyBinding::new("tab", FocusNext, shell),
        KeyBinding::new("shift-tab", FocusPrevious, shell),
        KeyBinding::new("escape", Dismiss, shell),
        KeyBinding::new("up", MenuUp, popup),
        KeyBinding::new("down", MenuDown, popup),
        KeyBinding::new("enter", MenuChoose, popup),
        KeyBinding::new("space", MenuChoose, popup),
        KeyBinding::new("tab", Dismiss, popup),
    ]);
}

/// How everything looks now; the text fields read it as well.
#[derive(Clone, Copy)]
pub struct Look {
    pub language: Language,
    pub colors: Colors,
}

impl Global for Look {}

impl Look {
    pub fn new(language: Language, dark: bool) -> Look {
        Look { language, colors: Colors::new(dark) }
    }
}

pub fn system_is_dark(window: &Window) -> bool {
    matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// Returns `Some(stall_secs)` when the interval since the previous UI tick exceeded
/// `expected + journal::FREEZE_SECS` (indicating the window thread stalled).
fn should_record_freeze(is_active: bool, was_focused: bool, elapsed: Duration, expected: Duration) -> Option<f64> {
    if !is_active || !was_focused {
        return None;
    }
    detect_ui_freeze(elapsed, expected)
}

fn detect_ui_freeze(elapsed: Duration, expected: Duration) -> Option<f64> {
    let stall = elapsed.checked_sub(expected)?;
    let secs = stall.as_secs_f64();
    (secs >= ks_code_core::journal::FREEZE_SECS).then_some(secs)
}

/// How often the window looks whether the `karya` command wrote something or asks for it.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// A window that is not in front, with no answer arriving, looks at the ledger only every this many times.
const LOOK_RARELY: u32 = 5;

/// A list that opens under a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Popup {
    Mode,
    Trust,
    Model,
    PeerReviewer,
    AuxFastModel,
    SessionSpendCap,
    HandOver,
    FallbackModel,
    Language,
    Theme,
    Helpers,
    HelperModel,
    Preset,
    VoiceLanguage,
    VoiceModel,
    SwarmLeader,
    SwarmHelper,
    SwarmReviewer,
    SwarmAtOnce,
    SwarmLimit,
}

/// What the programs of a thread may do without a question. It is for one thread and never written down, so
/// after a restart every thread asks again. Where nothing may change (Plan, Spec, Review), nothing is asked or allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Trust {
    #[default]
    Ask,
    /// Changes of files in the project's folder. Commands still ask.
    Files,
    /// Everything but the tools of a person's own servers: each call of one asks.
    All,
}

/// Tells the browser helper of the person's yes. Called only for a call of it, so without the helper nothing is looked
/// for or connected.
fn approver(data: PathBuf) -> Arc<Approver> {
    Arc::new(move |answer, call| {
        let call = ks_code_browser::message::call(&call.tool, &call.input)?;
        let held = ks_code_browser::link::approve(&data.join("browser"), answer, &call).ok()?;
        Some(Box::new(move |over: &dyn Fn() -> bool| held.wait(over)))
    })
}

impl Trust {
    const ALL: [Trust; 3] = [Trust::Ask, Trust::Files, Trust::All];

    fn word(self) -> &'static str {
        match self {
            Trust::Ask => "ask",
            Trust::Files => "files",
            Trust::All => "all",
        }
    }

    fn allows(self, ask: &Ask) -> bool {
        match self {
            Trust::Ask => false,
            Trust::Files => ask.kind == AskKind::Change && ask.files,
            Trust::All => ask.kind != AskKind::Other,
        }
    }
}

/// A turn that is being answered. Dropping the task stops asking.
struct Running {
    turn: Turn,
    /// Ends a provider's own program at once, also while it is silent.
    stopper: Option<Stopper>,
    /// What to wake when the person has decided.
    decided: Option<Waker>,
    /// Turn user-message seq and project folder captured by `undo_store::snapshot_before_turn`.
    undo_ctx: Option<(Seq, PathBuf)>,
    _task: Task<()>,
}

#[derive(Default)]
struct PeerReviewState {
    machine: ks_code_core::peer_review::PeerReviewMachine,
    main_model: Option<ModelRef>,
    reviewer_model: Option<ModelRef>,
    pending_from_swarm: bool,
    interrupted: bool,
    unavailable_notice: Option<(String, Option<String>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HandOverTarget {
    Leader,
    Helper(String),
    AllWaiting,
    Compact { focus: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FallbackNotice {
    Switched { from: ModelRef, to: ModelRef, first: ModelRef },
    Exhausted,
    TokenLimitReached { model: ModelRef, used: u64, limit: u64 },
    HelpersSwitched { to: ModelRef },
}

struct Telling {
    thread: ThreadId,
    project: ProjectId,
    /// The provider's id and name.
    provider: (String, String),
    question: String,
    model: ModelRef,
    mode: Mode,
    handover: Option<HandOverTarget>,
}

/// Confirmation modal state for deleting one chat or clearing all chats (`Spec 34`).
#[derive(Debug, Clone)]
enum DeleteConfirm {
    All {
        active_count: usize,
        archived_count: usize,
        pinned_count: usize,
        remove_projects: bool,
        running_count: usize,
        lent: bool,
    },
    One {
        thread_id: ThreadId,
        title: String,
        child_titles: Vec<String>,
        pinned_count: usize,
        running_count: usize,
        lent: bool,
    },
}

#[cfg(test)]
type ClipboardTagsReader = Box<dyn Fn() -> (Vec<String>, bool)>;

pub struct Shell {
    ledger: Ledger,
    ledger_compact_cancel: Arc<std::sync::atomic::AtomicBool>,
    ledger_compact_started: bool,
    providers: Providers,
    settings: Settings,
    settings_path: Option<PathBuf>,
    system: Language,
    projects: Vec<(Project, Vec<Thread>)>,
    archived_threads: Vec<Thread>,
    archived_open: bool,
    hovered_thread: Option<ThreadId>,
    /// Chat entry index currently under the mouse (for hover-only message actions; `Spec 42` win 3).
    hovered_entry: Option<usize>,
    /// Folded tool-run groups toggled open by the user (keyed by first tool entry index; `Spec 42` win 4).
    open_tool_groups: HashSet<usize>,
    /// Last-activity timestamp (`at_ms`) per thread id, refreshed with `reload_sidebar`.
    thread_times: HashMap<String, i64>,
    /// Whether the composer's `+` menu (Add picture, Files, Terminal, Review) is open (`Spec 42`).
    plus_menu_open: bool,
    archive_undo: Option<(ThreadId, SharedString, Instant)>,
    delete_confirm: Option<DeleteConfirm>,
    delete_cancel_focus: FocusHandle,
    open: Option<Thread>,
    /// What the open thread is a branch of.
    parent: Option<SharedString>,
    entries: Vec<Entry>,
    /// Where the open thread stands between its turns.
    standing: Standing,
    /// The file that the spec which waits would be locked into.
    spec_place: Option<SharedString>,
    /// The thread has a locked spec in a file, which the waiting one can take the place of.
    spec_there: bool,
    /// What that would change, while the person looks at it.
    spec_change: Option<SpecChange>,
    /// What the person chose for the next question of a thread, when it is not what the thread is at.
    modes: HashMap<String, Mode>,
    trusts: HashMap<String, Trust>,
    /// The `karya` command is in the middle of an answer: this window only shows what it writes.
    elsewhere: bool,
    /// A question that waits until the person knows where it goes.
    telling: Option<Telling>,
    /// Per-thread pending consent requests queued by background fallback failures (keyed by thread id
    /// so a limit on project A never shows on or writes consent for an open project B).
    background_consents: HashMap<String, Telling>,
    list: ListState,
    /// What is written but not sent, for each thread but the open one. Not stored.
    drafts: HashMap<String, String>,
    running: HashMap<String, Running>,
    composer: Entity<Field>,
    search: Entity<Field>,
    hits: Option<Vec<Hit>>,
    session_hits: Option<Vec<SessionHit>>,
    fts_session_mode: bool,
    palette: crate::utilities_palette::PaletteState,
    palette_input: Entity<Field>,
    #[cfg(test)]
    clipboard_tags_override: Option<ClipboardTagsReader>,
    settings_shown: bool,
    /// The section of Settings chosen last. Not stored.
    settings_at: Section,
    /// The page of an extension that Configure opened, or None for their overview.
    extension_at: Option<Page>,
    files: Files,
    extensions: ExtensionsPage,
    dictation: Dictation,
    logs_page: LogsPage,
    connected: connected_view::ConnectedPage,
    logs_filter: Entity<Field>,
    /// Where a log goes: file, line and name.
    logs_place: Entity<Field>,
    /// Settings, Dictation: words and names that the person adds to the dictionary.
    voice_words: Entity<Field>,
    /// Settings, Updates & Support: one-sentence "Report a problem" note for the local journal.
    journal_note: Entity<Field>,
    report_open: bool,
    report_severity: ks_code_core::journal::Severity,
    report_status: Option<SharedString>,
    saved_reports: Vec<ks_code_core::journal::SavedReport>,
    recent_journal: Vec<ks_code_core::journal::Entry>,
    journal_loaded: bool,
    /// Settings, Updates & Support: Spec 96 offline "Note an issue or idea" (`user-notes.jsonl`).
    ledger_note: Entity<Field>,
    ledger_note_open: bool,
    ledger_note_kind: ks_code_core::offline_ledger::NoteKind,
    ledger_note_status: Option<SharedString>,
    ledger_open_notes_count: usize,
    ledger_fault_count: usize,
    own: OwnForm,
    updating: Updating,
    popup: Option<(Popup, usize)>,
    popup_focus: FocusHandle,
    /// Where the focus goes when the popup closes.
    before_popup: Option<FocusHandle>,
    handover_target: Option<HandOverTarget>,
    /// Reset times reported on the most recent limit-reached failure per thread.
    limit_resets: HashMap<String, Option<String>>,
    /// Persisted helpers loaded for the currently open thread.
    thread_helpers: Vec<Helper>,
    /// Raw helper records for the currently open thread (optional 1.6.0+ review/settle metadata).
    thread_helper_records: Vec<HelperRecord>,
    /// Single shared `HelperStore` per thread so `Turn` and `standalone_workers` never diverge.
    helper_stores: HashMap<String, Arc<Mutex<HelperStore>>>,
    /// Helpers handed over after a turn ended, kept alive per thread until done.
    standalone_workers: HashMap<String, Workers>,
    /// Unified "Waiting for you" queue and single answer door (`Spec 24 §6`).
    attention: AttentionHub,
    /// Per-item repeat notice tracker (fires once unfocused, repeats once at 10m, then never).
    notice_tracker: crate::notice::RepeatNoticeTracker,
    /// Per-thread automatic fallback runtime state (in memory only; never in `conversations.db`).
    fallback_states: HashMap<String, FallbackState>,
    /// Per-thread fallback list override loaded from sealed `<data>/helpers/<thread>`.
    fallback_overrides: HashMap<String, Vec<FallbackEntry>>,
    /// Active fallback notice shown above the composer per thread.
    fallback_notices: HashMap<String, FallbackNotice>,
    /// Accumulated billable fallback token deltas flushed off the window thread once an answer ends.
    pending_fallback_usage: HashMap<String, HashMap<ModelRef, u64>>,
    /// Signals from background fallback-usage flushes so `end()` waits up to 1 s before exit.
    pending_fallback_flushes: Vec<std::sync::mpsc::Receiver<()>>,
    /// Providers that failed with `NoProgram` or `NotAllowed` in this session (sorted last).
    unusable_providers: HashSet<String>,
    /// Optional token-limit input in Settings -> Models & Agents -> Automatic switching.
    fallback_token_field: Entity<Field>,
    fallback_error: Option<SharedString>,
    swarm_ui: swarm_view::SwarmUi,
    agents_view: Entity<swarm_view::AgentsPaneView>,
    swarm_tell: Entity<Field>,
    expanded_tools: HashSet<Seq>,
    window_focused: bool,
    /// What the tool gate decided in the latest answer of each chat.
    gate_logs: HashMap<String, ks_code_core::agent_gate::GateLog>,
    /// What the live pill shows now.
    pill: Option<ks_code_cli::pill::View>,
    /// Latest measured output generation speed (`tok/s`) per provider id (in-memory only, zero network).
    model_speeds: std::collections::BTreeMap<String, f64>,
    /// Unread answers finished while the window was unfocused (cleared on activation).
    unread_done: usize,
    /// Last badge count sent to the OS Dock/taskbar (avoids redundant updates).
    last_badge: usize,
    /// Last badge count reflected in the window title (updated in `set_title` / `sync_badge_title` / `render`).
    last_titled_badge: usize,
    /// Handle to the shell window so badge title updates work even while minimised.
    window_handle: gpui::AnyWindowHandle,
    /// Focus handle bound to the composer's model dropdown button (used by self-test `model-switch`).
    pub(crate) model_focus: FocusHandle,
    /// Last theme mode + dark bit pushed to OS window chrome (prevents appearance-observer loops).
    last_chrome_theme: Option<(ThemeMode, bool)>,
    /// Active quit confirmation dialog `(running_answers, running_helpers)` when closing with work in flight.
    quit_prompt: Option<(usize, usize)>,
    /// Set while the window is away and the work goes on.
    background: Option<background_view::Background>,
    /// Held while an agent works, so that the computer does not fall asleep.
    awake: Option<ks_code_cli::awake::Awake>,
    /// Active Bypass confirmation dialog for a thread (`D102`).
    bypass_confirm: Option<ThreadId>,
    /// Per-row text/number inputs for free-form `ask_person` questions (`07:59` point 7).
    attention_inputs: HashMap<String, Entity<Field>>,
    /// Active New Project / Edit Context form (`Step 4c`).
    project_form: Option<Entity<crate::project_form_view::ProjectFormView>>,
    /// Whether the 3-column wide board view is currently shown (`Step 4c`).
    wide_board_shown: bool,
    wide_board: Option<Entity<crate::wide_view::WideView>>,
    /// Block 1D (`!command` & `!!command`): ephemeral local output, running cancel handles, & pending next-message output.
    pending_own_command: HashMap<String, String>,
    running_own_command: HashMap<String, (String, Arc<std::sync::atomic::AtomicBool>)>,
    local_command_output: HashMap<String, crate::own_command::LocalCommandOutput>,
    own_command_notice: crate::own_command::ShareNoticeState,
    own_command_show_notice: bool,
    /// Block 1B (`@` mention popup & `"Send to…"` picker on answers).
    mention_popup: Option<Entity<crate::mention_view::MentionPopup>>,
    send_to_picker: Option<(usize, Entity<crate::mention_view::SendToPicker>)>,
    /// Block 1C (comment on a changed line).
    changes_view: Option<Entity<crate::changes_view::ChangesView>>,
    /// Block 2 (Spec 28 local viewer door for live `karya` terminal attachment).
    door_server: Option<ks_code_core::door::DoorServer>,
    door_snapshot: Arc<Mutex<DoorSnapshotState>>,
    door_rx: std::sync::mpsc::Receiver<DoorCmd>,
    door_wake: Arc<DoorWake>,
    /// Block 3 (Spec 14 part 2 inter-agent mail + `08:39` rights check).
    mailbox: ks_code_core::mail::MailBox,
    /// Mail message ids sent to a working conversation that couldn't take `tell` (auto-deliver in `after_turn`).
    queued_mail_after_turn: HashSet<String>,
    /// Pending `wait_chat` calls: `(sender_thread, call_id, target_thread, deadline_ms)`.
    pending_mail_waits: Vec<(ThreadId, String, ThreadId, u64)>,
    /// Status feedback under Settings -> General -> "Install CLI command".
    cli_install_status: Option<SharedString>,
    /// Block 4 (Spec 29 §2 tasks in order).
    chain_view: Option<Entity<crate::chain_view::ChainView>>,
    chain_stores: HashMap<String, ks_code_core::chain::ChainStore>,
    active_chains: HashMap<String, ActiveChainRun>,
    /// Stopped chain worktrees waiting until their helper thread exits before deletion.
    pending_chain_cleanups: Vec<(ProjectId, ThreadId, String, PathBuf)>,
    /// Block 5 (Spec 29 §3 conversation groups & two side by side).
    group_files: HashMap<String, ks_code_core::projects_store::ProjectFile>,
    group_new_for: Option<ProjectId>,
    project_menu_for: Option<ProjectId>,
    group_rename: Option<(ProjectId, String)>,
    group_move_for: Option<(ProjectId, ThreadId)>,
    group_input: Entity<Field>,
    beside_view: Option<Entity<crate::beside_view::BesideView>>,
    beside_thread_id: Option<ThreadId>,
    side_layout: crate::beside_view::SideBySideLayout,
    beside_drag_last_x: Option<f32>,
    #[cfg(feature = "ks-selftest")]
    terminal_preview: Option<Entity<selftest::TerminalPreview>>,
    /// 30 ms streaming text delta coalescer to avoid redrawing on every token chunk.
    stream_coalescer: StreamCoalescer,
    compact_ui: crate::compact_view::CompactViewState,
    compact_record: Option<ks_code_core::compact::CompactRecord>,
    show_earlier_cleared: bool,
    journal_card: Option<Entity<crate::journal_card_view::JournalCardView>>,
    btw_view: Option<(ThreadId, Entity<crate::btw_view::BtwView>, Subscription)>,
    btw_restore_agents: bool,
    undo_modal: crate::undo_view::UndoModalState,
    undo_question: Option<(ThreadId, String)>,
    pending_pictures: crate::pictures_view::PendingPictures,
    chat_drag_y: Option<Pixels>,
    chat_scroll_timer_active: bool,
    compact_override: HashMap<String, ks_code_core::compact::CompactThreshold>,
    compact_running: HashMap<String, CompactJob>,
    /// Monotonic per-thread generation bumped on any compact/clear/undo/threshold change so stale
    /// background summaries never overwrite newer state.
    compact_gen: HashMap<String, u64>,
    rules_pending: HashMap<String, (ProjectId, ks_code_core::rules::ProjectRules, Telling)>,
    rules_skipped: HashSet<String>,
    focus: FocusHandle,
    chat_focus: FocusHandle,
    chat_selection: std::rc::Rc<std::cell::RefCell<crate::selectable_text::ChatSelectionState>>,
    error: Option<SharedString>,
    ended: bool,
    /// The looks left out since the last one.
    skipped: u32,
    /// One-shot late-answer permits keyed by `thread_id`: `(ask_kind, ask_what, ask_detail, reply)`.
    /// Consumed once on an exact match so a restarted agent runs the approved command once (`07:59` point 3).
    late_permits: HashMap<String, (String, String, String, Reply)>,
    /// Late answers queued while their conversation was still busy; drained in `after_turn`.
    queued_late_answers: Vec<(String, AnswerReply, AnswerFrom)>,
    /// Sealed queue of messages written while an answer runs (`Feature A`, `08:27`).
    message_queue: crate::queue_view::QueueStore,
    /// Threads that still have pre-restart queued messages in `message_queue` waiting to be restored on open.
    unrestored_queue_threads: HashSet<String>,
    /// Threads whose queued follow-ups are paused after `Stop` (`Esc`) waiting on Resume/Edit/Clear (`Spec 84`).
    paused_queue_threads: HashSet<String>,
    /// Mid-turn `tell` messages not yet followed by any provider delta (restored if the turn ends before reading them).
    in_flight_tells: HashMap<String, Vec<String>>,
    /// Monotonic counter for mid-turn `MessageAdded` ids (no new ledger event).
    next_tell_id: u64,
    /// Project created by the currently open New Project form whose context save failed (safe to retry).
    pending_created_project: Option<(String, ProjectId)>,
    /// Agni Forge pop-up & Settings install state (`Spec 30 §6`).
    agni_popup: Option<Entity<crate::agni_popup_view::AgniPopupView>>,
    agni_check_in_flight: bool,
    agni_install_status: Option<SharedString>,
    /// Karya CodeSweep per-thread results, one-shot agent-send guard, and Stop cancel flag (`Spec 30`).
    codesweep_results: HashMap<String, codesweep_glue::CodeSweepSummary>,
    codesweep_sent_threads: HashSet<String>,
    /// One for each CodeSweep that runs; true stops it.
    codesweep_runs: Vec<Arc<std::sync::atomic::AtomicBool>>,
    /// Answers whose changed files are still looked at before their review begins.
    reviews_to_come: usize,
    /// Uncommitted file snapshots captured right before each answer starts (keyed by `thread_id`).
    pre_answer_snapshots: HashMap<String, HashMap<String, String>>,
    /// Spec 31 next-message suggestion state (in memory only, empty while switch is off).
    next_message: next_message_glue::NextMessageState,
    /// Last time `look_around` ran, used to detect UI stalls >= `FREEZE_SECS` (`journal::record_freeze`).
    last_tick: Instant,
    /// Per-thread Spec 40 automated peer-review state machine & metadata.
    peer_review: HashMap<String, PeerReviewState>,
    /// User-role ledger messages initiated automatically by Karya (rendered with `"Started by Karya"`).
    karya_started_messages: HashSet<(String, Seq)>,
    /// Threads running an Antigravity native `/swarm` turn with start time for the single Agents row.
    antigravity_swarm_threads: HashMap<String, Instant>,
    #[cfg(test)]
    render_count: std::cell::Cell<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    #[allow(clippy::too_many_arguments)]
    pub fn new(ledger: Ledger, providers: Providers, updater: Updater, settings: Settings, settings_path: Option<PathBuf>, system: Language, window: &mut Window, cx: &mut Context<Self>) -> Shell {
        // The fields read the look when they are drawn, so it is there before them.
        cx.set_global(Look::new(settings.language.language(system), false));
        let attention = match ledger.data_folder() {
            Some(dir) => AttentionHub::open(dir.to_path_buf(), ledger.attention_seal()),
            None => AttentionHub::in_memory(),
        };
        let message_queue = match ledger.data_folder() {
            Some(dir) => crate::queue_view::QueueStore::open(dir.to_path_buf(), ledger.queue_seal()),
            None => crate::queue_view::QueueStore::in_memory(),
        };
        // Keep persisted queued messages in the sealed file until each conversation is opened,
        // so closing the app before opening a conversation never loses them (Claude 10:25).
        let unrestored_queue_threads: HashSet<String> = message_queue.thread_ids().into_iter().collect();
        let initial_drafts: HashMap<String, String> = HashMap::new();
        let shell_entity = cx.entity().clone();
        let agents_view = cx.new(|cx| swarm_view::AgentsPaneView::new(&shell_entity, cx));
        let composer = cx.new(|cx| Field::new("composer", 10, cx).borderless());
        let search = cx.new(|cx| Field::new("search", 1, cx).with_start_room(px(20.)));
        let palette_input = cx.new(|cx| Field::new("palette-input", 1, cx));
        let logs_filter = cx.new(|cx| Field::new("logs-filter", 1, cx));
        let logs_place = cx.new(|cx| Field::new("logs-place", 1, cx));
        let voice_words = cx.new(|cx| Field::new("voice-words", 4, cx));
        let fallback_token_field = cx.new(|cx| Field::new("fallback-token-limit", 1, cx));
        let swarm_tell = cx.new(|cx| Field::new("swarm-tell", 2, cx));
        let journal_note = cx.new(|cx| Field::new("journal-note", 1, cx));
        let ledger_note = cx.new(|cx| Field::new("ledger-note", 2, cx));
        let own = OwnForm::new(cx);
        let mut subscriptions = vec![
            cx.subscribe_in(&composer, window, |this, field, event, window, cx| match event {
                FieldEvent::Submit => {
                    if this.compact_ui.slash_popup.open {
                        if let Some(action) = this.compact_ui.slash_popup.accept_selected() {
                            this.composer.update(cx, |f, cx| {
                                f.set("", cx);
                                f.set_intercept_arrows(this.mention_popup.is_some());
                            });
                            this.handle_compact_action(action, window, cx);
                        } else {
                            this.compact_ui.slash_popup.dismiss();
                            this.composer.update(cx, |f, _| f.set_intercept_arrows(this.mention_popup.is_some()));
                        }
                        cx.notify();
                        return;
                    }
                    this.send(window, cx);
                }
                FieldEvent::Up => {
                    if this.compact_ui.slash_popup.open {
                        this.compact_ui.slash_popup.move_up();
                    } else if let Some(mention) = this.mention_popup.clone() {
                        mention.update(cx, |m, _| m.move_up());
                    }
                    cx.notify();
                }
                FieldEvent::Down => {
                    if this.compact_ui.slash_popup.open {
                        this.compact_ui.slash_popup.move_down();
                    } else if let Some(mention) = this.mention_popup.clone() {
                        mention.update(cx, |m, _| m.move_down());
                    }
                    cx.notify();
                }
                FieldEvent::AltSubmit => {
                    if this.open_turn().is_some() {
                        this.send_queued(crate::queue_view::QueueKind::AfterAnswer, cx);
                    } else {
                        field.update(cx, |f, cx| f.insert_newline(window, cx));
                    }
                }
                FieldEvent::Cancel => this.dismiss(window, cx),
                FieldEvent::Changed => {
                    let current = field.read(cx).text().to_owned();
                    if let Some(tid) = this.open.as_ref().map(|t| t.id.0.clone()) {
                        this.on_composer_typed_for_suggestion(&tid, cx);
                    }
                    this.compact_ui.slash_popup.update_from_input(&current);
                    this.update_mention_popup(&current, window, cx);
                    let intercept = this.compact_ui.slash_popup.open || this.mention_popup.is_some();
                    field.update(cx, |f, _| f.set_intercept_arrows(intercept));
                    cx.notify();
                }
                FieldEvent::SuggestionAccepted => {
                    cx.notify();
                }
                FieldEvent::ImagePasted => {
                    if let Some(res) = field.update(cx, |f, _| f.take_pasted_image()) {
                        match res {
                            Ok((name, _, bytes)) => {
                                let _ = this.pending_pictures.add(Some(&name), bytes);
                            }
                            Err(err) => {
                                this.pending_pictures.set_error(err);
                            }
                        }
                        cx.notify();
                    }
                }
            }),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed => this.find(cx),
                FieldEvent::Submit => {
                    if let Some(thread) = this
                        .session_hits
                        .iter()
                        .flatten()
                        .next()
                        .map(|h| h.thread.clone())
                        .or_else(|| this.hits.iter().flatten().next().map(|h| h.thread.clone()))
                    {
                        this.show(&thread, window, cx);
                    }
                }
                FieldEvent::AltSubmit | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Cancel => {
                    this.fts_session_mode = false;
                    let l = this.language();
                    this.search.update(cx, |f, cx| {
                        f.set("", cx);
                        f.set_words(l.t("sidebar.search"), l.t("sidebar.search"), cx);
                    });
                    this.find(cx);
                    this.focus_main(window, cx);
                }
            }),
            cx.subscribe_in(&palette_input, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed => {
                    let q = this.palette_input.read(cx).text().to_owned();
                    if let Some(port) = this.palette.set_query(q) {
                        this.probe_palette_port(port, cx);
                    }
                    cx.notify();
                }
                FieldEvent::Submit => {
                    if let Some(port) = crate::utilities_palette::parse_port_query(&this.palette.query) {
                        this.probe_palette_port(port, cx);
                    }
                }
                FieldEvent::Cancel => this.close_palette(window, cx),
                FieldEvent::AltSubmit | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
            }),
            cx.subscribe_in(&logs_filter, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed => cx.notify(),
                FieldEvent::Submit | FieldEvent::AltSubmit | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.subscribe_in(&logs_place, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit => this.add_log(cx),
                FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.subscribe_in(&voice_words, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit => this.add_voice_words(cx),
                FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.subscribe_in(&journal_note, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit => this.save_journal_note(cx),
                FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.subscribe_in(&ledger_note, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit => this.save_offline_ledger_note(cx),
                FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.subscribe_in(&swarm_tell, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit | FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            }),
            cx.observe_window_appearance(window, |this, window, cx| this.apply_look(window, cx)),
            cx.observe_window_bounds(window, |this, window, cx| this.settings.window = Some(place::current(window, cx))),
            cx.on_app_quit(|this, _| {
                this.end();
                async {}
            }),
            cx.on_release(|this, _| this.end()),
        ];
        subscriptions.extend(own.fields().map(|field| {
            cx.subscribe_in(field, window, |this, _, event, window, cx| match event {
                FieldEvent::Changed | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
                FieldEvent::Submit => this.add_own(cx),
                FieldEvent::AltSubmit => {}
                FieldEvent::Cancel => this.dismiss(window, cx),
            })
        }));
        let door_snapshot = Arc::new(Mutex::new(DoorSnapshotState {
            base: ks_code_core::door::DoorSnapshot {
                owner: ks_code_core::door::DoorOwnerKind::App,
                seq: 0,
                conversations: Vec::new(),
                waiting: Vec::new(),
                active_thread: None,
                active_text: String::new(),
                active_running: false,
                recent_lines: Vec::new(),
            },
            per_thread: HashMap::new(),
        }));
        let (door_tx, door_rx) = std::sync::mpsc::channel::<DoorCmd>();
        let door_wake = Arc::new(DoorWake::new());
        let door_server = ledger.data_folder().and_then(|d| {
            let handler = Arc::new(AppDoorHandler {
                snapshot: Arc::clone(&door_snapshot),
                tx: door_tx,
                wake: Arc::clone(&door_wake),
            });
            ks_code_core::door::DoorServer::start(d, ks_code_core::door::DoorOwnerKind::App, env!("CARGO_PKG_VERSION"), handler).ok()
        });
        let mailbox = match ledger.data_folder() {
            Some(d) => ks_code_core::mail::MailBox::open(d.to_path_buf(), ledger.mail_seal()),
            None => ks_code_core::mail::MailBox::in_memory(),
        };
        let init_lang = settings.language.language(system);
        let group_input = cx.new(|cx| {
            let mut f = Field::new("group-input", 1, cx);
            f.set_words(init_lang.t("group.placeholder"), init_lang.t("group.placeholder"), cx);
            f
        });
        subscriptions.push(cx.subscribe(&group_input, |this, _, event, cx| match event {
            FieldEvent::Submit => this.commit_group_input(cx),
            FieldEvent::Cancel => {
                this.group_new_for = None;
                this.group_rename = None;
                cx.notify();
            }
            FieldEvent::Changed | FieldEvent::AltSubmit | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
        }));
        let mut shell = Shell {
            ledger,
            ledger_compact_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ledger_compact_started: false,
            providers,
            settings,
            settings_path,
            system,
            projects: Vec::new(),
            archived_threads: Vec::new(),
            archived_open: false,
            hovered_thread: None,
            hovered_entry: None,
            open_tool_groups: HashSet::new(),
            thread_times: HashMap::new(),
            plus_menu_open: false,
            archive_undo: None,
            delete_confirm: None,
            delete_cancel_focus: cx.focus_handle(),
            open: None,
            parent: None,
            entries: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            drafts: initial_drafts,
            running: HashMap::new(),
            standing: Standing::default(),
            spec_place: None,
            spec_there: false,
            spec_change: None,
            modes: HashMap::new(),
            trusts: HashMap::new(),
            elsewhere: false,
            telling: None,
            background_consents: HashMap::new(),
            composer,
            search,
            hits: None,
            session_hits: None,
            fts_session_mode: false,
            palette: crate::utilities_palette::PaletteState::default(),
            palette_input,
            #[cfg(test)]
            clipboard_tags_override: None,
            settings_shown: false,
            settings_at: Section::default(),
            extension_at: None,
            files: Files::default(),
            extensions: ExtensionsPage::default(),
            dictation: Dictation::default(),
            logs_page: LogsPage::default(),
            connected: connected_view::ConnectedPage::default(),
            logs_filter,
            logs_place,
            voice_words,
            journal_note,
            report_open: false,
            report_severity: ks_code_core::journal::Severity::default(),
            report_status: None,
            saved_reports: Vec::new(),
            recent_journal: Vec::new(),
            journal_loaded: false,
            ledger_note,
            ledger_note_open: false,
            ledger_note_kind: ks_code_core::offline_ledger::NoteKind::Bug,
            ledger_note_status: None,
            ledger_open_notes_count: 0,
            ledger_fault_count: 0,
            own,
            updating: Updating::new(updater, cx),
            popup: None,
            popup_focus: cx.focus_handle(),
            before_popup: None,
            handover_target: None,
            limit_resets: HashMap::new(),
            thread_helpers: Vec::new(),
            thread_helper_records: Vec::new(),
            helper_stores: HashMap::new(),
            standalone_workers: HashMap::new(),
            attention,
            notice_tracker: crate::notice::RepeatNoticeTracker::new(),
            fallback_states: HashMap::new(),
            fallback_overrides: HashMap::new(),
            fallback_notices: HashMap::new(),
            pending_fallback_usage: HashMap::new(),
            pending_fallback_flushes: Vec::new(),
            unusable_providers: HashSet::new(),
            fallback_token_field,
            fallback_error: None,
            swarm_ui: swarm_view::SwarmUi::default(),
            agents_view,
            swarm_tell,
            expanded_tools: HashSet::new(),
            window_focused: true,
            gate_logs: HashMap::new(),
            pill: None,
            model_speeds: std::collections::BTreeMap::new(),
            unread_done: 0,
            last_badge: 0,
            last_titled_badge: 0,
            quit_prompt: None,
            background: None,
            awake: None,
            bypass_confirm: None,
            attention_inputs: HashMap::new(),
            project_form: None,
            wide_board_shown: false,
            wide_board: None,
            pending_own_command: HashMap::new(),
            running_own_command: HashMap::new(),
            local_command_output: HashMap::new(),
            own_command_notice: crate::own_command::ShareNoticeState::new(),
            own_command_show_notice: false,
            mention_popup: None,
            send_to_picker: None,
            changes_view: None,
            door_server,
            door_snapshot,
            door_rx,
            door_wake,
            mailbox,
            queued_mail_after_turn: HashSet::new(),
            pending_mail_waits: Vec::new(),
            cli_install_status: None,
            chain_view: None,
            chain_stores: HashMap::new(),
            active_chains: HashMap::new(),
            pending_chain_cleanups: Vec::new(),
            group_files: HashMap::new(),
            group_new_for: None,
            project_menu_for: None,
            group_rename: None,
            group_move_for: None,
            group_input,
            beside_view: None,
            beside_thread_id: None,
            side_layout: crate::beside_view::SideBySideLayout::new(),
            beside_drag_last_x: None,
            #[cfg(feature = "ks-selftest")]
            terminal_preview: None,
            stream_coalescer: StreamCoalescer::default(),
            compact_ui: crate::compact_view::CompactViewState::default(),
            compact_record: None,
            show_earlier_cleared: false,
            journal_card: None,
            btw_view: None,
            btw_restore_agents: false,
            undo_modal: crate::undo_view::UndoModalState::default(),
            undo_question: None,
            pending_pictures: crate::pictures_view::PendingPictures::new(),
            chat_drag_y: None,
            chat_scroll_timer_active: false,
            compact_override: HashMap::new(),
            compact_running: HashMap::new(),
            compact_gen: HashMap::new(),
            rules_pending: HashMap::new(),
            rules_skipped: HashSet::new(),
            focus: cx.focus_handle(),
            chat_focus: cx.focus_handle(),
            model_focus: cx.focus_handle().tab_stop(true),
            window_handle: window.window_handle(),
            last_chrome_theme: None,
            chat_selection: std::rc::Rc::new(std::cell::RefCell::new(crate::selectable_text::ChatSelectionState::new())),
            error: None,
            ended: false,
            skipped: 0,
            late_permits: HashMap::new(),
            queued_late_answers: Vec::new(),
            message_queue,
            unrestored_queue_threads,
            paused_queue_threads: HashSet::new(),
            in_flight_tells: HashMap::new(),
            next_tell_id: 0,
            pending_created_project: None,
            agni_popup: None,
            agni_check_in_flight: false,
            agni_install_status: None,
            codesweep_results: HashMap::new(),
            codesweep_sent_threads: HashSet::new(),
            codesweep_runs: Vec::new(),
            reviews_to_come: 0,
            pre_answer_snapshots: HashMap::new(),
            next_message: next_message_glue::NextMessageState::default(),
            last_tick: Instant::now(),
            peer_review: HashMap::new(),
            karya_started_messages: HashSet::new(),
            antigravity_swarm_threads: HashMap::new(),
            #[cfg(test)]
            render_count: std::cell::Cell::new(0),
            _subscriptions: subscriptions,
        };
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.window_focused = in_front(window);
            this.background_activation(this.window_focused);
            if this.window_focused {
                this.skipped = 0;
                this.unread_done = 0;
                this.refresh_needs_you_badge();
                this.sync_badge_title(cx);
                this.look_at_ledger(cx);
                this.connected_nudge(cx);
            }
        });
        let entity_for_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            entity_for_close
                .update(cx, |this, cx| this.close_window(window, cx))
                .unwrap_or(true)
        });
        shell._subscriptions.push(activation);
        shell.apply_look(window, cx);
        shell.reload_sidebar();
        shell.sync_attention_inputs(cx);
        if let Some(thread) = shell.settings.thread.clone() {
            shell.show(&ThreadId(thread), window, cx);
        }
        shell.focus_main(window, cx);
        shell.updates_at_start(window, cx);
        if shell.ledger.plain_left() {
            shell.error = Some(shell.language().t("error.plain_left"));
        }
        // Off: nothing of Connected Computers is read or started. On: only after the first frame.
        if shell.settings.connected.on {
            cx.on_next_frame(window, |this, _, cx| this.connected_at_start(cx));
        }
        // Retry any pending private-repo journal push once on startup (re-checks remote + 404).
        if shell.settings.journal_mirror_enabled
            && shell.settings.journal_mirror_pending_push
            && let (Some(folder), Some(remote)) = (
                shell.settings.journal_mirror_folder.clone(),
                shell.settings.journal_mirror_remote.clone(),
            )
        {
            let cfg = ks_code_core::journal_entry::MirrorConfig {
                folder: PathBuf::from(folder),
                confirmed_remote: remote,
            };
            cx.spawn_in(window, async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        ks_code_core::journal_entry::try_push_pending_mirror_default(&cfg)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if res.is_ok() {
                        this.settings.journal_mirror_pending_push = false;
                        this.save_settings();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK_EVERY).await;
                if this.update_in(cx, |this, window, cx| this.look_around(window, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        if shell.door_server.is_some() {
            let wake = Arc::clone(&shell.door_wake);
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    DoorWait(&wake).await;
                    let stop = this.update_in(cx, |this, window, cx| {
                        if this.ended || this.door_server.is_none() {
                            return true;
                        }
                        this.drain_door_commands(window, cx);
                        false
                    });
                    if stop.unwrap_or(true) {
                        return;
                    }
                }
            })
            .detach();
        }
        shell.refresh_needs_you_badge();
        ks_code_core::journal::record_app_start(crate::app::start_elapsed_secs());
        shell
    }

    fn language(&self) -> Language {
        self.settings.language.language(self.system)
    }

    fn apply_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let l = self.language();
        let mode = self.settings.theme;
        let dark = mode.is_dark(system_is_dark(window));
        if self.last_chrome_theme != Some((mode, dark)) {
            self.last_chrome_theme = Some((mode, dark));
            crate::app::apply_window_chrome_theme(mode, dark, cx);
        }
        cx.set_global(Look::new(l, dark));
        self.own.set_words(l, cx);
        self.composer.update(cx, |f, cx| f.set_words(l.t("composer.label"), l.t("composer.placeholder"), cx));
        self.search.update(cx, |f, cx| f.set_words(l.t("sidebar.search"), l.t("sidebar.search"), cx));
        self.palette_input.update(cx, |f, cx| f.set_words(l.t("palette.placeholder"), l.t("palette.placeholder"), cx));
        self.logs_filter.update(cx, |f, cx| f.set_words(l.t("logs.filter"), l.t("logs.filter"), cx));
        self.logs_place.update(cx, |f, cx| f.set_words(l.t("logs.add"), l.t("logs.add.example"), cx));
        self.voice_words.update(cx, |f, cx| f.set_words(l.t("extensions.voice.words"), l.t("extensions.voice.words_example"), cx));
        self.fallback_token_field.update(cx, |f, cx| f.set_words(l.t("fallback.token_limit"), l.t("fallback.token_limit"), cx));
        self.journal_note.update(cx, |f, cx| f.set_words(l.t("journal.note.label"), l.t("journal.note.placeholder"), cx));
        self.ledger_note.update(cx, |f, cx| f.set_words(l.t("ledger.note.label"), l.t("ledger.note.placeholder"), cx));
        set_menus(l, cx);
        self.set_title(window);
        self.list.remeasure();
        cx.notify();
    }

    fn title_of(&self, title: &str) -> SharedString {
        if title.is_empty() { self.language().t("thread.untitled") } else { SharedString::from(title.to_owned()) }
    }

    fn formatted_window_title(&self) -> String {
        let base = match self.open.as_ref().or(self.connected.viewing.as_ref().map(|v| &v.thread)) {
            Some(t) => format!("{} - {APP_NAME}", self.title_of(&t.title)),
            None => APP_NAME.to_owned(),
        };
        crate::notice::format_title_with_badge(&base, self.last_badge)
    }

    fn set_title(&mut self, window: &mut Window) {
        let title = self.formatted_window_title();
        self.last_titled_badge = self.last_badge;
        window.set_window_title(&title);
    }

    /// Shows why something did not work. The result is none then.
    fn ok<T, E: std::fmt::Display>(&mut self, result: Result<T, E>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.error = Some(self.language().with("error.save", "reason", &e.to_string()));
                None
            }
        }
    }

    // ---- Together with the `karya` command ----

    /// Whether this window may write. It takes over when no other app is in the middle of an answer.
    fn may_write(&mut self) -> bool {
        let owner = self.ledger.is_owner();
        let taken = self.ledger.take_over_if_idle();
        match self.ok(taken) {
            Some(true) => {
                if !owner {
                    self.read_along();
                }
                true
            }
            Some(false) => {
                self.read_along();
                self.error = Some(self.language().t("elsewhere.busy"));
                false
            }
            None => false,
        }
    }

    /// Shows what another app wrote. An answer that was still running here was cut off by it.
    fn read_along(&mut self) {
        if !self.ledger.is_owner() {
            self.running.clear();
        }
        self.elsewhere = self.ledger.busy_elsewhere().unwrap_or(false);
        self.reload_sidebar();
        self.reload_thread();
    }

    /// What the window does every second. A link or a second start waits for it, so that is looked at each
    /// time; the ledger only every fifth time while the window is behind and no answer arrives.
    fn look_around(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let is_active = in_front(window);
        if let Some(stall_secs) = should_record_freeze(is_active, self.window_focused, elapsed, LOOK_EVERY) {
            ks_code_core::journal::record_freeze(stall_secs);
        }
        self.window_focused = is_active;
        self.poll_active_chains(cx);
        self.resolve_expired_mail_waits();
        self.drain_requeued_asks();
        self.sync_badge_title(cx);
        self.drain_door_commands(window, cx);
        self.sync_door_snapshot();
        self.sync_attention_inputs(cx);
        self.notify_attention_if_due();
        if is_active || !self.running.is_empty() || self.skipped + 1 >= LOOK_RARELY {
            self.skipped = 0;
            self.look_at_ledger(cx);
        } else {
            self.skipped += 1;
        }
        let asked = self.settings_path.as_deref().and_then(Path::parent).and_then(handoff::asked_to_show);
        if let Some(clicked) = ks_code_cli::pill::take_clicked() {
            self.drain_clicked_thread(clicked, window, cx);
        }
        if let Some(thread) = asked {
            // The command may have made the thread a moment ago.
            self.skipped = 0;
            self.look_at_ledger(cx);
            if let Some(id) = thread.filter(|id| self.ledger.thread(id).is_ok_and(|t| t.is_some())) {
                self.settings_shown = false;
                self.show(&id, window, cx);
            }
            self.come_back(window, cx);
        }
        if let Some(clicked_thread) = crate::notice::take_clicked_thread() {
            self.drain_clicked_thread(clicked_thread, window, cx);
        }
        // Last: whoever has just come back does not see the app end.
        self.look_at_background(window, cx);
        self.sync_pill();
    }

    /// Opens the waiting chat attached to a clicked macOS notification (including cold-launch clicks)
    /// and brings the window to the front.
    pub(in crate::shell) fn drain_clicked_thread(
        &mut self,
        clicked_thread: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.skipped = 0;
        self.look_at_ledger(cx);
        if let Some(id) = clicked_thread
            .map(ThreadId)
            .filter(|id| self.ledger.thread(id).is_ok_and(|t| t.is_some()))
        {
            self.settings_shown = false;
            self.show(&id, window, cx);
        }
        self.come_back(window, cx);
    }

    /// Cheap when nothing happened.
    fn look_at_ledger(&mut self, cx: &mut Context<Self>) {
        let news = self.ledger.refresh();
        if self.ok(news) == Some(true) {
            self.read_along();
            cx.notify();
        }
        self.connected_look(cx);
        // Helpers come to an end without a word to the window.
        let running_threads: Vec<ThreadId> = self.running.keys().map(|id| ThreadId(id.clone())).collect();
        for thread in running_threads {
            let list = self.effective_fallback(&thread).to_vec();
            if list.is_empty() {
                continue;
            }
            let Some(running) = self.running.get_mut(thread.as_str()) else { continue };
            let turn_project = running.turn.project().clone();
            let turn_mode = running.turn.mode;
            let fb = self.fallback_states.entry(thread.0.clone()).or_default();
            let outcomes = running.turn.apply_helper_fallback(fb, &list, fallback::now_unix());
            for outcome in outcomes {
                match outcome.decision {
                    FallbackDecision::Switch { next, .. } if outcome.error.is_none() => {
                        self.fallback_notices.insert(thread.0.clone(), FallbackNotice::HelpersSwitched { to: next });
                        cx.notify();
                    }
                    FallbackDecision::Exhausted { .. } => {
                        self.fallback_notices.insert(thread.0.clone(), FallbackNotice::Exhausted);
                        cx.notify();
                    }
                    FallbackDecision::TokenLimitReached { next, used, limit } => {
                        self.fallback_notices.insert(thread.0.clone(), FallbackNotice::TokenLimitReached { model: next, used, limit });
                        cx.notify();
                    }
                    FallbackDecision::NeedsConsent { next, provider_name, provider_known_as, .. } => {
                        self.queue_fallback_consent(
                            thread.clone(),
                            turn_project.clone(),
                            (provider_known_as, provider_name),
                            next,
                            turn_mode,
                            HandOverTarget::AllWaiting,
                        );
                        cx.notify();
                    }
                    _ => {}
                }
            }
        }
        self.prune_finished_standalone_workers();
        if self.has_running_helpers() {
            cx.notify();
        }
        self.notify_attention_if_due();
    }

    /// True while the open thread has at least one helper still `Running`.
    fn has_running_helpers(&self) -> bool {
        self.open_turn().is_some_and(|t| t.helpers().iter().any(|h| h.state == HelperState::Running))
            || self.open.as_ref().is_some_and(|t| {
                self.standalone_workers
                    .get(t.id.as_str())
                    .is_some_and(|w| w.all().iter().any(|h| h.state == HelperState::Running))
            })
    }

    /// Removes finished `standalone_workers` entries once all their helpers have stopped running
    /// and persisted their final state so the periodic ledger tick stops redrawing forever.
    fn prune_finished_standalone_workers(&mut self) {
        let finished: Vec<String> = self
            .standalone_workers
            .iter()
            .filter(|(k, w)| {
                if self.active_chains.values().any(|r| r.thread_id.as_str() == k.as_str()) {
                    return false;
                }
                let all = w.all();
                let persisted = w.persisted();
                all.iter().all(|h| h.state != HelperState::Running)
                    && all.iter().all(|h| persisted.iter().any(|r| r.id == h.id && r.state != ks_code_core::helpers_store::HelperRecordState::Running))
            })
            .map(|(k, _)| k.clone())
            .collect();
        if !finished.is_empty() {
            for k in finished {
                self.standalone_workers.remove(&k);
            }
            if self.open.is_some() {
                self.reload_thread();
            }
        }
    }

    /// The person goes on here: the answer of the other app is cut off.
    fn continue_here(&mut self, cx: &mut Context<Self>) {
        let taken = self.ledger.take_over();
        self.ok(taken);
        self.read_along();
        cx.notify();
    }

    fn open_terminal(&mut self, cx: &mut Context<Self>) {
        let (Some(thread), Some(data)) = (&self.open, self.settings_path.as_deref().and_then(Path::parent)) else { return };
        let project = self.projects.iter().find(|(p, _)| p.id == thread.project).and_then(|(p, _)| p.folder.as_deref());
        // Spec 28 §7 + Spec 30 §6: uses Agni Forge only from 0.8.0+; pop-up only when missing, Unset, and newest >= 0.8.0.
        if let Err(e) = handoff::open_in_terminal(data, project, &thread.id, None) {
            self.error = Some(self.language().with("terminal.failed", "reason", &e.to_string()));
        }
        self.maybe_prompt_agni_forge(crate::agni_popup_view::AgniTrigger::OpenInTerminal, cx);
        cx.notify();
    }

    fn drain_door_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Ok(cmd) = self.door_rx.try_recv() {
            match cmd {
                DoorCmd::Send { thread_id, text, reply } => {
                    self.codesweep_sent_threads.remove(thread_id.as_str());
                    // Never switch `self.open` or touch the window's composer.
                    let status = if self.running.contains_key(thread_id.as_str()) {
                        self.deliver_or_queue_for_thread(&thread_id, text, crate::queue_view::QueueKind::NextStep, cx);
                        ks_code_core::door::CommandStatus::Ok
                    } else if let Some(model) = self
                        .ledger
                        .thread(&thread_id)
                        .ok()
                        .flatten()
                        .and_then(|t| t.model)
                        .or_else(|| self.default_model())
                    {
                        let mode = self.modes.get(thread_id.as_str()).copied().unwrap_or_default();
                        if self.begin_on(&thread_id, &text, &model, mode, cx) {
                            ks_code_core::door::CommandStatus::Ok
                        } else {
                            let reason = self
                                .error
                                .as_deref()
                                .unwrap_or("Could not start answer.")
                                .to_owned();
                            ks_code_core::door::CommandStatus::Refused { reason }
                        }
                    } else {
                        ks_code_core::door::CommandStatus::Refused { reason: "No model is available for this conversation.".into() }
                    };
                    let _ = reply.send(status);
                }
                DoorCmd::Answer { thread_id, ask_id, reply: ans, from, resp } => {
                    let target = self
                        .attention
                        .pending()
                        .into_iter()
                        .find(|r| r.thread == thread_id && (r.id == ask_id || r.ask_id.as_deref() == Some(ask_id.as_str())))
                        .map(|r| r.id);
                    let status = match target {
                        Some(wid) => match self.answer_attention_from_at(&wid, ans, from, ks_code_core::attention::now_ms(), cx) {
                            Some(AnswerOutcome::Accepted { .. }) => ks_code_core::door::CommandStatus::Ok,
                            Some(AnswerOutcome::AlreadyAnswered { by, message, .. }) => ks_code_core::door::CommandStatus::AlreadyAnswered { by, message },
                            Some(AnswerOutcome::NotFound) | None => ks_code_core::door::CommandStatus::NotFound,
                        },
                        None => ks_code_core::door::CommandStatus::NotFound,
                    };
                    let _ = resp.send(status);
                }
                DoorCmd::Stop { thread_id, reply } => {
                    self.stop_thread(&thread_id, cx);
                    let _ = reply.send(ks_code_core::door::CommandStatus::Ok);
                }
                DoorCmd::BypassOff { thread_id, reply } => {
                    self.turn_off_bypass(&thread_id, cx);
                    let _ = reply.send(ks_code_core::door::CommandStatus::Ok);
                }
                DoorCmd::Snapshot { thread_id, reply } => {
                    let recent: Vec<String> = self
                        .ledger
                        .entries_without_tool_texts(&thread_id)
                        .map(|entries| {
                            entries
                                .into_iter()
                                .filter_map(|e| match e.body {
                                    Body::Message { role, text, .. } => {
                                        let who = if role == Writer::User { "You" } else { "Assistant" };
                                        Some(format!("{who}: {text}"))
                                    }
                                    _ => None,
                                })
                                .rev()
                                .take(20)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect()
                        })
                        .unwrap_or_default();
                    let run_text = self.running.get(thread_id.as_str()).map(|r| r.turn.text.clone()).unwrap_or_default();
                    let is_run = self.running.contains_key(thread_id.as_str());
                    let _ = reply.send((recent, run_text, is_run));
                }
                DoorCmd::OpenFolder { path, reply } => {
                    self.add_folder(path, window, cx);
                    self.come_back(window, cx);
                    let _ = reply.send(ks_code_core::door::CommandStatus::Ok);
                }
            }
        }
    }

    /// Updates in-memory door metadata ONLY — never reads conversations from disk on a timer.
    /// The last 20 messages for a thread are loaded on demand via `DoorCmd::Snapshot` when a terminal joins.
    fn sync_door_snapshot(&self) {
        let active_thread = self.open.as_ref().map(|t| t.id.clone());
        let active_text = self.open_turn().map(|t| t.text.clone()).unwrap_or_default();
        let active_running = self.open_turn().is_some();
        let waiting = self.attention.pending();
        let waiting_ref = &waiting;
        let conversations = self
            .projects
            .iter()
            .flat_map(|(p, ts)| {
                ts.iter().map(move |t| ks_code_core::door::DoorConversationSummary {
                    thread_id: t.id.clone(),
                    project_id: p.id.clone(),
                    project_name: p.name.clone(),
                    project_folder: p.folder.clone(),
                    updated_ms: ks_code_core::attention::now_ms(),
                    title: self.title_of(&t.title).to_string(),
                    model: t.model.as_ref().map(|m| self.model_name(m).to_string()),
                    trust_label: self.trusts.get(t.id.as_str()).copied().unwrap_or_default().word().to_string(),
                    running: self.running.contains_key(t.id.as_str()),
                    waiting_count: waiting_ref.iter().filter(|w| w.thread == t.id).count(),
                })
            })
            .collect();
        let per_thread: HashMap<ThreadId, (Vec<String>, String, bool)> = self
            .running
            .iter()
            .map(|(tid, r)| (ThreadId(tid.clone()), (Vec::new(), r.turn.text.clone(), true)))
            .collect();
        let seq = self.door_server.as_ref().map_or(0, |s| s.current_seq());
        if let Ok(mut snap) = self.door_snapshot.lock() {
            snap.base = ks_code_core::door::DoorSnapshot {
                owner: ks_code_core::door::DoorOwnerKind::App,
                seq,
                conversations,
                waiting,
                active_thread,
                active_text,
                active_running,
                recent_lines: Vec::new(),
            };
            snap.per_thread = per_thread;
        }
    }

    fn door_broadcast(&self, kind: ks_code_core::door::DoorDeltaKind, thread_id: Option<ThreadId>) {
        if let Some(server) = &self.door_server {
            server.broadcast_delta(kind, thread_id);
        }
    }

    // ---- Projects and threads ----

    fn reload_sidebar(&mut self) {
        let read = self.ledger.projects().and_then(|projects| {
            let mut archived = Vec::new();
            let mut grouped = Vec::with_capacity(projects.len());
            for p in projects {
                let active = self.ledger.threads(&p.id, false)?;
                archived.extend(self.ledger.threads(&p.id, true)?);
                grouped.push((p, active));
            }
            Ok((grouped, archived))
        });
        if let Some((projects, archived)) = self.ok(read) {
            self.projects = projects;
            self.archived_threads = archived;
            if let Ok(times) = self.ledger.thread_last_times() {
                self.thread_times = times;
            }
            let listed = |tid: &str| self.projects.iter().any(|(_, threads)| threads.iter().any(|t| t.id.0 == tid));
            if self.telling.as_ref().is_some_and(|t| !listed(&t.thread.0)) {
                self.telling = None;
            }
            self.background_consents.retain(|tid, _| listed(tid));
            self.rules_pending.retain(|tid, _| listed(tid));
        }
        self.reload_group_files();
        self.read_elsewhere();
        self.door_broadcast(ks_code_core::door::DoorDeltaKind::ConversationsChanged, None);
    }

    pub(in crate::shell) fn open_report_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings_at(Section::Updates, None, window, cx);
        self.report_open = true;
        self.report_status = None;
        self.reload_journal_cache();
        let handle = self.journal_note.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Opens the in-app `"Report a problem"` form for a failed answer, pre-filled with only
    /// provider and model (ZERO chat text).
    pub(in crate::shell) fn open_report_problem_for(
        &mut self,
        ctx: &crate::failed_report::FailedReportContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (provider, model) = ctx.sanitized();
        let note = match (provider, model) {
            (Some(p), Some(m)) => format!("Failed answer ({p}/{m}): "),
            (Some(p), None) => format!("Failed answer ({p}): "),
            (None, Some(m)) => format!("Failed answer ({m}): "),
            (None, None) => String::new(),
        };
        if !note.is_empty() {
            self.journal_note.update(cx, |f, cx| f.set(&note, cx));
        }
        self.open_report_problem(window, cx);
    }

    /// Opens the read-only, multi-turn `/btw` right-hand side pane (works even while a main answer
    /// runs; uses the main chat's model and never touches `ledger` or `entries`).
    pub(in crate::shell) fn open_btw(&mut self, question: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        self.sync_btw_owner(cx);
        let q = question.trim();
        let l = self.language();
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        if self.btw_view.is_none() {
            self.btw_restore_agents = self.swarm_ui.open;
            self.swarm_ui.open = false;
            self.files.shown = false;
            self.invalidate_agents_pane();
            let model_ref = self.model();
            let model_label = model_ref
                .as_ref()
                .map(|m| self.model_name(m).to_string())
                .unwrap_or_default();
            let view = cx.new(|cx| crate::btw_view::BtwView::new_pane(model_label, dark, l, window, cx));
            let sub = cx.subscribe_in(&view, window, |this, _, event: &crate::btw_view::BtwEvent, window, cx| match event {
                crate::btw_view::BtwEvent::Ask(next_q) => this.ask_in_btw(next_q, cx),
                crate::btw_view::BtwEvent::Close | crate::btw_view::BtwEvent::Closed => {
                    this.close_btw(window, cx);
                }
            });
            self.btw_view = Some((owner, view, sub));
        } else if let Some((_, view, _)) = self.btw_view.as_ref().map(|(o, v, _)| (o.clone(), v.clone(), ())) {
            view.update(cx, |v, cx| v.focus_composer(window, cx));
        }
        if !q.is_empty() {
            self.ask_in_btw(q, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn open_agents_pane(&mut self, cx: &mut Context<Self>) {
        self.btw_restore_agents = false;
        self.files.shown = false;
        if let Some((_, view, _)) = self.btw_view.take() {
            view.update(cx, |v, cx| v.stop_stream(cx));
        }
        self.swarm_ui.open = true;
        self.invalidate_agents_pane();
    }

    pub(in crate::shell) fn sync_btw_owner(&mut self, cx: &mut Context<Self>) {
        let mismatch = self
            .btw_view
            .as_ref()
            .is_some_and(|(owner, _, _)| self.open.as_ref().map(|t| &t.id) != Some(owner));
        if mismatch && let Some((_, view, _)) = self.btw_view.take() {
            view.update(cx, |v, cx| v.stop_stream(cx));
            self.swarm_ui.open = self.btw_restore_agents;
            self.btw_restore_agents = false;
            self.invalidate_agents_pane();
        }
    }

    fn btw_entries_and_summary(&self) -> (Vec<Entry>, Option<&str>) {
        match self
            .compact_record
            .as_ref()
            .filter(|r| r.is_clear() || !r.summary.trim().is_empty())
        {
            Some(rec) => {
                let visible = ks_code_core::compact::entries_after_cutoff(&self.entries, rec)
                    .into_iter()
                    .cloned()
                    .collect();
                let summary = (!rec.is_clear() && !rec.summary.trim().is_empty())
                    .then_some(rec.summary.as_str());
                (visible, summary)
            }
            None => (self.entries.clone(), None),
        }
    }

    fn ask_in_btw(&mut self, question: &str, cx: &mut Context<Self>) {
        self.sync_btw_owner(cx);
        let q = question.trim();
        if q.is_empty() {
            return;
        }
        let Some(view) = self.btw_view.as_ref().map(|(_, v, _)| v.clone()) else { return };
        let l = self.language();
        let Some(model_ref) = self.model() else {
            view.update(cx, |v, cx| v.set_error_on_new(q, l.t("btw.error.no_model"), cx));
            return;
        };
        let Some((adapter, desc)) = self.providers.find(&model_ref).map(|(a, d)| (a.clone(), d.clone())) else {
            view.update(cx, |v, cx| v.set_error_on_new(q, l.t("btw.error.no_model"), cx));
            return;
        };
        let history = view.read(cx).completed_history();
        let (entries_for_btw, summary) = self.btw_entries_and_summary();
        match crate::btw_view::build_btw_request_with_history(
            &entries_for_btw,
            &history,
            &desc,
            &model_ref,
            q,
            &l.t("btw.system_note"),
            summary,
        ) {
            Ok(req) => view.update(cx, |v, cx| v.start_question(q, req, adapter, cx)),
            Err(e) => view.update(cx, |v, cx| v.set_error_on_new(q, e.to_string(), cx)),
        }
    }

    pub(in crate::shell) fn close_btw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, view, _)) = self.btw_view.take() {
            view.update(cx, |v, cx| v.stop_stream(cx));
            self.swarm_ui.open = self.btw_restore_agents;
            self.btw_restore_agents = false;
            self.invalidate_agents_pane();
            self.focus_main(window, cx);
            cx.notify();
        }
    }

    pub(in crate::shell) fn close_btw_for_other_pane(&mut self) {
        if let Some((_, _, _)) = self.btw_view.take() {
            self.btw_restore_agents = false;
        }
    }

    fn btw_side_pane(&self, viewport_w: f32, _window: &Window, _cx: &Context<Self>) -> Option<AnyElement> {
        let (owner, view, _) = self.btw_view.as_ref()?;
        if self.open.as_ref().map(|t| &t.id) != Some(owner) {
            return None;
        }
        let pane_w = self.agents_pane_width(viewport_w);
        if viewport_w < swarm_view::NARROW_VIEWPORT {
            Some(
                deferred(
                    div()
                        .absolute()
                        .top(px(44.))
                        .bottom_0()
                        .right_0()
                        .w(px(pane_w.min(viewport_w)))
                        .shadow_lg()
                        .occlude()
                        .child(view.clone()),
                )
                .with_priority(3)
                .into_any_element(),
            )
        } else {
            Some(
                div()
                    .flex_none()
                    .h_full()
                    .w(px(pane_w))
                    .child(view.clone())
                    .into_any_element(),
            )
        }
    }

    fn report_problem_action(&mut self, _: &ReportProblem, window: &mut Window, cx: &mut Context<Self>) {
        self.open_report_problem(window, cx);
    }

    /// Starts and opens a brand-new chat in the same project and with the same model as the open
    /// chat (no question, clears and focuses the composer). Used by `/new`.
    pub(in crate::shell) fn new_chat_same_project_and_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self
            .open
            .as_ref()
            .map(|t| t.project.clone())
            .or_else(|| self.projects.first().map(|(p, _)| p.id.clone()));
        let Some(project) = project else {
            self.open_folder(&OpenFolder, window, cx);
            return;
        };
        if !self.may_write() {
            return;
        }
        let model = self
            .open
            .as_ref()
            .and_then(|t| t.model.clone())
            .or_else(|| self.default_model());
        let started = self.ledger.start_thread(&project, model);
        let Some(id) = self.ok(started) else {
            cx.notify();
            return;
        };
        self.reload_sidebar();
        if self.open_thread(&id, cx) {
            self.composer.update(cx, |f, cx| f.set("", cx));
            self.set_title(window);
            let handle = self.composer.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn total_chat_count(&self) -> usize {
        self.projects.iter().map(|(_, ts)| ts.len()).sum::<usize>() + self.archived_threads.len()
    }

    fn all_threads_flat(&self) -> Vec<Thread> {
        let mut all: Vec<Thread> = self.projects.iter().flat_map(|(_, ts)| ts.iter().cloned()).collect();
        all.extend(self.archived_threads.iter().cloned());
        all
    }

    fn running_count_for_threads(&self, set: &HashSet<ThreadId>) -> usize {
        let mut count = 0usize;
        for tid in set {
            if self.running.contains_key(tid.as_str()) {
                count += 1;
            }
            if let Some(sw) = self.standalone_workers.get(tid.as_str()) {
                count += sw.all().iter().filter(|h| h.state == HelperState::Running).count();
            }
        }
        count
    }

    fn pinned_notes_count_for_threads(&self, set: &HashSet<ThreadId>) -> usize {
        if self.settings.pinned.is_empty() || set.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for (project, _) in &self.projects {
            if let Ok(notes) = self.ledger.notes(&project.id) {
                for note in notes {
                    if set.contains(&note.thread) && self.settings.pinned.iter().any(|p| p == &note.id.0) {
                        count += 1;
                    }
                }
            }
        }
        count
    }

    fn any_thread_lent(&self) -> bool {
        self.ledger.written_elsewhere().is_ok_and(|v| !v.is_empty())
    }

    pub(in crate::shell) fn prompt_clear_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_count: usize = self.projects.iter().map(|(_, ts)| ts.len()).sum();
        let archived_count = self.archived_threads.len();
        if active_count + archived_count == 0 {
            return;
        }
        let all_set: HashSet<ThreadId> = self.all_threads_flat().into_iter().map(|t| t.id).collect();
        let pinned_count = self.pinned_notes_count_for_threads(&all_set);
        let running_count = self.running_count_for_threads(&all_set);
        let lent = self.any_thread_lent();
        self.popup = None;
        self.delete_confirm = Some(DeleteConfirm::All {
            active_count,
            archived_count,
            pinned_count,
            remove_projects: false,
            running_count,
            lent,
        });
        window.focus(&self.delete_cancel_focus, cx);
        cx.notify();
    }

    pub(in crate::shell) fn prompt_delete_thread(&mut self, tid: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.all_threads_flat();
        let Some(target) = all.iter().find(|t| t.id == *tid) else {
            return;
        };
        let title = self.title_of(&target.title).to_string();
        let warnings = ks_code_core::deleted_store::child_branches(&all, tid, &[]);
        let child_titles: Vec<String> = warnings
            .child_threads
            .iter()
            .filter_map(|cid| all.iter().find(|t| t.id == *cid).map(|t| self.title_of(&t.title).to_string()))
            .collect();
        let mut drop_set = HashSet::new();
        drop_set.insert(tid.clone());
        for cid in warnings.child_threads {
            drop_set.insert(cid);
        }
        let pinned_count = self.pinned_notes_count_for_threads(&drop_set);
        let running_count = self.running_count_for_threads(&drop_set);
        let lent = self.any_thread_lent();
        self.popup = None;
        self.delete_confirm = Some(DeleteConfirm::One {
            thread_id: tid.clone(),
            title,
            child_titles,
            pinned_count,
            running_count,
            lent,
        });
        window.focus(&self.delete_cancel_focus, cx);
        cx.notify();
    }

    fn execute_delete_confirm(&mut self, stop_first: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.delete_confirm.take() else { return };
        if !self.may_write() {
            cx.notify();
            return;
        }
        let is_clear_all = matches!(confirm, DeleteConfirm::All { .. });
        let (seed, remove_projects) = match confirm {
            DeleteConfirm::All { remove_projects, lent, .. } => {
                if lent {
                    self.error = Some(self.language().t("chats.delete.lent"));
                    cx.notify();
                    return;
                }
                let all: HashSet<ThreadId> = self.all_threads_flat().into_iter().map(|t| t.id).collect();
                (all, remove_projects)
            }
            DeleteConfirm::One { thread_id, lent, .. } => {
                if lent {
                    self.error = Some(self.language().t("chats.delete.lent"));
                    cx.notify();
                    return;
                }
                let all = self.all_threads_flat();
                let mut set = HashSet::new();
                set.insert(thread_id.clone());
                for cid in ks_code_core::deleted_store::child_branches(&all, &thread_id, &[]).child_threads {
                    set.insert(cid);
                }
                (set, false)
            }
        };

        if stop_first {
            let tids: Vec<ThreadId> = seed.iter().cloned().collect();
            for tid in &tids {
                self.stop_thread(tid, cx);
                if let Some(sw) = self.standalone_workers.remove(tid.as_str()) {
                    let _ = sw;
                }
            }
        }

        let report = match self.ledger.rewrite_deleting(&seed, remove_projects) {
            Ok(report) => report,
            Err(ks_code_core::ledger::LedgerError::HeldElsewhere) => {
                self.error = Some(self.language().t("chats.delete.lent"));
                cx.notify();
                return;
            }
            Err(e) => {
                self.error = Some(self.language().with("chats.delete.error", "reason", &e.to_string()));
                cx.notify();
                return;
            }
        };

        if let Some(data) = self.data_folder() {
            let protected_pics: HashSet<String> = self
                .pending_pictures
                .items()
                .iter()
                .map(|p| p.name.clone())
                .collect();
            let _ = ks_code_core::ledger::cleanup_deleted_thread_files(
                &self.ledger,
                &data,
                &report.dropped_threads,
                remove_projects,
                &protected_pics,
            );
        }

        let dropped_set: HashSet<String> = report.dropped_threads.iter().map(|t| t.0.clone()).collect();
        if remove_projects {
            let _ = self.message_queue.drain_all();
        } else {
            for tid in &report.dropped_threads {
                let _ = self.message_queue.drain_thread(tid.as_str());
            }
        }
        for tid in &report.dropped_threads {
            let _ = self.attention.remove_all_for_thread(tid);
        }
        if is_clear_all {
            self.unread_done = 0;
        }
        self.helper_stores.retain(|k, _| !dropped_set.contains(k));
        self.standalone_workers.retain(|k, _| !dropped_set.contains(k));
        self.drafts.retain(|k, _| !dropped_set.contains(k));
        self.modes.retain(|k, _| !dropped_set.contains(k));
        self.trusts.retain(|k, _| !dropped_set.contains(k));
        self.late_permits.retain(|k, _| !dropped_set.contains(k));
        self.queued_late_answers.retain(|(id, _, _)| self.attention.peek_pending(id).is_some());
        self.fallback_states.retain(|k, _| !dropped_set.contains(k));
        self.fallback_overrides.retain(|k, _| !dropped_set.contains(k));
        self.fallback_notices.retain(|k, _| !dropped_set.contains(k));
        self.pending_fallback_usage.retain(|k, _| !dropped_set.contains(k));
        self.compact_override.retain(|k, _| !dropped_set.contains(k));
        self.compact_running.retain(|k, _| !dropped_set.contains(k));
        self.compact_gen.retain(|k, _| !dropped_set.contains(k));
        self.local_command_output.retain(|k, _| !dropped_set.contains(k));
        self.pending_own_command.retain(|k, _| !dropped_set.contains(k));
        self.running_own_command.retain(|k, _| !dropped_set.contains(k));
        if self.archive_undo.as_ref().is_some_and(|(tid, _, _)| dropped_set.contains(tid.as_str())) {
            self.archive_undo = None;
        }
        if self.hovered_thread.as_ref().is_some_and(|tid| dropped_set.contains(tid.as_str())) {
            self.hovered_thread = None;
        }

        // Prune pinned notes belonging to deleted chats.
        if remove_projects {
            self.settings.pinned.clear();
        } else if !report.dropped_notes.is_empty() {
            let dropped_notes: HashSet<&str> = report.dropped_notes.iter().map(|n| n.as_str()).collect();
            self.settings.pinned.retain(|p| !dropped_notes.contains(p.as_str()));
        }

        // Clear open/beside state when deleted (Clear all opens NO new chat).
        if remove_projects || self.open.as_ref().is_some_and(|t| dropped_set.contains(t.id.as_str())) {
            self.open = None;
            self.sync_btw_owner(cx);
            self.parent = None;
            self.entries.clear();
            self.standing = Standing::default();
            self.compact_record = None;
            self.list.reset(0);
            self.settings.thread = None;
        }
        if remove_projects || self.beside_thread_id.as_ref().is_some_and(|t| dropped_set.contains(t.as_str())) {
            self.beside_view = None;
            self.beside_thread_id = None;
        }
        if remove_projects {
            self.group_files.clear();
            self.chain_stores.clear();
            self.chain_view = None;
            self.changes_view = None;
        }

        self.save_settings();
        self.reload_sidebar();
        self.refresh_needs_you_badge();
        self.set_title(window);
        self.focus_main(window, cx);
        cx.notify();
    }

    pub(in crate::shell) fn archive_thread_with_undo(&mut self, tid: &ThreadId, cx: &mut Context<Self>) {
        if !self.may_write() {
            return;
        }
        let title = self
            .ledger
            .thread(tid)
            .ok()
            .flatten()
            .map(|t| self.title_of(&t.title))
            .unwrap_or_else(|| self.language().t("thread.untitled"));
        let ev = ks_code_core::deleted_store::archive_event(tid);
        let res = self.ledger.append(&[ev]);
        if self.ok(res).is_none() {
            cx.notify();
            return;
        }
        if self.open.as_ref().is_some_and(|t| t.id == *tid) {
            self.open = None;
            self.sync_btw_owner(cx);
            self.parent = None;
            self.entries.clear();
            self.standing = Standing::default();
            self.compact_record = None;
            self.list.reset(0);
            self.settings.thread = None;
            self.save_settings();
        }
        if self.beside_thread_id.as_ref() == Some(tid) {
            self.beside_view = None;
            self.beside_thread_id = None;
        }
        let started = Instant::now();
        self.archive_undo = Some((tid.clone(), title, started));
        let undo_tid = tid.clone();
        let secs = ks_code_core::deleted_store::ARCHIVE_UNDO_SECS as u64;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(secs)).await;
            let _ = this.update(cx, |this, cx| {
                if this.archive_undo.as_ref().is_some_and(|(id, _, at)| *id == undo_tid && *at == started) {
                    this.archive_undo = None;
                    cx.notify();
                }
            });
        })
        .detach();
        self.reload_sidebar();
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        cx.notify();
    }

    pub(in crate::shell) fn undo_archive(&mut self, cx: &mut Context<Self>) {
        let Some((tid, _, started)) = self.archive_undo.take() else { return };
        let secs = ks_code_core::deleted_store::ARCHIVE_UNDO_SECS as u64;
        if started.elapsed() > Duration::from_secs(secs) || !self.may_write() {
            cx.notify();
            return;
        }
        let ev = ks_code_core::deleted_store::unarchive_event(&tid);
        let res = self.ledger.append(&[ev]);
        if self.ok(res).is_some() {
            self.reload_sidebar();
        }
        cx.notify();
    }

    pub(in crate::shell) fn unarchive_thread(&mut self, tid: &ThreadId, cx: &mut Context<Self>) {
        if !self.may_write() {
            return;
        }
        let ev = ks_code_core::deleted_store::unarchive_event(tid);
        let res = self.ledger.append(&[ev]);
        if self.ok(res).is_some() {
            self.reload_sidebar();
            if self.is_open(tid) {
                self.reload_thread();
            }
            cx.notify();
        }
    }

    /// Returns the single shared `HelperStore` for `thread`, opening it once from disk if needed.
    fn helper_store(&mut self, thread: &ThreadId) -> Option<Arc<Mutex<HelperStore>>> {
        if let Some(existing) = self.helper_stores.get(thread.as_str()) {
            return Some(Arc::clone(existing));
        }
        let data = self.data_folder()?;
        let mut store = HelperStore::open(data, thread.as_str().into(), self.ledger.helpers_seal(thread.as_str()));
        let live = self.live_helper_ids(thread.as_str());
        let _ = store.stop_orphaned_except(&live);
        let shared = Arc::new(Mutex::new(store));
        self.helper_stores.insert(thread.0.clone(), Arc::clone(&shared));
        Some(shared)
    }

    fn live_helper_ids(&self, thread: &str) -> std::collections::HashSet<String> {
        let mut ids = std::collections::HashSet::new();
        if let Some(running) = self.running.get(thread) {
            for h in running.turn.helpers() {
                if h.state == HelperState::Running {
                    ids.insert(h.id);
                }
            }
        }
        if let Some(sw) = self.standalone_workers.get(thread) {
            for h in sw.all() {
                if h.state == HelperState::Running {
                    ids.insert(h.id);
                }
            }
        }
        ids
    }

    fn refresh_agreed_for(&mut self, thread: &ThreadId, project: &ProjectId) {
        let Ok(agreed) = self.ledger.agreed(project) else { return };
        if let Some(running) = self.running.get_mut(thread.as_str()) {
            running.turn.set_agreed(agreed.clone());
        }
        if let Some(sw) = self.standalone_workers.get_mut(thread.as_str()) {
            sw.set_agreed(agreed);
        }
    }

    /// Reads the open thread again after something was written to it.
    fn reload_thread(&mut self) {
        if self.connected.viewing.is_some() {
            return self.reload_there();
        }
        let Some(id) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let read = self.ledger.thread(&id).and_then(|t| Ok((t, self.ledger.entries(&id)?, self.ledger.standing(&id)?)));
        let Some((Some(thread), entries, standing)) = self.ok(read) else { return };
        // Only what is new or different is measured again, so the list does not jump.
        let same = self.entries.iter().zip(&entries).take_while(|(a, b)| a == b).count();
        self.entries = entries;
        self.open = Some(thread);
        // Where the file cannot be written, locking says why.
        self.spec_place = standing.draft.is_some().then(|| self.ledger.spec_place(&id).ok().flatten()).flatten().map(Into::into);
        let change = self.ledger.spec_change(&id).ok().flatten();
        self.spec_there = change.is_some();
        // What is shown stays true, or it is not shown.
        if self.spec_change != change {
            self.spec_change = None;
        }
        self.standing = standing;
        let project_folder = self
            .projects
            .iter()
            .find(|(p, _)| self.open.as_ref().is_some_and(|t| p.id == t.project))
            .and_then(|(p, _)| p.folder.as_deref())
            .map(PathBuf::from);
        let helpers_folder = self.data_folder().and_then(|d| self.settings.helpers(&d)).map(|h| h.folder);
        let (helpers, records) = match self.helper_store(&id) {
            Some(store) => {
                if let (Some(hf), Some(pf)) = (helpers_folder.as_deref(), project_folder.as_deref())
                    && !self.running.contains_key(id.as_str())
                    && !self.standalone_workers.contains_key(id.as_str())
                {
                    let _ = ks_code_core::workers::recover_leftovers_in(hf, pf, &store);
                }
                let live = self.live_helper_ids(id.as_str());
                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = guard.stop_orphaned_except(&live);
                if let Some(ov) = guard.fallback_override() {
                    self.fallback_overrides.insert(id.0.clone(), ov.to_vec());
                } else {
                    self.fallback_overrides.remove(id.as_str());
                }
                self.fallback_states.entry(id.0.clone()).or_default().load_usage(guard.fallback_usage());
                let recs = guard.file.records.clone();
                let hs = recs.iter().map(Helper::from_record).collect();
                (hs, recs)
            }
            None => (Vec::new(), Vec::new()),
        };
        self.thread_helpers = helpers;
        self.thread_helper_records = records;
        self.sync_open_thread_helpers_to_attention();
        self.refresh_needs_you_badge();
        let start = self.visible_entry_start();
        let visible_same = same.saturating_sub(start).min(self.list.item_count());
        let rows = self.rows();
        self.list.splice(visible_same..self.list.item_count(), rows.saturating_sub(visible_same));
    }

    fn visible_entry_start(&self) -> usize {
        if self.show_earlier_cleared {
            return 0;
        }
        let Some(rec) = self.compact_record.as_ref().filter(|r| r.is_clear()) else {
            return 0;
        };
        self.entries
            .iter()
            .position(|e| e.seq > rec.up_to_seq)
            .unwrap_or(self.entries.len())
    }

    fn has_hidden_clear_header(&self) -> bool {
        !self.show_earlier_cleared && self.compact_record.as_ref().is_some_and(|r| r.is_clear())
    }

    fn sync_visible_list(&mut self) {
        self.list.reset(self.rows());
    }

    /// Entries, and one more while an answer is arriving.
    fn rows(&self) -> usize {
        let start = self.visible_entry_start();
        self.entries.len().saturating_sub(start)
            + usize::from(self.open_turn().is_some() || self.live_there().is_some())
    }

    fn open_turn(&self) -> Option<&Turn> {
        self.running.get(self.open.as_ref()?.id.as_str()).map(|r| &r.turn)
    }

    fn show(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.btw_view.is_some() {
            self.close_btw(window, cx);
        }
        if self.open_thread(id, cx) {
            self.set_title(window);
            self.focus_main(window, cx);
        }
        cx.notify();
    }

    /// Opens a thread without a window. One that another computer writes in now opens for reading only, from
    /// that computer's copy when there is one (`connected_threads.rs`). False when there is nothing to open.
    fn open_thread(&mut self, id: &ThreadId, cx: &mut Context<Self>) -> bool {
        if let Some(holder) = self.connected.elsewhere.get(id).copied() {
            let copy = self.has_copy(holder, id).then_some(holder);
            return self.open_there(copy, id, cx);
        }
        let read = self.ledger.thread(id);
        let Some(Some(thread)) = self.ok(read) else { return false };
        self.close_there();
        if let Some(before) = &self.open {
            let draft = self.composer.read(cx).text().to_owned();
            self.drafts.insert(before.id.0.clone(), draft);
            let old_id = before.id.0.clone();
            self.cancel_suggestion_for(&old_id, cx);
        }
        let parent = thread.branch.as_ref().and_then(|(from, _)| self.ledger.thread(from).ok().flatten());
        self.parent = parent.map(|p| self.title_of(&p.title));
        self.settings.thread = Some(id.0.clone());
        self.open = Some(thread);
        self.sync_files_pane_pref(cx);
        self.sync_btw_owner(cx);
        self.entries.clear();
        self.list.reset(0);
        self.reload_thread();
        let rows = self.rows();
        if self.list.item_count() != rows {
            self.list.reset(rows);
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        let mut draft = self.drafts.remove(id.as_str()).unwrap_or_default();
        if self.unrestored_queue_threads.remove(id.as_str()) {
            let items = self.message_queue.drain_thread(id.as_str()).unwrap_or_default();
            if !items.is_empty() {
                draft = crate::queue_view::restore_to_composer(&items, &draft);
            }
        }
        self.composer.update(cx, |f, cx| f.set(&draft, cx));
        self.settings_shown = false;
        self.logs_page.shown = false;
        self.files.preview = None;
        // Of another project, if it is one.
        self.refresh_files(cx);
        self.load_compact_for(id);
        self.chat_selection.borrow_mut().clear();
        self.sync_visible_list();
        self.popup = None;
        true
    }

    fn new_thread_in(&mut self, project: &ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        // A thread nobody wrote in yet is used again instead of a second empty one.
        let empty = self.projects.iter().find(|(p, _)| p.id == *project).and_then(|(_, threads)| {
            threads.iter().find(|t| t.title.is_empty() && t.branch.is_none() && self.ledger.entries_without_tool_texts(&t.id).is_ok_and(|e| !e.iter().any(|e| matches!(e.body, Body::Message { .. }))))
        });
        let id = match empty.map(|thread| thread.id.clone()) {
            Some(id) => Some(id),
            None if !self.may_write() => None,
            None => {
                let started = self.ledger.start_thread(project, self.default_model());
                self.ok(started)
            }
        };
        self.reload_sidebar();
        match id {
            Some(id) => self.show(&id, window, cx),
            None => cx.notify(),
        }
    }

    fn new_thread(&mut self, _: &NewThread, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.open.as_ref().map(|t| t.project.clone()).or_else(|| self.projects.first().map(|(p, _)| p.id.clone()));
        match project {
            Some(project) => self.new_thread_in(&project, window, cx),
            None => self.open_folder(&OpenFolder, window, cx),
        }
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(self.language().t("sidebar.open_folder")) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            // The window may be gone by now; then there is nothing left to do.
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.add_folder(path, window, cx);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    this.ok::<(), _>(Err(e));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw_folder) = path.to_str() else {
            self.ok::<(), _>(Err(path.display()));
            return cx.notify();
        };
        let folder = ks_code_core::files::strip_verbatim_prefix(raw_folder);
        let known = self
            .projects
            .iter()
            .find(|(p, _)| p.folder.as_deref().is_some_and(|f| ks_code_core::files::same_folder(f, &folder)))
            .map(|(p, _)| p.id.clone());
        let project = known.or_else(|| {
            if !self.may_write() {
                return None;
            }
            let name = path.file_name().map_or_else(|| folder.clone(), |n| n.to_string_lossy().into_owned());
            let added = self.ledger.add_project(&name, Some(&folder));
            self.ok(added)
        });
        self.reload_sidebar();
        match project {
            Some(project) => self.new_thread_in(&project, window, cx),
            None => cx.notify(),
        }
    }

    fn step_thread(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let all: Vec<&ThreadId> = self.projects.iter().flat_map(|(_, t)| t.iter().map(|t| &t.id)).collect();
        if all.is_empty() {
            return;
        }
        let now = self.open.as_ref().and_then(|o| all.iter().position(|id| **id == o.id));
        let next = match now {
            Some(n) => (n as isize + by).rem_euclid(all.len() as isize) as usize,
            None => 0,
        };
        let id = all[next].clone();
        self.show(&id, window, cx);
    }

    fn branch(&mut self, at: Seq, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let made = self.ledger.branch(&from, at);
        if let Some(id) = self.ok(made) {
            if let Some(data) = self.ledger.data_folder() {
                let _ = ks_code_core::pictures::copy_thread_picture_index_for_branch(
                    &self.ledger,
                    data,
                    &from,
                    &id,
                    Some(at),
                );
            }
            self.reload_sidebar();
            self.show(&id, window, cx);
        }
        cx.notify();
    }

    fn take_undo_snapshot_after(&self, thread: &ThreadId, undo_ctx: Option<(Seq, PathBuf)>, cx: &Context<Self>) {
        let (Some((turn_seq, folder)), Some(data)) = (undo_ctx, self.data_folder()) else { return };
        let tid = thread.0.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = ks_code_core::undo_store::snapshot_after_turn(&data, &tid, turn_seq, &folder);
            })
            .detach();
    }

    fn open_undo_modal(&mut self, at: Seq, question_text: String, cx: &mut Context<Self>) {
        if !self.may_write() || self.connected.viewing.is_some() || self.open_turn().is_some() {
            return;
        }
        let Some(open) = self.open.as_ref() else { return };
        let thread_id = open.id.clone();
        let project_id = open.project.clone();
        let folder = self.project_folder_of(&project_id);
        let data = self.data_folder();

        let (Some(data), Some(folder)) = (data, folder) else {
            self.undo_question = Some((thread_id.clone(), question_text));
            self.undo_modal.open_with(ks_code_core::undo_store::no_git_plan(thread_id.as_str(), at, Path::new("")));
            cx.notify();
            return;
        };

        let tid_bg = thread_id.0.clone();
        let folder_bg = folder.clone();
        let plan_task = cx.background_executor().spawn(async move {
            match ks_code_core::undo_store::plan_undo(&data, &tid_bg, at, &folder_bg) {
                Ok(plan) => Ok(plan),
                Err(ks_code_core::undo_store::UndoError::MissingSnapshot { .. }) => {
                    Ok(ks_code_core::undo_store::no_git_plan(&tid_bg, at, &folder_bg))
                }
                Err(err) => Err(err.to_string()),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = plan_task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.is_open(&thread_id) || this.open_turn().is_some() {
                    return;
                }
                match result {
                    Ok(plan) => {
                        this.undo_question = Some((thread_id, question_text));
                        this.undo_modal.open_with(plan);
                    }
                    Err(msg) => {
                        this.error = Some(SharedString::from(msg));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_undo_action(&mut self, action: crate::undo_view::UndoViewAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            crate::undo_view::UndoViewAction::SetConflictChoice { path, choice } => {
                self.undo_modal.set_choice(path, choice);
                cx.notify();
            }
            crate::undo_view::UndoViewAction::Cancel => {
                self.undo_modal.close();
                self.undo_question = None;
                self.focus_main(window, cx);
                cx.notify();
            }
            crate::undo_view::UndoViewAction::Confirm { turn_seq, resolutions } => {
                let plan = self.undo_modal.plan.clone();
                self.undo_modal.close();
                let saved_question = self.undo_question.take();
                if !self.may_write() || self.open_turn().is_some() {
                    self.focus_main(window, cx);
                    return cx.notify();
                }
                let Some(open) = self.open.clone() else {
                    self.focus_main(window, cx);
                    return cx.notify();
                };
                let finish_undo = |this: &mut Self,
                                   open: ks_code_core::ledger::Thread,
                                   turn_seq: Seq,
                                   saved_question: Option<(ThreadId, String)>,
                                   window: &mut Window,
                                   cx: &mut Context<Self>| {
                    let prev_seq = this.entries.iter().rev().find(|e| e.seq < turn_seq).map(|e| e.seq);
                    let new_id = match prev_seq {
                        Some(seq) => {
                            let made = this.ledger.branch(&open.id, seq);
                            let id = this.ok(made);
                            if let (Some(new_tid), Some(data)) = (&id, this.ledger.data_folder()) {
                                let _ = ks_code_core::pictures::copy_thread_picture_index_for_branch(
                                    &this.ledger,
                                    data,
                                    &open.id,
                                    new_tid,
                                    Some(seq),
                                );
                            }
                            id
                        }
                        None => {
                            let model = open.model.clone().or_else(|| this.default_model());
                            let started = this.ledger.start_thread(&open.project, model);
                            this.ok(started)
                        }
                    };
                    if let Some(id) = new_id {
                        this.reload_sidebar();
                        this.show(&id, window, cx);
                        if let Some((orig_tid, question)) = saved_question
                            && orig_tid == open.id
                        {
                            let (clean_text, pics) = if let Some(data) = this.ledger.data_folder() {
                                ks_code_core::pictures::load_pictures_for_message_edit(
                                    &this.ledger,
                                    data,
                                    &orig_tid,
                                    &question,
                                )
                            } else {
                                (question, Vec::new())
                            };
                            this.composer.update(cx, |f, cx| f.set(&clean_text, cx));
                            this.pending_pictures.clear();
                            for (name, bytes) in pics {
                                let _ = this.pending_pictures.add(Some(&name), bytes);
                            }
                        }
                    }
                    this.focus_main(window, cx);
                    cx.notify();
                };
                if let Some(plan) = plan
                    && !plan.no_git
                {
                    let bg = cx.background_executor().spawn(async move {
                        ks_code_core::undo_store::apply_undo(&plan, &resolutions)
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        let outcome = bg.await;
                        let _ = this.update_in(cx, |this, window, cx| match outcome {
                            Ok(out) => {
                                finish_undo(this, open, turn_seq, saved_question, window, cx);
                                if let Some(msg) = crate::undo_view::format_skipped_changed_since(
                                    &out.skipped_changed_since,
                                    this.language(),
                                ) {
                                    this.error = Some(msg);
                                    cx.notify();
                                }
                            }
                            Err(err) => {
                                this.error = Some(SharedString::from(err.to_string()));
                                this.focus_main(window, cx);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                } else {
                    finish_undo(self, open, turn_seq, saved_question, window, cx);
                }
            }
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let typed = self.search.read(cx).text().trim().to_owned();
        if typed.is_empty() {
            self.hits = None;
            self.session_hits = None;
        } else {
            let found = self.ledger.search(&typed, 50);
            self.hits = Some(self.ok(found).unwrap_or_default());
            let session_found = self.ledger.search_sessions(&typed, 50);
            self.session_hits = Some(self.ok(session_found).unwrap_or_default());
        }
        cx.notify();
    }

    fn open_session_search(&mut self, _: &FindSessions, window: &mut Window, cx: &mut Context<Self>) {
        self.fts_session_mode = true;
        let l = self.language();
        self.search.update(cx, |f, cx| f.set_words(l.t("sidebar.search_sessions"), l.t("sidebar.search_sessions"), cx));
        window.focus(&self.search.focus_handle(cx), cx);
        self.find(cx);
        cx.notify();
    }

    fn toggle_palette(&mut self, _: &TogglePalette, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open {
            self.close_palette(window, cx);
        } else {
            self.palette.open = true;
            window.focus(&self.palette_input.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.open = false;
        self.focus_main(window, cx);
        cx.notify();
    }

    fn probe_palette_port(&mut self, port: u16, cx: &mut Context<Self>) {
        self.palette.port_query = Some(port);
        self.palette.reset_port_results();
        self.palette.probing = true;
        let work = cx.background_executor().spawn(async move {
            ks_code_core::utilities::probe_listening_port(port)
        });
        cx.spawn(async move |this, cx| {
            let res = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.palette.port_query != Some(port) {
                    return;
                }
                this.palette.probing = false;
                match res {
                    Ok(procs) => this.palette.port_processes = procs,
                    Err(e) => this.palette.port_error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn handle_palette_action(
        &mut self,
        action: crate::utilities_palette::PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::utilities_palette::PaletteAction;
        match action {
            PaletteAction::Close => self.close_palette(window, cx),
            PaletteAction::RefreshPort(port) => self.probe_palette_port(port, cx),
            PaletteAction::StopProcess(proc) => {
                let port = proc.port;
                let pid = proc.pid;
                let cmd = proc.command.clone();
                let res = crate::utilities_palette::safe_stop_port_process(&proc, std::process::id());
                match res {
                    Ok(()) => {
                        self.palette.port_status = Some(
                            self.language()
                                .t("palette.port.stopped")
                                .replace("{command}", if cmd.is_empty() { "process" } else { &cmd })
                                .replace("{pid}", &pid.to_string())
                                .to_string(),
                        );
                        self.probe_palette_port(port, cx);
                    }
                    Err(err) => {
                        self.palette.port_error = Some(err.to_string());
                    }
                }
                cx.notify();
            }
            PaletteAction::AddClipboardClip => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let (format_tags, is_concealed_flag) = self.read_clipboard_concealed_tags();
                    let clip = ks_code_core::utilities::ClipboardClip {
                        text,
                        label: None,
                        source_app: None,
                        format_tags,
                        is_concealed_flag,
                    };
                    self.palette.add_clip(clip);
                }
                cx.notify();
            }
            PaletteAction::ClearClips => {
                self.palette.clear_clips();
                cx.notify();
            }
            PaletteAction::BundlePasteDeck => {
                self.palette.build_bundle();
                cx.notify();
            }
            PaletteAction::InsertPasteDeck => {
                if let Some(bundle) = self.palette.bundle.clone()
                    && !bundle.markdown.is_empty()
                {
                    let existing = self.composer.read(cx).text().to_owned();
                    let next = if existing.trim().is_empty() {
                        bundle.markdown
                    } else {
                        format!("{}\n\n{}", existing.trim_end(), bundle.markdown)
                    };
                    self.composer.update(cx, |f, cx| f.set(&next, cx));
                    self.close_palette(window, cx);
                }
            }
        }
    }

    fn aux_status_pills(&self, l: Language, c: Colors, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut pills: Vec<AnyElement> = Vec::new();
        if let Some(aux) = &self.settings.aux_fast_model {
            let label: SharedString = self.model_name(aux);
            let aria = l.with("aux.model.pill_aria", "model", &label);
            pills.push(
                div()
                    .id("aux-model-pill")
                    .role(Role::Button)
                    .aria_label(aria.clone())
                    .tooltip(crate::icons::tooltip(aria, c))
                    .focusable()
                    .tab_stop(true)
                    .flex_none()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_size(px(11.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .hover(|s| s.bg(c.raised).text_color(c.text))
                    .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings_at = Section::Models;
                        this.show_settings(&ShowSettings, window, cx);
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        if let Some(cents) = self.settings.session_spend_cap_cents {
            let usd = crate::settings::format_spend_cap_usd(cents);
            let text = l.with("aux.cap.pill", "amount", &usd);
            pills.push(
                div()
                    .id("spend-cap-pill")
                    .role(Role::Button)
                    .aria_label(text.clone())
                    .tooltip(crate::icons::tooltip(text.clone(), c))
                    .focusable()
                    .tab_stop(true)
                    .flex_none()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_size(px(11.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .hover(|s| s.bg(c.raised).text_color(c.text))
                    .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings_at = Section::Models;
                        this.show_settings(&ShowSettings, window, cx);
                    }))
                    .child(text)
                    .into_any_element(),
            );
        }
        pills
    }

    // ---- Asking ----

    /// The model of a new thread: the last one chosen, or the first one there is.
    fn default_model(&self) -> Option<ModelRef> {
        self.settings.model.clone().filter(|m| self.providers.find(m).is_some()).or_else(|| self.providers.models().next().map(|(m, _)| m))
    }

    /// The model the next question goes to. None when this build does not have the thread's model:
    /// the person chooses then.
    fn model(&self) -> Option<ModelRef> {
        match self.open.as_ref().and_then(|t| t.model.clone()) {
            Some(model) => Some(model).filter(|m| self.providers.find(m).is_some()),
            None => self.default_model(),
        }
    }

    fn can_send(&self, cx: &App) -> bool {
        self.open.as_ref().is_some_and(ks_code_core::deleted_store::allow_new_question)
            && self.model().is_some()
            && !self.composer.read(cx).text().trim().is_empty()
    }

    /// Queues or immediately delivers a message written while an answer runs (`Feature A`, `08:27`).
    /// Never approves any waiting permission and never stops/restarts the running answer.
    fn send_queued(&mut self, kind: crate::queue_view::QueueKind, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        if !self.pending_pictures.is_empty() {
            // Point 6(a): never drop or silently queue pictures without their attachment.
            self.error = Some(self.language().t("pictures.error.wait_for_answer"));
            cx.notify();
            return;
        }
        let text = self.composer.read(cx).text().to_owned();
        if text.trim().is_empty() {
            return;
        }
        self.composer.update(cx, |f, cx| f.set("", cx));
        self.deliver_or_queue_for_thread(&thread, text, kind, cx);
    }

    /// Delivers a mid-turn message via `Turn::tell` (recording it once in the ledger) or queues it.
    /// Returns `true` if delivered immediately via `tell`, `false` if queued for end-of-turn.
    fn deliver_or_queue_for_thread(&mut self, thread: &ThreadId, text: String, kind: crate::queue_view::QueueKind, cx: &mut Context<Self>) -> bool {
        if kind == crate::queue_view::QueueKind::NextStep
            && let Some(running) = self.running.get_mut(thread.as_str())
            && running.turn.supports_tell()
            && running.turn.tell(&text)
        {
            self.record_mid_turn_tell(thread, &text, cx);
            cx.notify();
            return true;
        }
        let waits_for_end = kind == crate::queue_view::QueueKind::NextStep
            && self.running.get(thread.as_str()).is_some_and(|r| !r.turn.supports_tell());
        let stored_kind = if waits_for_end {
            crate::queue_view::QueueKind::AfterAnswer
        } else {
            kind
        };
        let _ = self.message_queue.push(thread.as_str(), text, stored_kind, waits_for_end);
        cx.notify();
        false
    }

    fn record_mid_turn_tell(&mut self, thread: &ThreadId, text: &str, cx: &mut Context<Self>) {
        self.next_tell_id = self.next_tell_id.wrapping_add(1);
        let msg_id = ks_code_core::ledger::MessageId(format!(
            "tell-{}-{}-{}",
            thread.as_str(),
            ks_code_core::attention::now_ms(),
            self.next_tell_id
        ));
        let appended = self.ledger.append(&[ks_code_core::ledger::Event::MessageAdded {
            thread: thread.clone(),
            message: msg_id,
            role: Writer::User,
            text: text.to_owned(),
            model: None,
        }]);
        self.ok(appended);
        self.in_flight_tells.entry(thread.0.clone()).or_default().push(text.to_owned());
        if self.is_open(thread) {
            self.reload_thread();
        }
        self.sync_beside_if_open(thread, cx);
    }

    fn restore_unread_tells(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        let Some(unread) = self.in_flight_tells.remove(thread.as_str()) else { return };
        if unread.is_empty() {
            return;
        }
        let items: Vec<crate::queue_view::QueuedMessage> = unread
            .into_iter()
            .enumerate()
            .map(|(i, text)| crate::queue_view::QueuedMessage {
                id: i as u64,
                thread: thread.0.clone(),
                text,
                kind: crate::queue_view::QueueKind::NextStep,
                waits_for_end: false,
            })
            .collect();
        if self.is_open(thread) {
            let existing = self.composer.read(cx).text().to_owned();
            let combined = crate::queue_view::restore_to_composer(&items, &existing);
            self.composer.update(cx, |f, cx| f.set(&combined, cx));
        } else {
            let existing = self.drafts.remove(thread.as_str()).unwrap_or_default();
            let combined = crate::queue_view::restore_to_composer(&items, &existing);
            self.drafts.insert(thread.0.clone(), combined);
        }
    }

    fn drain_queue_to_composer(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        let drained = self.message_queue.drain_thread(thread.as_str()).unwrap_or_default();
        if drained.is_empty() {
            return;
        }
        if self.is_open(thread) {
            let existing = self.composer.read(cx).text().to_owned();
            let combined = crate::queue_view::restore_to_composer(&drained, &existing);
            self.composer.update(cx, |f, cx| f.set(&combined, cx));
        } else {
            let existing = self.drafts.remove(thread.as_str()).unwrap_or_default();
            let combined = crate::queue_view::restore_to_composer(&drained, &existing);
            self.drafts.insert(thread.0.clone(), combined);
        }
    }

    fn resume_paused_queue(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.running.contains_key(thread.as_str()) {
            return;
        }
        let items = self.message_queue.for_thread(thread.as_str());
        let Some(first) = items
            .iter()
            .find(|m| m.kind == crate::queue_view::QueueKind::AfterAnswer)
            .or_else(|| items.first())
            .cloned()
        else {
            self.paused_queue_threads.remove(thread.as_str());
            return;
        };
        let Some(model) = self
            .ledger
            .thread(thread)
            .ok()
            .flatten()
            .and_then(|t| t.model)
            .or_else(|| self.default_model())
        else {
            return;
        };
        let mode = self.modes.get(thread.as_str()).copied().unwrap_or_default();
        if self.begin_on(thread, &first.text, &model, mode, cx) {
            let _ = self.message_queue.remove(first.id);
            self.paused_queue_threads.remove(thread.as_str());
            cx.notify();
        }
    }

    fn edit_paused_queue(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.paused_queue_threads.remove(thread.as_str());
        self.drain_queue_to_composer(thread, cx);
        cx.notify();
    }

    fn clear_paused_queue(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.paused_queue_threads.remove(thread.as_str());
        let _ = self.message_queue.drain_thread(thread.as_str());
        cx.notify();
    }

    fn queue_bar(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let thread = self.open.as_ref()?.id.clone();
        let items = self.message_queue.for_thread(thread.as_str());
        if items.is_empty() {
            return None;
        }
        if self.paused_queue_threads.contains(thread.as_str()) {
            let this_resume = cx.entity().clone();
            let this_edit = cx.entity().clone();
            let this_clear = cx.entity().clone();
            let tid_resume = thread.clone();
            let tid_edit = thread.clone();
            let tid_clear = thread;
            return crate::queue_view::render_paused_queue_bar(
                items.len(),
                l,
                c,
                move |_, cx| {
                    this_resume.update(cx, |this, cx| this.resume_paused_queue(&tid_resume, cx));
                },
                move |_, cx| {
                    this_edit.update(cx, |this, cx| this.edit_paused_queue(&tid_edit, cx));
                },
                move |_, cx| {
                    this_clear.update(cx, |this, cx| this.clear_paused_queue(&tid_clear, cx));
                },
            )
            .map(IntoElement::into_any_element);
        }
        let this_edit = cx.entity().clone();
        let this_remove = cx.entity().clone();
        crate::queue_view::render_queue_bar(
            &items,
            l,
            c,
            move |id, _, cx| {
                this_edit.update(cx, |this, cx| {
                    if let Ok(Some(removed)) = this.message_queue.remove(id) {
                        let existing = this.composer.read(cx).text().to_owned();
                        let combined = crate::queue_view::restore_to_composer(&[removed], &existing);
                        this.composer.update(cx, |f, cx| f.set(&combined, cx));
                        cx.notify();
                    }
                });
            },
            move |id, _, cx| {
                this_remove.update(cx, |this, cx| {
                    let _ = this.message_queue.remove(id);
                    cx.notify();
                });
            },
        )
        .map(IntoElement::into_any_element)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.composer.read(cx).text().to_owned();
        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
            self.interrupt_peer_review(&tid);
            self.clear_peer_review_interrupted(&tid);
        }
        if self.open.is_none() && self.may_write() && !self.projects.is_empty() {
            let strictly_typed = self.composer.read(cx).is_strictly_typed();
            if let Some(cmd) = crate::own_command::parse_typed_command(&question, strictly_typed) {
                self.run_own_command(cmd, window, cx);
                self.composer.update(cx, |f, cx| f.set("", cx));
                return;
            }
            if !strictly_typed && crate::own_command::parse_typed_command(&question, true).is_some() {
                self.error = Some(self.language().t("own_command.error.type_by_hand"));
                cx.notify();
                return;
            }
        }
        if !self.can_send(cx) {
            return;
        }
        if self.compact_ui.slash_popup.open {
            if let Some(action) = self.compact_ui.slash_popup.accept_selected() {
                self.composer.update(cx, |f, cx| {
                    f.set("", cx);
                    f.set_intercept_arrows(self.mention_popup.is_some());
                });
                self.handle_compact_action(action, window, cx);
                return;
            }
            self.compact_ui.slash_popup.dismiss();
            self.composer.update(cx, |f, _| f.set_intercept_arrows(self.mention_popup.is_some()));
        }
        if let Some(parsed) = ks_code_core::slash::parse(&question) {
            match parsed {
                Ok(ks_code_core::slash::SlashCommand::Swarm { .. }) => {
                    // Handled below (or queued if running).
                }
                Ok(cmd) => {
                    self.composer.update(cx, |f, cx| {
                        f.set("", cx);
                        f.set_intercept_arrows(self.mention_popup.is_some());
                    });
                    self.handle_compact_action(crate::compact_view::CompactViewAction::RunSlash(cmd), window, cx);
                    return;
                }
                Err(err) => {
                    let msg = match &err {
                        ks_code_core::slash::SlashError::UnexpectedArgs { command, .. } => {
                            self.language().with("slash.error.unexpected_args", "command", command)
                        }
                        ks_code_core::slash::SlashError::MissingArg { command, missing } => {
                            self.language()
                                .with("slash.error.missing_arg", "command", command)
                                .replace("{missing}", &self.language().t(missing.key()))
                                .into()
                        }
                    };
                    self.error = Some(msg);
                    self.compact_ui.slash_popup.dismiss();
                    self.composer.update(cx, |f, _| f.set_intercept_arrows(self.mention_popup.is_some()));
                    cx.notify();
                    return;
                }
            }
        }
        let strictly_typed = self.composer.read(cx).is_strictly_typed();
        if let Some(cmd) = crate::own_command::parse_typed_command(&question, strictly_typed) {
            self.run_own_command(cmd, window, cx);
            self.composer.update(cx, |f, cx| f.set("", cx));
            return;
        }
        if !strictly_typed && crate::own_command::parse_typed_command(&question, true).is_some() {
            // B27 refinement: never silently forward a pasted !command to the model.
            self.error = Some(self.language().t("own_command.error.type_by_hand"));
            cx.notify();
            return;
        }
        if let Some(tid) = self.open.as_ref().map(|t| t.id.0.clone()) {
            self.codesweep_sent_threads.remove(&tid);
        }
        if self.open_turn().is_some() {
            self.send_queued(crate::queue_view::QueueKind::NextStep, cx);
            return;
        }
        let Some(model) = self.model() else { return };
        if self.try_intercept_suggest_slash(&question, cx) {
            self.composer.update(cx, |f, cx| f.set("", cx));
            return;
        }
        let trimmed = question.trim();
        if trimmed == "/swarm" {
            self.swarm_ui.bar_open = true;
            if self.swarm_ui.leader.is_none() {
                self.swarm_ui.leader = Some(model.clone());
            }
            if self.swarm_ui.helper.is_none() {
                self.swarm_ui.helper = Some(model);
            }
            self.composer.update(cx, |f, cx| f.set("", cx));
            cx.notify();
            return;
        }
        if let Ok(Some(cmd)) = swarm::parse_swarm_command(&question) {
            self.swarm_ui.bar_open = true;
            if self.swarm_ui.leader.is_none() {
                self.swarm_ui.leader = Some(model.clone());
            }
            if self.swarm_ui.helper.is_none() {
                self.swarm_ui.helper = Some(model.clone());
            }
            let leader = self.swarm_ui.leader.clone().unwrap_or(model);
            if self.begin(&cmd.task, &leader, self.mode(), window, cx) {
                self.open_agents_pane(cx);
                self.composer.update(cx, |f, cx| f.set("", cx));
            }
            return;
        }
        let active_model = if self.swarm_ui.bar_open {
            self.swarm_ui.leader.clone().unwrap_or(model)
        } else {
            model
        };
        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
            self.on_user_sent_for_suggestion(&tid, &question, cx);
            self.note_turn_origin(&tid, true, &question);
        }
        let final_question = match self
            .open
            .as_ref()
            .and_then(|t| self.pending_own_command.remove(t.id.as_str()))
        {
            Some(attached) => format!("{attached}\n\n{question}"),
            None => question,
        };
        let mut final_question = final_question;
        if !self.pending_pictures.is_empty() {
            let model_sees = self.providers.find(&active_model).is_some_and(|(_, d)| d.sees);
            if !model_sees {
                cx.notify();
                return;
            }
            if let (Some(data), Some(tid)) = (self.data_folder(), self.open.as_ref().map(|t| t.id.clone())) {
                let items = self.pending_pictures.as_save_slice();
                match ks_code_core::pictures::save_message_pictures(&self.ledger, &data, &tid, &items) {
                    Ok(saved) => {
                        final_question = ks_code_core::pictures::append_markers(&final_question, &saved);
                    }
                    Err(err) => {
                        self.pending_pictures.set_error(err);
                        cx.notify();
                        return;
                    }
                }
            }
        }
        if self.begin(&final_question, &active_model, self.mode(), window, cx) {
            if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
                let _ = self.mailbox.record_human_message(&tid);
                self.local_command_output.remove(tid.as_str());
            }
            self.pending_pictures.clear();
            self.own_command_show_notice = false;
            self.composer.update(cx, |f, cx| f.set("", cx));
        }
    }

    fn run_own_command(&mut self, cmd: crate::own_command::OwnCommand, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none()
            && self.may_write()
            && let Some(project) = self.projects.first().map(|(p, _)| p.id.clone())
        {
            self.new_thread_in(&project, window, cx);
        }
        let Some(thread) = self.open.as_ref().map(|t| (t.id.clone(), t.project.clone())) else {
            return;
        };
        let folder = self
            .project_folder_of(&thread.1)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let (is_local, raw_cmd) = match cmd {
            crate::own_command::OwnCommand::LocalOnly(c) => (true, c),
            crate::own_command::OwnCommand::Share(c) => (false, c),
        };
        if !is_local && self.own_command_notice.take_first_notice() {
            self.own_command_show_notice = true;
        }
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tid = thread.0;
        let cmd_for_bg = raw_cmd.clone();
        self.running_own_command.insert(tid.0.clone(), (raw_cmd.clone(), Arc::clone(&cancel)));
        let bg = cx.background_executor().spawn(async move {
            ks_code_core::provider::run_user_command(&folder, &cmd_for_bg, Duration::from_secs(60), cancel)
        });
        cx.spawn(async move |this, cx| {
            let result = bg.await;
            let _ = this.update(cx, |this, cx| {
                this.running_own_command.remove(tid.as_str());
                if result.timed_out
                    && let Some(data) = this.data_folder()
                {
                    let _ = ks_code_core::offline_ledger::record_fault(
                        &data,
                        !this.settings.offline_fault_journal_off,
                        ks_code_core::offline_ledger::now_secs(),
                        ks_code_core::offline_ledger::EventCode::ShellHelperTimeout,
                    );
                }
                // Show output to the person for BOTH `!` and `!!`; only `!` attaches it to the next message.
                this.local_command_output.insert(
                    tid.0.clone(),
                    crate::own_command::LocalCommandOutput {
                        command: raw_cmd.clone(),
                        result: result.clone(),
                        is_local,
                    },
                );
                if !is_local {
                    let formatted = crate::own_command::format_for_next_message(&raw_cmd, &result);
                    this.pending_own_command
                        .entry(tid.0)
                        .and_modify(|prev| {
                            prev.push_str("\n\n");
                            prev.push_str(&formatted);
                        })
                        .or_insert(formatted);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn conversation_targets(&self) -> Vec<crate::mention_view::ConversationTarget> {
        let Some(open) = &self.open else { return Vec::new() };
        let Some((_, threads)) = self.projects.iter().find(|(p, _)| p.id == open.project) else {
            return Vec::new();
        };
        threads
            .iter()
            .filter(|t| !t.private && t.id != open.id)
            .map(|t| {
                let last_answer = self
                    .ledger
                    .entries_without_tool_texts(&t.id)
                    .ok()
                    .and_then(|es| {
                        es.into_iter().rev().find_map(|e| match e.body {
                            Body::Message { role: Writer::Assistant, text, .. } => Some(text),
                            _ => None,
                        })
                    })
                    .unwrap_or_default();
                crate::mention_view::ConversationTarget {
                    id: t.id.0.clone(),
                    project_id: t.project.0.clone(),
                    title: self.title_of(&t.title).to_string(),
                    private: t.private,
                    last_answer,
                    busy: self.running.contains_key(t.id.as_str()),
                }
            })
            .collect()
    }

    fn update_mention_popup(&mut self, current: &str, window: &Window, cx: &mut Context<Self>) {
        let Some((at_byte, query)) = crate::mention_view::detect_at_query(current) else {
            self.mention_popup = None;
            return;
        };
        let Some(open) = &self.open else {
            self.mention_popup = None;
            return;
        };
        let targets = crate::mention_view::filter_mention_targets(
            &self.conversation_targets(),
            open.project.as_str(),
            open.id.as_str(),
            query,
        )
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        match self.mention_popup.clone() {
            Some(existing) => {
                existing.update(cx, |p, cx| {
                    p.set_dark(dark);
                    p.set_targets(targets);
                    p.set_query(query);
                    cx.notify();
                });
            }
            None => {
                let q = query.to_owned();
                let popup = cx.new(|_| crate::mention_view::MentionPopup::new(targets, dark).with_query(q));
                let sub = cx.subscribe(&popup, move |this, _, event: &crate::mention_view::MentionEvent, cx| {
                    match event {
                        crate::mention_view::MentionEvent::Picked(target_id) => {
                            if let Some(target) = this.conversation_targets().into_iter().find(|t| &t.id == target_id) {
                                let prefix = this.composer.read(cx).text().get(..at_byte).unwrap_or("").to_owned();
                                let snippet = crate::mention_view::format_conversation_context(&target.title, &target.last_answer);
                                this.composer.update(cx, |f, cx| {
                                    f.set(&prefix, cx);
                                    f.insert_untyped(&snippet, cx);
                                });
                            }
                            this.mention_popup = None;
                        }
                        crate::mention_view::MentionEvent::Cancel => {
                            this.mention_popup = None;
                        }
                    }
                    cx.notify();
                });
                self._subscriptions.push(sub);
                self.mention_popup = Some(popup);
            }
        }
    }

    pub(in crate::shell) fn open_send_to_picker(&mut self, entry_idx: usize, from_title: &str, answer: &str, window: &Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if self.send_to_picker.as_ref().is_some_and(|(i, _)| *i == entry_idx) {
            self.send_to_picker = None;
            cx.notify();
            return;
        }
        let payload = crate::mention_view::format_send_to_payload(from_title, answer);
        let all = self.conversation_targets();
        let cur_proj = open.project.0.clone();
        let cur_tid = open.id.0.clone();
        let from_owned = from_title.to_owned();
        let answer_owned = answer.to_owned();
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let picker = cx.new(|_| {
            let mut p = crate::mention_view::SendToPicker::for_project(&all, &cur_proj, &cur_tid, from_owned, answer_owned, dark);
            p.set_open(true);
            p
        });
        let payload_send = payload;
        let sub = cx.subscribe(&picker, move |this, _, event: &crate::mention_view::MentionEvent, cx| {
            match event {
                crate::mention_view::MentionEvent::Picked(target_id) => {
                    let target_tid = ThreadId(target_id.clone());
                    this.send_to_picker = None;
                    if this.open_thread(&target_tid, cx) {
                        this.composer.update(cx, |f, cx| {
                            f.set("", cx);
                            f.insert_untyped(&payload_send, cx);
                        });
                    }
                }
                crate::mention_view::MentionEvent::Cancel => {
                    this.send_to_picker = None;
                }
            }
            cx.notify();
        });
        self._subscriptions.push(sub);
        self.send_to_picker = Some((entry_idx, picker));
        cx.notify();
    }

    pub(in crate::shell) fn open_changes_view(&mut self, diff: &str, target: crate::changes_view::CommentTarget, window: &Window, cx: &mut Context<Self>) {
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let root = self.open.as_ref().and_then(|t| self.project_folder_of(&t.project));
        let view = cx.new(|cx| crate::changes_view::ChangesView::from_diff(diff, target, dark, cx).with_project_root(root));
        let sub = cx.subscribe(&view, |this, _, event: &crate::changes_view::ChangesViewEvent, cx| {
            let crate::changes_view::ChangesViewEvent::SendComments { target, message, .. } = event;
            match target {
                crate::changes_view::CommentTarget::Helper(helper_id) => {
                    if let Some(tid) = this.open.as_ref().map(|t| t.id.clone())
                        && let Some(running) = this.running.get_mut(tid.as_str())
                    {
                        let _ = running.turn.redirect_helper(helper_id, message);
                    }
                }
                crate::changes_view::CommentTarget::Conversation => {
                    this.composer.update(cx, |f, cx| {
                        f.set("", cx);
                        f.insert_untyped(message, cx);
                    });
                }
            }
            this.changes_view = None;
            cx.notify();
        });
        self._subscriptions.push(sub);
        self.changes_view = Some(view);
        self.project_form = None;
        self.wide_board_shown = false;
        cx.notify();
    }

    pub(in crate::shell) fn open_project_changes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(folder) = self.open.as_ref().and_then(|t| self.project_folder_of(&t.project)) else {
            return;
        };
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        // Fault 1 & 2 (`Page 41`): run Git off the window's thread and include HEAD + staged + untracked files.
        let folder_bg = folder.clone();
        let work = cx.background_executor().spawn(async move {
            ks_code_core::files::git_project_diff(&folder_bg, None)
        });
        cx.spawn(async move |this, cx| {
            let diff = work.await;
            let _ = this.update(cx, |this, cx| {
                let root = this.open.as_ref().and_then(|t| this.project_folder_of(&t.project));
                let view = cx.new(|cx| {
                    crate::changes_view::ChangesView::from_diff(
                        &diff,
                        crate::changes_view::CommentTarget::Conversation,
                        dark,
                        cx,
                    )
                    .with_project_root(root)
                });
                let sub = cx.subscribe(&view, |this, _, event: &crate::changes_view::ChangesViewEvent, cx| {
                    let crate::changes_view::ChangesViewEvent::SendComments { target, message, .. } = event;
                    match target {
                        crate::changes_view::CommentTarget::Helper(helper_id) => {
                            if let Some(tid) = this.open.as_ref().map(|t| t.id.clone())
                                && let Some(running) = this.running.get_mut(tid.as_str())
                            {
                                let _ = running.turn.redirect_helper(helper_id, message);
                            }
                        }
                        crate::changes_view::CommentTarget::Conversation => {
                            this.composer.update(cx, |f, cx| {
                                f.set("", cx);
                                f.insert_untyped(message, cx);
                            });
                        }
                    }
                    this.changes_view = None;
                    cx.notify();
                });
                this._subscriptions.push(sub);
                this.changes_view = Some(view);
                this.project_form = None;
                this.wide_board_shown = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn chain_store_for(&mut self, project_id: &ProjectId) -> &mut ks_code_core::chain::ChainStore {
        let key = project_id.0.clone();
        if !self.chain_stores.contains_key(&key) {
            let store = match self.ledger.data_folder() {
                Some(data) => ks_code_core::chain::ChainStore::open(
                    data.to_path_buf(),
                    key.clone(),
                    self.ledger.chain_seal(&key),
                ),
                None => ks_code_core::chain::ChainStore::in_memory(),
            };
            self.chain_stores.insert(key.clone(), store);
        }
        self.chain_stores.get_mut(&key).unwrap()
    }

    pub(in crate::shell) fn open_chain_view(&mut self, project_id: &ProjectId, window: &Window, cx: &mut Context<Self>) {
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let lang = self.language();
        let models = self.available_model_choices();
        let pid_clone = project_id.clone();
        let chain = {
            let store = self.chain_store_for(project_id);
            if let Some(first) = store.chains().first().cloned() {
                first
            } else {
                store
                    .create_chain(project_id.clone(), "Tasks in order", None)
                    .unwrap_or_else(|_| ks_code_core::chain::TaskChain {
                        id: "chain-1".into(),
                        project: project_id.clone(),
                        title: "Tasks in order".into(),
                        check_command: None,
                        go_on_without_check: false,
                        steps: Vec::new(),
                        active_index: None,
                        state: ks_code_core::chain::ChainState::Idle,
                        review_summary: None,
                        updated_ms: ks_code_core::attention::now_ms(),
                    })
            }
        };
        let view = cx.new(|cx| crate::chain_view::ChainView::new(chain, models, lang, dark, cx));
        let sub = cx.subscribe(&view, move |this, _, event: &crate::chain_view::ChainViewEvent, cx| {
            match event {
                crate::chain_view::ChainViewEvent::Save(updated) => {
                    let _ = this.chain_store_for(&pid_clone).save_chain(updated.clone());
                }
                crate::chain_view::ChainViewEvent::Start(chain_id) => {
                    let git_ok = this
                        .project_folder_of(&pid_clone)
                        .is_some_and(|f| Workers::is_git_repo_with_commit(&f));
                    if !git_ok {
                        this.error = Some(this.language().t("chain.error.git_required"));
                    } else {
                        match this.chain_store_for(&pid_clone).start_chain(chain_id) {
                            Ok(plan) => this.launch_chain_step(&pid_clone, plan, None, cx),
                            Err(e) => {
                                this.error = Some(e.to_string().into());
                            }
                        }
                    }
                    this.sync_open_chain_view(&pid_clone, chain_id, cx);
                }
                crate::chain_view::ChainViewEvent::GoOn(chain_id) => {
                    match this.chain_store_for(&pid_clone).go_on(chain_id) {
                        Ok(ks_code_core::chain::StepFinishedAction::StartNext(plan)) => {
                            this.launch_chain_step(&pid_clone, plan, None, cx);
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::RunCheck { command, .. }) => {
                            let folder = this
                                .active_chains
                                .get(chain_id)
                                .map(|r| r.check_folder.clone())
                                .or_else(|| this.project_folder_of(&pid_clone))
                                .unwrap_or_else(|| PathBuf::from("."));
                            this.run_chain_check(&pid_clone, chain_id, command, folder, cx);
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::ReviewReady { branch, head_sha, summary, .. }) => {
                            if let Some(thread) = this.chain_thread_for(&pid_clone) {
                                this.push_chain_review_row(&pid_clone, chain_id, &thread, branch, head_sha, summary, cx);
                            }
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::Paused(_)) => {}
                        Err(e) => {
                            this.error = Some(e.to_string().into());
                        }
                    }
                    this.sync_open_chain_view(&pid_clone, chain_id, cx);
                }
                crate::chain_view::ChainViewEvent::Stop(chain_id) => {
                    if let Some(run) = this.active_chains.remove(chain_id) {
                        if let Some(cancel) = run.check_cancel {
                            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let mut still_running = false;
                        if let Some(hid) = run.helper_id.clone()
                            && let Some(w) = this.standalone_workers.get(run.thread_id.as_str())
                        {
                            still_running = w.all().iter().any(|h| h.id == hid && h.state == HelperState::Running);
                            if still_running {
                                let _ = w.stop_one(&hid);
                            }
                        }
                        if run.kept_worktree {
                            if still_running && let Some(hid) = run.helper_id {
                                this.pending_chain_cleanups.push((run.project_id, run.thread_id, hid, run.work_folder));
                            } else {
                                this.cleanup_chain_worktree(&run.project_id, &run.work_folder);
                            }
                        }
                    }
                    let _ = this.chain_store_for(&pid_clone).on_stop(chain_id);
                    this.sync_open_chain_view(&pid_clone, chain_id, cx);
                }
                crate::chain_view::ChainViewEvent::OpenReview(_) => {
                    this.chain_view = None;
                    this.open_agents_pane(cx);
                }
                crate::chain_view::ChainViewEvent::Close => {
                    this.chain_view = None;
                }
            }
            cx.notify();
        });
        self._subscriptions.push(sub);
        self.chain_view = Some(view);
        self.changes_view = None;
        self.project_form = None;
        self.wide_board_shown = false;
        cx.notify();
    }

    fn sync_open_chain_view(&mut self, project_id: &ProjectId, chain_id: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.chain_view.clone()
            && let Some(c) = self.chain_store_for(project_id).chain(chain_id).cloned()
        {
            view.update(cx, |v, cx| v.set_chain(c, cx));
        }
    }

    fn chain_thread_for(&self, project_id: &ProjectId) -> Option<ThreadId> {
        if let Some(t) = self.open.as_ref().filter(|t| &t.project == project_id) {
            return Some(t.id.clone());
        }
        self.projects
            .iter()
            .find(|(p, _)| &p.id == project_id)
            .and_then(|(_, ts)| ts.first().map(|t| t.id.clone()))
    }

    fn cleanup_chain_worktree(&self, project_id: &ProjectId, work_folder: &Path) {
        if let Some(project_root) = self.project_folder_of(project_id)
            && work_folder != project_root.as_path()
            && work_folder.is_dir()
        {
            let _ = Workers::remove_kept_worktree(&project_root, work_folder);
        }
    }

    fn launch_chain_step(
        &mut self,
        project_id: &ProjectId,
        plan: ks_code_core::chain::StepPlan,
        reuse_folder: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(data) = self.data_folder() else {
            self.error = Some("No data folder for Tasks in order.".into());
            let _ = self.chain_store_for(project_id).on_stop(&plan.chain_id);
            return;
        };
        let thread = match self.chain_thread_for(project_id) {
            Some(t) => t,
            None => match self.ledger.start_thread(project_id, Some(plan.model.clone())) {
                Ok(t) => {
                    self.reload_sidebar();
                    t
                }
                Err(e) => {
                    self.error = Some(e.to_string().into());
                    let _ = self.chain_store_for(project_id).on_stop(&plan.chain_id);
                    return;
                }
            },
        };
        let folder = match self.project_folder_of(project_id) {
            Some(f) => f,
            None => {
                self.error = Some("This project has no folder.".into());
                let _ = self.chain_store_for(project_id).on_stop(&plan.chain_id);
                return;
            }
        };
        let agreed = self.ledger.agreed(project_id).unwrap_or_default();
        let helpers_cfg = self
            .settings
            .helpers(&data)
            .unwrap_or_else(|| ks_code_core::workers::Helpers {
                folder: data.join("helpers"),
                ask_first: false,
                at_once: self.settings.at_once(),
                helper_model: self.settings.helper_model.clone(),
            });
        let providers = self.providers.clone().with_helpers(Some(helpers_cfg.clone()));
        let key = thread.0.clone();
        if !self.standalone_workers.contains_key(&key)
            && let Some(store) = self.helper_store(&thread)
        {
            let w = Workers::new(helpers_cfg, folder.clone(), plan.model.clone(), true, &format!("ch-{}", thread.as_str()), agreed.clone())
                .with_gates(self.gate_logs.entry(thread.0.clone()).or_default().clone())
                .with_store(store);
            self.standalone_workers.insert(key.clone(), w);
        }
        // Resolve expected_head from the step that actually owns `branch` (fixes step-2+ retry!).
        let from_branch = match &plan.copy {
            ks_code_core::chain::StepCopyPlan::FromBranch(branch) => {
                let expected_head = self
                    .chain_store_for(project_id)
                    .chain(&plan.chain_id)
                    .and_then(|c| c.steps.iter().find(|s| s.branch.as_deref() == Some(branch.as_str())))
                    .and_then(|s| s.head_sha.clone());
                Some((branch.clone(), expected_head))
            }
            ks_code_core::chain::StepCopyPlan::Fresh => None,
        };
        let prompt = match &plan.retry_output {
            Some(tail) => format!("{}\n\nThe check command failed. Fix the problem and try again.\n\n{}", plan.text, tail),
            None => plan.text.clone(),
        };
        let title = format!("Step {}: {}", plan.step_index + 1, plan.text.chars().take(48).collect::<String>());
        let reuse_clone = reuse_folder.clone();
        let started = {
            let w = self.standalone_workers.get_mut(&key).unwrap();
            w.set_agreed(agreed);
            w.start_chain_step(title, prompt, &plan.model, from_branch, true, reuse_folder, &providers)
        };
        match started {
            Ok(helper_id) => {
                let (record_wf, record_cf) = self
                    .standalone_workers
                    .get(&key)
                    .and_then(|w| w.helper_record(&helper_id))
                    .map(|r| (r.work_folder.map(PathBuf::from), r.check_folder.map(PathBuf::from)))
                    .unwrap_or((None, None));
                let kept_worktree = record_wf.is_some() || reuse_clone.is_some();
                let work_folder = record_wf.or(reuse_clone).unwrap_or(folder);
                let check_folder = record_cf.unwrap_or_else(|| work_folder.clone());
                self.active_chains.insert(
                    plan.chain_id.clone(),
                    ActiveChainRun {
                        project_id: project_id.clone(),
                        thread_id: thread,
                        helper_id: Some(helper_id),
                        work_folder,
                        check_folder,
                        kept_worktree,
                        check_cancel: None,
                        checking: false,
                    },
                );
                self.invalidate_agents_pane();
                self.sync_open_chain_view(project_id, &plan.chain_id, cx);
            }
            Err(e) => {
                self.error = Some(e.into());
                let _ = self.chain_store_for(project_id).on_stop(&plan.chain_id);
                self.sync_open_chain_view(project_id, &plan.chain_id, cx);
            }
        }
        cx.notify();
    }

    fn run_chain_check(&mut self, project_id: &ProjectId, chain_id: &str, command: String, check_folder: PathBuf, cx: &mut Context<Self>) {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(run) = self.active_chains.get_mut(chain_id) {
            run.check_cancel = Some(Arc::clone(&cancel));
            run.checking = true;
        }
        let pid = project_id.clone();
        let cid = chain_id.to_owned();
        let cf_for_check = check_folder.clone();
        let bg = cx.background_executor().spawn(async move {
            ks_code_core::provider::run_user_command(&cf_for_check, &command, Duration::from_secs(1200), cancel)
        });
        cx.spawn(async move |this, cx| {
            let result = bg.await;
            let _ = this.update(cx, |this, cx| {
                let was_stopped = !this.active_chains.contains_key(&cid);
                if was_stopped {
                    return;
                }
                let kept_wf = this
                    .active_chains
                    .get(&cid)
                    .filter(|r| r.kept_worktree)
                    .map(|r| r.work_folder.clone());
                if let Some(run) = this.active_chains.get_mut(&cid) {
                    run.check_cancel = None;
                    run.checking = false;
                }
                if result.timed_out {
                    if let Some(data) = this.data_folder() {
                        let _ = ks_code_core::offline_ledger::record_fault(
                            &data,
                            !this.settings.offline_fault_journal_off,
                            ks_code_core::offline_ledger::now_secs(),
                            ks_code_core::offline_ledger::EventCode::ShellHelperTimeout,
                        );
                    }
                    let msg = this.language().t("chain.error.check_timeout").to_string();
                    let _ = this.chain_store_for(&pid).on_check_timeout(&cid, &msg);
                    this.active_chains.remove(&cid);
                    if let Some(wf) = kept_wf {
                        this.cleanup_chain_worktree(&pid, &wf);
                    }
                    this.sync_open_chain_view(&pid, &cid, cx);
                    cx.notify();
                    return;
                }
                let exit_code = result.exit_code.unwrap_or(-1);
                let tail = result.output.clone();
                let action = this.chain_store_for(&pid).on_check_result(&cid, exit_code, &tail);
                match action {
                    Ok(ks_code_core::chain::CheckResultAction::StartNext(plan)) => {
                        if let Some(wf) = kept_wf {
                            this.cleanup_chain_worktree(&pid, &wf);
                        }
                        this.launch_chain_step(&pid, plan, None, cx);
                    }
                    Ok(ks_code_core::chain::CheckResultAction::RetryWithOutput(err_tail)) => {
                        // Reuse the SAME kept worktree folder on retry (keeps node_modules and ignored files!).
                        if let Some(chain) = this.chain_store_for(&pid).chain(&cid).cloned()
                            && let Some(idx) = chain.active_index
                            && let Some(step) = chain.steps.get(idx)
                        {
                            let copy = match step.branch.clone() {
                                Some(b) => ks_code_core::chain::StepCopyPlan::FromBranch(b),
                                None => ks_code_core::chain::StepCopyPlan::Fresh,
                            };
                            let retry_plan = ks_code_core::chain::StepPlan {
                                chain_id: cid.clone(),
                                step_index: idx,
                                step_id: step.id.clone(),
                                text: step.text.clone(),
                                model: step.model.clone(),
                                check_command: chain.effective_check(step),
                                copy,
                                retry_output: Some(err_tail),
                            };
                            this.launch_chain_step(&pid, retry_plan, kept_wf, cx);
                        }
                    }
                    Ok(ks_code_core::chain::CheckResultAction::Paused(_)) => {
                        this.active_chains.remove(&cid);
                        if let Some(wf) = kept_wf {
                            this.cleanup_chain_worktree(&pid, &wf);
                        }
                    }
                    Ok(ks_code_core::chain::CheckResultAction::ReviewReady { branch, head_sha, summary, .. }) => {
                        let thread = this.active_chains.remove(&cid).map(|r| r.thread_id).or_else(|| this.chain_thread_for(&pid));
                        if let Some(wf) = kept_wf {
                            this.cleanup_chain_worktree(&pid, &wf);
                        }
                        if let Some(t) = thread {
                            this.push_chain_review_row(&pid, &cid, &t, branch, head_sha, summary, cx);
                        }
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                        this.active_chains.remove(&cid);
                        if let Some(wf) = kept_wf {
                            this.cleanup_chain_worktree(&pid, &wf);
                        }
                    }
                }
                this.sync_open_chain_view(&pid, &cid, cx);
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn push_chain_review_row(
        &mut self,
        project_id: &ProjectId,
        chain_id: &str,
        thread: &ThreadId,
        branch: Option<String>,
        head_sha: Option<String>,
        summary: String,
        cx: &mut Context<Self>,
    ) {
        let mut detail = summary.clone();
        if let Some(b) = &branch {
            detail.push_str(&format!("\nBranch: {b}"));
        }
        if let Some(s) = &head_sha {
            detail.push_str(&format!(" ({})", &s[..s.len().min(8)]));
        }
        let task_id = self
            .chain_store_for(project_id)
            .chain(chain_id)
            .and_then(|c| c.steps.iter().rev().find_map(|s| s.helper_id.clone()))
            .unwrap_or_else(|| format!("chain-{chain_id}"));
        let _ = self.attention.push_review(
            project_id.clone(),
            thread.clone(),
            task_id,
            "Tasks in order finished — ready for review".into(),
            detail,
            ks_code_core::attention::now_ms(),
        );
        self.invalidate_agents_pane();
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        self.refresh_wide_board_if_open(cx);
        cx.notify();
    }

    /// Polls running `"Tasks in order"` helper steps and drives checks, retries, next steps, and Review row.
    pub(in crate::shell) fn poll_active_chains(&mut self, cx: &mut Context<Self>) {
        // Delete stopped chain worktrees only once their helper thread has exited.
        let pending = std::mem::take(&mut self.pending_chain_cleanups);
        for (pid, tid, hid, wf) in pending {
            let still_running = self
                .standalone_workers
                .get(tid.as_str())
                .is_some_and(|w| w.all().iter().any(|h| h.id == hid && h.state == HelperState::Running));
            if still_running {
                self.pending_chain_cleanups.push((pid, tid, hid, wf));
            } else {
                self.cleanup_chain_worktree(&pid, &wf);
            }
        }
        let ids: Vec<String> = self.active_chains.keys().cloned().collect();
        for cid in ids {
            let Some(run) = self.active_chains.get(&cid).cloned() else { continue };
            if run.checking {
                continue;
            }
            let Some(hid) = run.helper_id.clone() else { continue };
            let live_helper = self
                .standalone_workers
                .get(run.thread_id.as_str())
                .and_then(|w| w.all().into_iter().find(|h| h.id == hid));
            let (h_state, h_branch, h_head, h_work_folder, h_check_folder) = if let Some(h) = live_helper {
                let (wf, cf) = self
                    .standalone_workers
                    .get(run.thread_id.as_str())
                    .and_then(|w| w.helper_record(&hid))
                    .map(|r| (r.work_folder, r.check_folder))
                    .unwrap_or((None, None));
                (h.state, h.branch, h.head_sha, wf, cf)
            } else if let Some(rec) = self.helper_store(&run.thread_id).and_then(|s| s.lock().ok().and_then(|g| g.record(&hid).cloned())) {
                let st = match rec.state {
                    ks_code_core::helpers_store::HelperRecordState::Running => HelperState::Running,
                    ks_code_core::helpers_store::HelperRecordState::Done => HelperState::Done,
                    ks_code_core::helpers_store::HelperRecordState::Failed => HelperState::Failed,
                    ks_code_core::helpers_store::HelperRecordState::Stopped => HelperState::Stopped,
                    ks_code_core::helpers_store::HelperRecordState::Waiting { .. } => HelperState::Waiting,
                    ks_code_core::helpers_store::HelperRecordState::HandedOver { .. } => HelperState::HandedOver,
                };
                (st, rec.branch, rec.head_sha, rec.work_folder, rec.check_folder)
            } else {
                continue;
            };
            match h_state {
                HelperState::Running => {}
                HelperState::Waiting => {
                    let _ = self.chain_store_for(&run.project_id).on_model_limit(&cid);
                    self.active_chains.remove(&cid);
                    self.sync_open_chain_view(&run.project_id, &cid, cx);
                    cx.notify();
                }
                HelperState::Stopped | HelperState::Failed | HelperState::HandedOver => {
                    let _ = self.chain_store_for(&run.project_id).on_stop(&cid);
                    self.active_chains.remove(&cid);
                    self.sync_open_chain_view(&run.project_id, &cid, cx);
                    cx.notify();
                }
                HelperState::Done => {
                    let has_open_q = self.attention.pending().iter().any(|w| {
                        w.thread == run.thread_id
                            && w.task.as_deref() == Some(hid.as_str())
                            && !matches!(w.reason, Reason::Review)
                    });
                    let work_folder = h_work_folder
                        .map(PathBuf::from)
                        .unwrap_or_else(|| run.work_folder.clone());
                    let check_folder = h_check_folder
                        .map(PathBuf::from)
                        .unwrap_or_else(|| run.check_folder.clone());
                    let is_kept = self.project_folder_of(&run.project_id).is_some_and(|p| p != work_folder);
                    if is_kept
                        && let Some(active) = self.active_chains.get_mut(&cid)
                    {
                        active.work_folder = work_folder.clone();
                        active.check_folder = check_folder.clone();
                        active.kept_worktree = true;
                    }
                    let action = self.chain_store_for(&run.project_id).on_step_finished(
                        &cid,
                        Some(hid),
                        h_branch,
                        h_head,
                        has_open_q,
                    );
                    match action {
                        Ok(ks_code_core::chain::StepFinishedAction::RunCheck { command, .. }) => {
                            self.run_chain_check(&run.project_id, &cid, command, check_folder, cx);
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::StartNext(plan)) => {
                            if run.kept_worktree {
                                self.cleanup_chain_worktree(&run.project_id, &work_folder);
                            }
                            self.launch_chain_step(&run.project_id, plan, None, cx);
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::Paused(_)) => {
                            self.active_chains.remove(&cid);
                            if self.project_folder_of(&run.project_id).is_some_and(|p| p != work_folder) {
                                self.cleanup_chain_worktree(&run.project_id, &work_folder);
                            }
                        }
                        Ok(ks_code_core::chain::StepFinishedAction::ReviewReady { branch, head_sha, summary, .. }) => {
                            self.active_chains.remove(&cid);
                            if self.project_folder_of(&run.project_id).is_some_and(|p| p != work_folder) {
                                self.cleanup_chain_worktree(&run.project_id, &work_folder);
                            }
                            self.push_chain_review_row(&run.project_id, &cid, &run.thread_id, branch, head_sha, summary, cx);
                        }
                        Err(e) => {
                            self.error = Some(e.to_string().into());
                            self.active_chains.remove(&cid);
                            if self.project_folder_of(&run.project_id).is_some_and(|p| p != work_folder) {
                                self.cleanup_chain_worktree(&run.project_id, &work_folder);
                            }
                        }
                    }
                    self.sync_open_chain_view(&run.project_id, &cid, cx);
                    cx.notify();
                }
            }
        }
    }

    // --- Block 5 (Spec 29 §3): conversation groups & two side by side ---

    fn reload_group_files(&mut self) {
        let Some(data) = self.data_folder() else { return };
        let ids: Vec<String> = self.projects.iter().map(|(p, _)| p.id.0.clone()).collect();
        self.group_files.retain(|k, _| ids.contains(k));
        for pid in ids {
            if let Ok(file) = ks_code_core::projects_store::load(&self.ledger, &data, &pid) {
                self.group_files.insert(pid, file);
            }
        }
    }

    fn mutate_project_groups<F>(&mut self, project_id: &ProjectId, f: F, cx: &mut Context<Self>) -> bool
    where
        F: FnOnce(&mut ks_code_core::projects_store::ProjectFile) -> bool,
    {
        let Some(data) = self.data_folder() else { return false };
        let mut file = self
            .group_files
            .get(project_id.as_str())
            .cloned()
            .or_else(|| ks_code_core::projects_store::load(&self.ledger, &data, project_id.as_str()).ok())
            .unwrap_or_default();
        if !f(&mut file) {
            return false;
        }
        if let Err(e) = ks_code_core::projects_store::save(&self.ledger, &data, project_id.as_str(), &file) {
            self.error = Some(e.to_string().into());
            cx.notify();
            return false;
        }
        self.group_files.insert(project_id.0.clone(), file);
        cx.notify();
        true
    }

    fn begin_new_group(&mut self, project_id: &ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        self.group_new_for = Some(project_id.clone());
        self.group_rename = None;
        self.group_input.update(cx, |f, cx| f.set("", cx));
        let fh = self.group_input.focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    fn begin_rename_group(&mut self, project_id: &ProjectId, group_id: String, current_name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.group_rename = Some((project_id.clone(), group_id));
        self.group_new_for = None;
        self.group_input.update(cx, |f, cx| f.set(&current_name, cx));
        let fh = self.group_input.focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    fn commit_group_input(&mut self, cx: &mut Context<Self>) {
        let name = self.group_input.read(cx).text().trim().to_owned();
        if let Some(pid) = self.group_new_for.take() {
            if !name.is_empty() {
                self.mutate_project_groups(&pid, |file| file.create_group(&name).is_ok(), cx);
            }
            cx.notify();
        } else if let Some((pid, gid)) = self.group_rename.take() {
            if !name.is_empty() {
                self.mutate_project_groups(&pid, |file| file.rename_group(&gid, &name).unwrap_or(false), cx);
            }
            cx.notify();
        }
    }

    fn toggle_group_collapsed(&mut self, project_id: &ProjectId, group_id: &str, cx: &mut Context<Self>) {
        let gid = group_id.to_owned();
        self.mutate_project_groups(
            project_id,
            |file| {
                let current = file.context.groups.iter().find(|g| g.id == gid).is_some_and(|g| g.collapsed);
                file.set_group_collapsed(&gid, !current)
            },
            cx,
        );
    }

    fn remove_group(&mut self, project_id: &ProjectId, group_id: &str, cx: &mut Context<Self>) {
        let gid = group_id.to_owned();
        self.mutate_project_groups(project_id, |file| file.remove_group(&gid), cx);
    }

    fn move_thread_to_group(&mut self, project_id: &ProjectId, thread_id: &ThreadId, group_id: Option<&str>, cx: &mut Context<Self>) {
        let tid = thread_id.0.clone();
        let gid = group_id.map(str::to_owned);
        self.mutate_project_groups(project_id, |file| file.move_thread_to_group(&tid, gid.as_deref()), cx);
        self.group_move_for = None;
    }

    fn beside_trust_of(&self, thread_id: &ThreadId) -> crate::beside_view::BesideTrust {
        match self.trusts.get(thread_id.as_str()).copied().unwrap_or_default() {
            Trust::Ask => crate::beside_view::BesideTrust::Ask,
            Trust::Files => crate::beside_view::BesideTrust::Files,
            Trust::All => crate::beside_view::BesideTrust::Bypass,
        }
    }

    fn beside_messages_of(&self, thread_id: &ThreadId) -> Vec<crate::beside_view::BesideMessage> {
        let Ok(entries) = self.ledger.entries_without_tool_texts(thread_id) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .filter_map(|e| match e.body {
                Body::Message { role, text, model, .. } => Some(crate::beside_view::BesideMessage {
                    role: match role {
                        Writer::User => crate::beside_view::BesideRole::User,
                        Writer::Assistant => crate::beside_view::BesideRole::Assistant,
                    },
                    text,
                    model_badge: model.map(|m| self.model_name(&m).to_string()),
                }),
                _ => None,
            })
            .collect()
    }

    fn beside_questions_of(&self, thread_id: &ThreadId) -> Vec<crate::beside_view::BesideQuestion> {
        self.attention
            .pending()
            .into_iter()
            .filter(|w| &w.thread == thread_id)
            .map(|w| crate::beside_view::BesideQuestion {
                id: w.id,
                ask_id: w.ask_id,
                sentence: w.sentence,
                detail: w.detail,
                choices: w
                    .choices
                    .into_iter()
                    .map(|c| crate::beside_view::BesideChoice { id: c.id, label: c.label })
                    .collect(),
                show_extra_deny: matches!(w.reason, ks_code_core::attention::Reason::Question),
            })
            .collect()
    }

    fn sync_beside_if_open(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) {
        let Some(view) = self.beside_view.clone() else { return };
        if view.read(cx).thread_id != *thread_id {
            return;
        }
        let messages = self.beside_messages_of(thread_id);
        let questions = self.beside_questions_of(thread_id);
        let running = self.running.contains_key(thread_id.as_str());
        let trust = self.beside_trust_of(thread_id);
        let models = self.available_model_choices();
        let current_model = self
            .ledger
            .thread(thread_id)
            .ok()
            .flatten()
            .and_then(|t| t.model)
            .or_else(|| self.default_model());
        let current_id = current_model.as_ref().map(crate::project_form_view::model_ref_id);
        let current_label = current_model.as_ref().map(|m| self.model_name(m).to_string()).unwrap_or_default();
        view.update(cx, |v, cx| {
            v.set_messages(messages, cx);
            v.set_questions(questions, cx);
            v.set_running(running, cx);
            v.sync_trust(trust, cx);
            v.set_models(models, current_id, current_label, cx);
        });
    }

    fn sync_beside_text(&mut self, thread_id: &ThreadId, chunk: &str, cx: &mut Context<Self>) {
        let Some(view) = self.beside_view.clone() else { return };
        if view.read(cx).thread_id != *thread_id {
            return;
        }
        let badge = self
            .running
            .get(thread_id.as_str())
            .map(|r| self.model_name(&r.turn.model).to_string());
        view.update(cx, |v, cx| v.append_text_chunk(chunk, badge, cx));
    }

    fn sync_beside_focus(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.beside_view.clone() else { return };
        let focused = self.side_layout.active_pane == crate::beside_view::ActivePane::Beside;
        view.update(cx, |v, cx| v.set_focused_side(focused, cx));
    }

    fn open_beside(&mut self, thread_id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            self.show(thread_id, window, cx);
            return;
        }
        if self.open.as_ref().is_some_and(|t| &t.id == thread_id) {
            return;
        }
        let title = self
            .projects
            .iter()
            .flat_map(|(_, ts)| ts.iter())
            .find(|t| &t.id == thread_id)
            .map(|t| self.title_of(&t.title).to_string())
            .unwrap_or_else(|| self.language().t("thread.untitled").to_string());
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let lang = self.language();
        let tid = thread_id.clone();
        let view = cx.new(|cx| crate::beside_view::BesideView::new(tid.clone(), title, dark, lang, cx));
        let sub = cx.subscribe(&view, |this, _, event: &crate::beside_view::BesideEvent, cx| {
            match event {
                crate::beside_view::BesideEvent::Focus(_) => {
                    this.side_layout.select_pane(crate::beside_view::ActivePane::Beside);
                    this.sync_beside_focus(cx);
                }
                crate::beside_view::BesideEvent::Send { thread_id, text } => {
                    this.codesweep_sent_threads.remove(thread_id.as_str());
                    this.on_user_sent_for_suggestion(thread_id, text, cx);
                    if this.running.contains_key(thread_id.as_str()) {
                        this.note_turn_origin(thread_id, false, text);
                        this.deliver_or_queue_for_thread(thread_id, text.clone(), crate::queue_view::QueueKind::NextStep, cx);
                        this.sync_beside_if_open(thread_id, cx);
                    } else if let Some(model) = this
                        .ledger
                        .thread(thread_id)
                        .ok()
                        .flatten()
                        .and_then(|t| t.model)
                        .or_else(|| this.default_model())
                    {
                        this.note_turn_origin(thread_id, true, text);
                        let mode = this.modes.get(thread_id.as_str()).copied().unwrap_or_default();
                        if this.begin_on(thread_id, text, &model, mode, cx) {
                            this.sync_beside_if_open(thread_id, cx);
                        }
                    }
                }
                crate::beside_view::BesideEvent::Stop(thread_id) => {
                    this.stop_thread(thread_id, cx);
                    this.sync_beside_if_open(thread_id, cx);
                }
                crate::beside_view::BesideEvent::Answer { thread_id, question_id, ask_id, allow, choice_id, choice } => {
                    let target = this
                        .attention
                        .pending()
                        .into_iter()
                        .find(|r| {
                            &r.thread == thread_id
                                && (r.id == *question_id
                                    || (ask_id.is_some() && r.ask_id.as_deref() == ask_id.as_deref()))
                        });
                    if let Some(waiting) = target {
                        let reply = if waiting.reason == ks_code_core::attention::Reason::Question {
                            if let Some(ch) = choice {
                                AnswerReply::Text(ch.clone())
                            } else if *allow {
                                AnswerReply::AllowOnce
                            } else {
                                AnswerReply::Deny
                            }
                        } else if let Some(cid) = choice_id.as_deref() {
                            ks_code_core::attention::parse_waiting_reply(cid, Some(&waiting)).unwrap_or(AnswerReply::Deny)
                        } else if *allow {
                            AnswerReply::AllowOnce
                        } else {
                            AnswerReply::Deny
                        };
                        let _ = this.answer_attention_from_at(&waiting.id, reply, Self::current_answer_from(), ks_code_core::attention::now_ms(), cx);
                        this.sync_beside_if_open(thread_id, cx);
                    }
                }
                crate::beside_view::BesideEvent::SetModel { thread_id, model_id } => {
                    if let Some(model) = crate::project_form_view::parse_model_ref_id(model_id)
                        && this.may_write()
                    {
                        let switched = this.ledger.switch_model(thread_id, &model);
                        this.ok(switched);
                        this.sync_beside_if_open(thread_id, cx);
                    }
                }
                crate::beside_view::BesideEvent::SetTrust { thread_id, trust } => {
                    let prev = this.trusts.get(thread_id.as_str()).copied().unwrap_or_default();
                    let next = match trust {
                        crate::beside_view::BesideTrust::Ask => Trust::Ask,
                        crate::beside_view::BesideTrust::Files => Trust::Files,
                        crate::beside_view::BesideTrust::Bypass => Trust::All,
                    };
                    if next == Trust::All && prev != Trust::All {
                        this.bypass_confirm = Some(thread_id.clone());
                    } else {
                        this.bypass_confirm = None;
                        this.trusts.insert(thread_id.0.clone(), next);
                        if prev == Trust::All && next != Trust::All {
                            ks_code_core::journal::record_permission_event("bypass-off");
                            if let Some(running) = this.running.get_mut(thread_id.as_str()) {
                                running.turn.revoke_bypass_approvals();
                            }
                        }
                        if this.running.contains_key(thread_id.as_str()) {
                            this.allow_trusted(thread_id);
                            if let Some(waker) = this.running.get_mut(thread_id.as_str()).and_then(|r| r.decided.take()) {
                                waker.wake();
                            }
                        }
                    }
                    let label = this.trusts.get(thread_id.as_str()).copied().unwrap_or_default().word().to_string();
                    this.door_broadcast(ks_code_core::door::DoorDeltaKind::TrustChanged { thread_id: thread_id.clone(), trust_label: label }, Some(thread_id.clone()));
                    this.sync_beside_if_open(thread_id, cx);
                }
                crate::beside_view::BesideEvent::Close(closed_id) => {
                    let id = closed_id.0.clone();
                    this.cancel_suggestion_for(&id, cx);
                    this.beside_view = None;
                    this.beside_thread_id = None;
                    this.side_layout.select_pane(crate::beside_view::ActivePane::Primary);
                }
            }
            cx.notify();
        });
        self._subscriptions.push(sub);
        self.beside_thread_id = Some(tid.clone());
        self.beside_view = Some(view);
        self.project_form = None;
        self.chain_view = None;
        self.changes_view = None;
        self.wide_board_shown = false;
        self.settings_shown = false;
        self.logs_page.shown = false;
        self.side_layout.select_pane(crate::beside_view::ActivePane::Beside);
        self.sync_beside_if_open(&tid, cx);
        self.sync_beside_focus(cx);
        cx.notify();
    }

    fn mail_chat_info_all(&self) -> Vec<ks_code_core::mail::ChatInfo> {
        self.projects
            .iter()
            .flat_map(|(p, ts)| {
                ts.iter().map(move |t| {
                    let trust = match self.trusts.get(t.id.as_str()).copied().unwrap_or_default() {
                        Trust::Ask => ks_code_core::mail::MailTrust::AskFirst,
                        Trust::Files => ks_code_core::mail::MailTrust::AllowFileChanges,
                        Trust::All => ks_code_core::mail::MailTrust::Bypass,
                    };
                    let mode = match self
                        .running
                        .get(t.id.as_str())
                        .map(|r| r.turn.mode)
                        .unwrap_or_else(|| self.modes.get(t.id.as_str()).copied().unwrap_or_default())
                    {
                        m if m.may_change() => ks_code_core::mail::MailMode::Write,
                        _ => ks_code_core::mail::MailMode::Read,
                    };
                    let state = if self.running.contains_key(t.id.as_str()) {
                        if self.attention.pending().iter().any(|w| w.thread == t.id) {
                            ks_code_core::mail::ChatState::WaitingForPerson
                        } else {
                            ks_code_core::mail::ChatState::Working
                        }
                    } else {
                        ks_code_core::mail::ChatState::Idle
                    };
                    ks_code_core::mail::ChatInfo {
                        thread: t.id.clone(),
                        project: p.id.clone(),
                        title: self.title_of(&t.title).to_string(),
                        private: t.private,
                        archived: false,
                        state,
                        rights: ks_code_core::mail::MailRights { mode, trust },
                        agreed_providers: t.model.as_ref().map(|m| vec![m.provider.clone()]).unwrap_or_default(),
                        reading_provider: t.model.as_ref().map(|m| m.provider.clone()).unwrap_or_default(),
                    }
                })
            })
            .collect()
    }

    fn handle_mail_tool_call(&mut self, sender_tid: &ThreadId, call_id: &str, tool_name: &str, input: &serde_json::Value, cx: &mut Context<Self>) -> Option<String> {
        let all = self.mail_chat_info_all();
        let Some(sender) = all.iter().find(|c| &c.thread == sender_tid) else {
            return Some("Sender conversation not found.".into());
        };
        if tool_name == ks_code_core::mail::LIST_CHATS.name {
            let listed = self.mailbox.list_chats(sender, &all);
            return Some(serde_json::to_string(&listed).unwrap_or_else(|_| "[]".into()));
        }
        if tool_name == ks_code_core::mail::MESSAGE_CHAT.name {
            let parsed = match ks_code_core::mail::parse_message_chat(input) {
                Ok(p) => p,
                Err(e) => return Some(e.to_string()),
            };
            let Some(receiver) = all.iter().find(|c| c.thread == parsed.to_thread) else {
                return Some("Target conversation not found.".into());
            };
            let req = ks_code_core::mail::SendMailRequest {
                sender,
                receiver,
                kind: parsed.kind,
                body: &parsed.body,
                origin_thread: Some(&sender.thread),
                now_ms: ks_code_core::attention::now_ms(),
            };
            let receiver_tid = receiver.thread.clone();
            return Some(match self.mailbox.send_mail(req) {
                Ok(ks_code_core::mail::SendOutcome::Sent { message_id, .. }) => {
                    let pending_msg = self
                        .mailbox
                        .pending_for(&receiver_tid)
                        .into_iter()
                        .find(|m| m.id == message_id);
                    if let Some(msg) = pending_msg
                        && self.running.contains_key(receiver_tid.as_str())
                    {
                        let formatted = ks_code_core::mail::MailBox::format_message(&msg);
                        if let Some(running) = self.running.get_mut(receiver_tid.as_str())
                            && running.turn.supports_tell()
                            && running.turn.tell(&formatted)
                        {
                            self.record_mid_turn_tell(&receiver_tid, &formatted, cx);
                            let _ = self.mailbox.mark_delivered(&message_id, ks_code_core::attention::now_ms());
                            return Some(format!("Delivered to running conversation ({message_id})."));
                        }
                        self.queued_mail_after_turn.insert(message_id.clone());
                        return Some(format!("Queued for delivery when conversation finishes ({message_id})."));
                    }
                    format!("Sent ({message_id}).")
                }
                Ok(ks_code_core::mail::SendOutcome::WaitingCard { message_id, from_title, .. }) => {
                    format!("Queued as waiting card from \"{from_title}\" ({message_id}).")
                }
                Err(e) => e.to_string(),
            });
        }
        if tool_name == ks_code_core::mail::WAIT_CHAT.name {
            return match ks_code_core::mail::parse_wait_chat(input) {
                Ok(w) => {
                    let busy = self.running.contains_key(w.thread.as_str());
                    if busy {
                        let wait_ms = w.timeout_secs.clamp(1, 30) * 1000;
                        let deadline = ks_code_core::attention::now_ms().saturating_add(wait_ms);
                        self.pending_mail_waits.push((sender_tid.clone(), call_id.to_owned(), w.thread, deadline));
                        None
                    } else {
                        Some("Conversation is idle.".into())
                    }
                }
                Err(e) => Some(e.to_string()),
            };
        }
        Some("Unknown mail tool.".into())
    }

    fn deliver_pending_mail_for(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.running.contains_key(thread.as_str()) {
            return;
        }
        let Some(msg) = self
            .mailbox
            .pending_for(thread)
            .into_iter()
            .find(|m| m.state == ks_code_core::mail::MailState::Pending && self.queued_mail_after_turn.contains(&m.id))
        else {
            return;
        };
        let formatted = ks_code_core::mail::MailBox::format_message(&msg);
        if let Some(model) = self
            .ledger
            .thread(thread)
            .ok()
            .flatten()
            .and_then(|t| t.model)
            .or_else(|| self.default_model())
        {
            let mode = self.modes.get(thread.as_str()).copied().unwrap_or_default();
            if self.begin_on(thread, &formatted, &model, mode, cx) {
                self.queued_mail_after_turn.remove(&msg.id);
                let _ = self.mailbox.mark_delivered(&msg.id, ks_code_core::attention::now_ms());
            }
        }
    }

    fn resolve_mail_waits_for(&mut self, target: &ThreadId) {
        let mut keep = Vec::new();
        let waits = std::mem::take(&mut self.pending_mail_waits);
        for (sender, call_id, wait_target, deadline) in waits {
            if &wait_target == target {
                if let Some(running) = self.running.get_mut(sender.as_str()) {
                    let _ = running.turn.answer_person_ask(&call_id, "Conversation finished its turn.");
                }
            } else {
                keep.push((sender, call_id, wait_target, deadline));
            }
        }
        self.pending_mail_waits = keep;
    }

    fn resolve_expired_mail_waits(&mut self) {
        let now = ks_code_core::attention::now_ms();
        let mut keep = Vec::new();
        let waits = std::mem::take(&mut self.pending_mail_waits);
        for (sender, call_id, wait_target, deadline) in waits {
            if !self.running.contains_key(wait_target.as_str()) {
                if let Some(running) = self.running.get_mut(sender.as_str()) {
                    let _ = running.turn.answer_person_ask(&call_id, "Conversation finished its turn.");
                }
            } else if now >= deadline {
                if let Some(running) = self.running.get_mut(sender.as_str()) {
                    let _ = running.turn.answer_person_ask(&call_id, "Still working (timed out waiting).");
                }
            } else {
                keep.push((sender, call_id, wait_target, deadline));
            }
        }
        self.pending_mail_waits = keep;
    }

    fn mail_waiting_card(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let open_tid = self.open.as_ref()?.id.clone();
        let pending = self.mailbox.pending_for(&open_tid);
        let msg = pending.into_iter().next()?;
        let label = l.with("mail.waiting_card", "name", &msg.from_title);
        let msg_for_start = msg.clone();
        Some(
            div()
                .id("mail-waiting-card")
                .role(Role::Status)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(c.accent)
                .bg(c.raised)
                .child(div().text_size(px(13.)).text_color(c.text).child(text!(label)))
                .child(
                    primary("mail-start", l.t("mail.start"), c).on_click(cx.listener(move |this, _, window, cx| {
                        let text = ks_code_core::mail::MailBox::format_message(&msg_for_start);
                        if let Some(open_tid) = this.open.as_ref().map(|t| t.id.clone()) {
                            if this.running.contains_key(open_tid.as_str()) {
                                // Either sent immediately via `tell` or persisted into the turn's queue: mark delivered
                                // so the card disappears and a second click cannot send it twice (Claude 10:25).
                                let _ = this.deliver_or_queue_for_thread(&open_tid, text, crate::queue_view::QueueKind::NextStep, cx);
                                let _ = this.mailbox.mark_delivered(&msg_for_start.id, ks_code_core::attention::now_ms());
                            } else if let Some(model) = this.model()
                                && this.begin(&text, &model, this.mode(), window, cx)
                            {
                                let _ = this.mailbox.mark_delivered(&msg_for_start.id, ks_code_core::attention::now_ms());
                            }
                        }
                        cx.notify();
                    })),
                )
                .into_any_element(),
        )
    }

    fn own_command_banner(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let open_id = self.open.as_ref().map(|t| t.id.0.clone())?;
        if let Some((cmd_text, cancel)) = self.running_own_command.get(&open_id).cloned() {
            let tid_stop = open_id.clone();
            return Some(
                div()
                    .id("own-command-running")
                    .role(Role::Status)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.raised)
                    .child(div().flex_1().min_w_0().truncate().font(code_font()).text_size(px(12.)).text_color(c.text).child(format!("Running: {cmd_text}")))
                    .child(button("own-command-stop", l.t("composer.stop"), c).border_color(c.warning).on_click(cx.listener(move |this, _, _, cx| {
                        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        this.running_own_command.remove(&tid_stop);
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        if let Some(local) = self.local_command_output.get(&open_id) {
            let tid_for_dismiss = open_id.clone();
            let weak = cx.entity().downgrade();
            return Some(crate::own_command::render_local_command_banner(local, c, l, move |_, cx| {
                let tid = tid_for_dismiss.clone();
                let _ = weak.update(cx, |this, cx| {
                    this.local_command_output.remove(&tid);
                    cx.notify();
                });
            }));
        }
        if self.own_command_show_notice {
            return Some(crate::own_command::render_share_notice(c, l));
        }
        None
    }

    /// Stores a pending provider consent for `new.thread` without overwriting another thread's consent.
    fn set_telling(&mut self, new: Telling) {
        let new_thread = new.thread.clone();
        if let Some(prev) = self.telling.replace(new)
            && prev.thread != new_thread
        {
            self.background_consents.insert(prev.thread.0.clone(), prev);
        }
    }

    /// Starts a turn of the open thread; false when it could not be written down.
    fn begin(&mut self, question: &str, model: &ModelRef, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return false };
        let ok = self.begin_on(&thread, question, model, mode, cx);
        if ok {
            self.set_title(window);
        }
        ok
    }

    /// Starts a turn strictly on `thread` (usable from background retries without touching `self.open`).
    fn begin_on(&mut self, thread: &ThreadId, question: &str, model: &ModelRef, mode: Mode, cx: &mut Context<Self>) -> bool {
        if !self.may_write() {
            cx.notify();
            return false;
        }
        // It would be cut off in a moment, also when the terminal asks.
        if self.updating.step.is_final() {
            self.error = Some(self.language().t("update.no_new_answer"));
            cx.notify();
            return false;
        }
        let untold = Turn::untold(&self.ledger, &self.providers, thread, model).map(|u| u.map(|(project, p)| (project, (p.known_as(), p.name.clone()))));
        match self.ok(untold) {
            None => return false,
            Some(Some((project, provider))) => {
                self.set_telling(Telling { thread: thread.clone(), project, provider, question: question.into(), model: model.clone(), mode, handover: None });
                cx.notify();
                return false;
            }
            Some(None) => {}
        }
        let helpers = self.settings_path.as_deref().and_then(Path::parent).and_then(|data| self.settings.helpers(data));
        let providers = self.providers.clone().with_helpers(helpers).with_connectors(self.settings.connectors);
        let providers = match self.data_folder() {
            Some(data) => providers.with_kept(&data, self.settings.memory(&data)).with_approver(approver(data)),
            None => providers,
        };
        let shared_store = self.helper_store(thread);
        if let Some(store) = &shared_store {
            let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            self.fallback_states.entry(thread.0.clone()).or_default().load_usage(guard.fallback_usage());
        }
        let fb_list = self.effective_fallback(thread).to_vec();
        if !fb_list.is_empty()
            && let Some((used, limit)) = self.fallback_states.get(thread.as_str()).and_then(|fb| fb.token_limit_reached(model, &fb_list))
        {
            self.fallback_notices.insert(thread.0.clone(), FallbackNotice::TokenLimitReached { model: model.clone(), used, limit });
            cx.notify();
            return false;
        }
        let mut effective_question = question.to_owned();
        let mut from_agy_swarm = false;
        let swarm_cfg = if self.swarm_ui.bar_open {
            let cfg = self.swarm_ui.current_config(Some(model));
            if let Some(c) = &cfg {
                if let Err(err) = swarm::validate_swarm_start(c, &self.providers) {
                    let msg = match err {
                        swarm::SwarmError::LeaderCannotStartHelpers { reason, .. } => self.language().t(reason.key()),
                        other => self.language().t(other.key()),
                    };
                    self.swarm_ui.error = Some(msg);
                    cx.notify();
                    return false;
                }
                self.swarm_ui.error = None;
                if swarm::is_antigravity_native_swarm(c) {
                    effective_question = ks_code_core::peer_review::swarm_antigravity_prompt(question);
                    from_agy_swarm = true;
                }
            }
            cfg
        } else {
            None
        };
        let approved_rules = match self.check_project_rules(thread) {
            Ok(docs) => docs,
            Err(pending) if !self.rules_skipped.contains(pending.0.as_str()) => {
                let (proj_id, found) = *pending;
                self.rules_pending.insert(
                    thread.0.clone(),
                    (
                        proj_id.clone(),
                        found,
                        Telling { thread: thread.clone(), project: proj_id, provider: (String::new(), String::new()), question: question.into(), model: model.clone(), mode, handover: None },
                    ),
                );
                cx.notify();
                return false;
            }
            Err(_) => Vec::new(),
        };
        let _ = self.try_auto_compact(thread, None, cx);
        let took_snapshot = if self.codesweep_ready()
            && let Some(pid) = self.ledger.thread(thread).ok().flatten().map(|t| t.project)
            && let Some(folder) = self.project_folder_of(&pid)
            && let Some(snap) = codesweep_glue::snapshot_uncommitted_files(&folder)
        {
            self.pre_answer_snapshots.insert(thread.0.clone(), snap);
            true
        } else {
            self.pre_answer_snapshots.remove(thread.as_str());
            false
        };
        let peer_note = self.peer_note_for_model(thread, model);
        let started = Turn::start_full_with_peer(&mut self.ledger, &providers, thread, &effective_question, model, mode, shared_store, swarm_cfg.clone(), approved_rules, peer_note);
        let Some(Some((mut turn, next))) = self.ok(started) else {
            if took_snapshot {
                self.pre_answer_snapshots.remove(thread.as_str());
            }
            cx.notify();
            return false;
        };
        if from_agy_swarm {
            self.antigravity_swarm_threads.insert(thread.0.clone(), Instant::now());
        } else if swarm_cfg.is_some() {
            self.peer_review.entry(thread.0.clone()).or_default().pending_from_swarm = true;
        }
        turn.set_fallback_list(fb_list);
        self.fallback_states.entry(thread.0.clone()).or_default().begin_answer();
        self.fallback_notices.remove(thread.as_str());
        // Cancel any running/shown suggestion for self-started turns (CodeSweep, mail, queue, Tasks in order)
        // without recording a miss. Human sends already ran `on_user_sent_for_suggestion` first.
        self.cancel_suggestion_for(thread.as_str(), cx);
        self.learn_words(question, cx);
        let undo_target = if mode.may_change()
            && let Some(data) = self.data_folder()
            && let Some(pid) = self.ledger.thread(thread).ok().flatten().map(|t| t.project)
            && let Some(folder) = self.project_folder_of(&pid)
            && let Some(turn_seq) = self.ledger.entries_without_tool_texts(thread).ok().and_then(|es| {
                es.into_iter().rev().find_map(|e| match e.body {
                    Body::Message { role: Writer::User, .. } => Some(e.seq),
                    _ => None,
                })
            })
        {
            Some((data, turn_seq, folder))
        } else {
            None
        };
        if let Next::Ask(..) = next {
            if let Some((data, turn_seq, folder)) = undo_target {
                // Point 1: run `snapshot_before_turn` off the UI thread; start the agent only after it finishes.
                let tid = thread.0.clone();
                let folder_bg = folder.clone();
                let thread_for_ask = thread.clone();
                let undo_ctx = Some((turn_seq, folder));
                let bg = cx.background_executor().spawn(async move {
                    ks_code_core::undo_store::snapshot_before_turn(&data, &tid, turn_seq, &folder_bg)
                });
                let launch = cx.spawn(async move |this, cx| {
                    let meta = bg.await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(running) = this.running.get_mut(thread_for_ask.as_str()) else {
                            return;
                        };
                        let ok_git = matches!(meta, Ok(m) if !m.no_git);
                        if !ok_git {
                            running.undo_ctx = None;
                        }
                        let ask_task = this.ask(thread_for_ask.clone(), next, cx);
                        if let Some(running) = this.running.get_mut(thread_for_ask.as_str()) {
                            running._task = ask_task;
                        }
                    });
                });
                self.gate_logs.insert(thread.0.clone(), turn.gates());
                self.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx, _task: launch });
            } else {
                let task = self.ask(thread.clone(), next, cx);
                self.gate_logs.insert(thread.0.clone(), turn.gates());
                self.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: task });
            }
        } else if let Some((data, turn_seq, folder)) = undo_target {
            let tid = thread.0.clone();
            cx.background_executor()
                .spawn(async move {
                    if let Ok(m) = ks_code_core::undo_store::snapshot_before_turn(&data, &tid, turn_seq, &folder)
                        && !m.no_git
                    {
                        let _ = ks_code_core::undo_store::snapshot_after_turn(&data, &tid, turn_seq, &folder);
                    }
                })
                .detach();
        }
        let trust_label = self.trusts.get(thread.as_str()).copied().unwrap_or_default().word().to_string();
        self.door_broadcast(
            ks_code_core::door::DoorDeltaKind::TurnStarted {
                thread_id: thread.clone(),
                model: Some(self.model_name(model).to_string()),
                trust_label,
            },
            Some(thread.clone()),
        );
        self.reload_sidebar();
        if self.is_open(thread) {
            self.reload_thread();
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to_end();
        }
        cx.notify();
        true
    }

    /// The person knows where the question goes: it is sent (strictly for the open conversation).
    fn told(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_write() {
            return cx.notify();
        }
        let Some(open_id) = self.open.as_ref().map(|t| t.id.0.clone()) else { return };
        let taken = if self.telling.as_ref().is_some_and(|t| t.thread.0 == open_id) {
            self.telling.take()
        } else {
            self.background_consents.remove(&open_id)
        };
        let Some(t) = taken else { return };
        if t.thread.0 != open_id {
            return;
        }
        let agreed = self.ledger.agree(&t.project, &t.provider.0);
        if self.ok(agreed).is_some() {
            self.refresh_agreed_for(&t.thread, &t.project);
            if let Some(target) = t.handover {
                self.execute_handover(target, t.model, window, cx);
            } else if self.begin(&t.question, &t.model, t.mode, window, cx) {
                self.composer.update(cx, |f, cx| {
                    if f.text() == t.question {
                        f.set("", cx);
                    }
                });
            }
        }
    }

    /// Whether other chats may know of the open thread.
    fn switch_private(&mut self, cx: &mut Context<Self>) {
        let Some((id, private)) = self.open.as_ref().map(|t| (t.id.clone(), t.private)) else { return };
        if self.may_write() {
            let done = self.ledger.set_private(&id, !private);
            self.ok(done);
            self.reload_sidebar();
            self.reload_thread();
        }
        cx.notify();
    }

    // ---- Modes ----

    /// What the next question of the open thread is.
    fn mode(&self) -> Mode {
        let chosen = self.open.as_ref().and_then(|t| self.modes.get(t.id.as_str())).copied();
        chosen.unwrap_or(self.standing.mode)
    }

    /// The plan that is shown becomes the thread's spec, and the thread's model starts to build it.
    fn approve_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(model), None) = (self.open.as_ref().map(|t| t.id.clone()), self.model(), self.open_turn()) else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let approved = self.ledger.approve_plan(&thread);
        if self.ok(approved).is_some() {
            self.modes.remove(thread.as_str());
            let question = self.language().t("plan.build_question");
            self.begin(&question, &model, Mode::Build, window, cx);
        }
        cx.notify();
    }

    /// The thread's model turns the plan that is shown into a spec. The plan stays as it is.
    fn generate_spec(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(model), None) = (self.open.as_ref().map(|t| t.id.clone()), self.model(), self.open_turn()) else { return };
        let question = self.language().t("spec.question");
        if self.begin(&question, &model, Mode::Spec, window, cx) {
            self.modes.remove(thread.as_str());
        }
    }

    /// The spec that is shown is locked into the ledger and the project, and built if the person wants that now.
    fn lock_spec(&mut self, build: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), None) = (self.open.as_ref().map(|t| t.id.clone()), self.open_turn()) else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let locked = self.ledger.lock_spec(&thread);
        if self.ok(locked).is_some() {
            self.modes.remove(thread.as_str());
            if let (true, Some(model)) = (build, self.model()) {
                let question = self.language().t("spec.build_question");
                self.begin(&question, &model, Mode::Build, window, cx);
            }
        }
        self.reload_thread();
        cx.notify();
    }

    /// Shows what the waiting spec changes in the file of the locked one. Nothing is written.
    pub fn compare_spec(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let change = self.ledger.spec_change(&thread);
        self.spec_change = self.ok(change).flatten();
        cx.notify();
    }

    /// The person has seen what changes: the waiting spec takes the place of the locked one.
    fn update_spec(&mut self, build: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), None) = (self.open.as_ref().map(|t| t.id.clone()), self.open_turn()) else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let Some(seen) = self.spec_change.take() else { return };
        let updated = self.ledger.update_spec(&thread, &seen);
        if self.ok(updated).is_some() {
            self.modes.remove(thread.as_str());
            if let (true, Some(model)) = (build, self.model()) {
                let question = self.language().t("spec.build_question");
                self.begin(&question, &model, Mode::Build, window, cx);
            }
        }
        self.reload_thread();
        cx.notify();
    }

    pub(in crate::shell) fn set_peer_reviewer(&mut self, target: Option<ModelRef>) {
        match target {
            None => {
                self.settings.peer_reviewer = None;
                self.settings.peer_partner = None;
            }
            Some(rev) => {
                self.settings.peer_partner = self.model().filter(|m| m != &rev);
                self.settings.peer_reviewer = Some(rev);
            }
        }
    }

    pub(in crate::shell) fn effective_reviewer_for(&self, chat_model: Option<&ModelRef>) -> Option<ModelRef> {
        let rev = self.settings.peer_reviewer.as_ref()?;
        if chat_model != Some(rev) {
            return Some(rev.clone());
        }
        let partner = self.settings.peer_partner.as_ref()?;
        if partner != rev && self.providers.find(partner).is_some() && self.providers.is_ready(partner) {
            Some(partner.clone())
        } else {
            None
        }
    }

    /// Who reviews the last answer: the effective peer reviewer for the last author model when
    /// available (supporting symmetric A <-> B chats via `peer_partner`), else `providers.reviewer()`.
    fn reviewer(&self) -> Option<ModelRef> {
        let last_author = self.entries.iter().rev().find_map(|e| match &e.body {
            Body::Message { model: Some(m), .. } => Some(m),
            _ => None,
        });
        if let Some(target) = self.effective_reviewer_for(last_author)
            && self.providers.find(&target).is_some()
        {
            return Some(target);
        }
        self.providers.reviewer(&self.entries)
    }

    fn review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(model), None) = (self.reviewer(), self.open_turn()) else { return };
        let question = self.language().t("review.question");
        self.begin(&question, &model, Mode::Review, window, cx);
    }

    fn peer_note_for_model(&self, thread: &ThreadId, model: &ModelRef) -> Option<String> {
        if let Some(st) = self.peer_review.get(thread.as_str())
            && st.machine.is_active()
            && let (Some(main), Some(r)) = (&st.main_model, &st.reviewer_model)
        {
            let other = if model == r { main } else { r };
            if other != model {
                return Some(ks_code_core::peer_review::peer_note(self.model_name(other).as_ref()));
            }
        }
        let rev = self.effective_reviewer_for(Some(model))?;
        if &rev != model {
            Some(ks_code_core::peer_review::peer_note(self.model_name(&rev).as_ref()))
        } else {
            None
        }
    }

    fn interrupt_peer_review(&mut self, thread: &ThreadId) {
        if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
            st.machine.on_human_message();
            st.pending_from_swarm = false;
            st.interrupted = true;
            st.unavailable_notice = None;
        }
    }

    fn clear_peer_review_interrupted(&mut self, thread: &ThreadId) {
        if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
            st.interrupted = false;
        }
    }

    fn stop_peer_review(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
            st.machine.on_stop();
            st.pending_from_swarm = false;
            st.interrupted = true;
        }
        self.stop_thread(&thread, cx);
        cx.notify();
    }

    fn is_write_or_command_tool(name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        if matches!(
            n.as_str(),
            "read_file"
                | "view_file"
                | "read"
                | "list"
                | "list_dir"
                | "list_files"
                | "ls"
                | "search"
                | "glob"
                | "grep"
                | "find"
                | "read_chat"
                | "ask_person"
                | "journal"
                | "add_to_journal"
                | "mail"
                | "send_mail"
                | "check_mail"
                | "wait_workers"
                | "status"
                | "diff"
                | "git_status"
                | "git_diff"
                | "git_log"
        ) {
            return false;
        }
        [
            "write",
            "edit",
            "patch",
            "create",
            "delete",
            "remove",
            "rename",
            "move",
            "mkdir",
            "bash",
            "shell",
            "command",
            "run_",
            "exec",
            "terminal",
            "apply_patch",
            "replace",
        ]
        .iter()
        .any(|kw| n.contains(kw))
    }

    fn turn_changed_files_heuristic(&self, thread: &ThreadId) -> bool {
        let Ok(entries) = self.ledger.entries_without_tool_texts(thread) else { return false };
        for e in entries.iter().rev() {
            match &e.body {
                Body::Message { role: Writer::User, .. } => break,
                Body::Tool { name, .. } if Self::is_write_or_command_tool(name) => return true,
                _ => {}
            }
        }
        false
    }

    fn last_assistant_text(&self, thread: &ThreadId) -> String {
        self.ledger
            .entries_without_tool_texts(thread)
            .ok()
            .and_then(|es| {
                es.into_iter().rev().find_map(|e| match e.body {
                    Body::Message { role: Writer::Assistant, text, .. } => Some(text),
                    _ => None,
                })
            })
            .unwrap_or_default()
    }

    fn mark_last_user_karya_started(&mut self, thread: &ThreadId) {
        if let Some(seq) = self.ledger.entries_without_tool_texts(thread).ok().and_then(|es| {
            es.into_iter().rev().find_map(|e| match e.body {
                Body::Message { role: Writer::User, .. } => Some(e.seq),
                _ => None,
            })
        }) {
            self.karya_started_messages.insert((thread.0.clone(), seq));
        }
    }

    fn advance_peer_review(&mut self, thread: &ThreadId, finished_model: &ModelRef, was_agy_swarm: bool, git_changed: Option<bool>, cx: &mut Context<Self>) -> bool {
        use ks_code_core::peer_review::{ReviewAction, ReviewPhase};
        // Queued human messages always take priority over automated peer review.
        let has_queued_human = !self.unrestored_queue_threads.contains(thread.as_str())
            && !self.message_queue.for_thread(thread.as_str()).is_empty();
        if has_queued_human {
            self.interrupt_peer_review(thread);
            return false;
        }
        let active_phase = self.peer_review.get(thread.as_str()).map(|s| s.machine.phase().clone()).unwrap_or(ReviewPhase::Idle);
        match active_phase {
            ReviewPhase::Reviewing { .. } => {
                let text = self.last_assistant_text(thread);
                let rev_name = self.model_name(finished_model).to_string();
                let action = self.peer_review.entry(thread.0.clone()).or_default().machine.on_review_finished(&text, &rev_name);
                match action {
                    ReviewAction::StartMainResponse { prompt, .. } => {
                        let main = self.peer_review.get(thread.as_str()).and_then(|s| s.main_model.clone()).unwrap_or_else(|| finished_model.clone());
                        // Preserve the chat's own mode so read-only / Plan / Spec chats never gain write rights.
                        let mode = self.modes.get(thread.as_str()).copied().unwrap_or_default();
                        if self.begin_on(thread, &prompt, &main, mode, cx) {
                            self.mark_last_user_karya_started(thread);
                            return true;
                        }
                    }
                    ReviewAction::NeedsYouCard { review_text, main_response_text, .. } => {
                        let project = self.ledger.thread(thread).ok().flatten().map(|t| t.project).unwrap_or_else(|| ProjectId(String::new()));
                        let mut detail = review_text;
                        if let Some(resp) = main_response_text.filter(|s| !s.trim().is_empty()) {
                            detail.push_str("\n\n---\n\n");
                            detail.push_str(&resp);
                        }
                        let _ = self.attention.push_review(
                            project,
                            thread.clone(),
                            format!("peer-review-{}", ks_code_core::attention::now_ms()),
                            "Peer review has open items — needs you".into(),
                            detail,
                            ks_code_core::attention::now_ms(),
                        );
                        self.refresh_needs_you_badge();
                        self.sync_badge_title(cx);
                    }
                    _ => {}
                }
                false
            }
            ReviewPhase::MainResponding { .. } => {
                let text = self.last_assistant_text(thread);
                let main_name = self.model_name(finished_model).to_string();
                let (action, rev_model) = {
                    let st = self.peer_review.entry(thread.0.clone()).or_default();
                    (st.machine.on_main_response_finished(&text, &main_name), st.reviewer_model.clone())
                };
                if let ReviewAction::StartReview { prompt, .. } = action {
                    let Some(rev) = rev_model else { return false };
                    let rev_name = self.model_name(&rev).to_string();
                    if self.providers.find(&rev).is_none() || !self.providers.is_ready(&rev) {
                        if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
                            st.machine.on_reviewer_unavailable(&rev_name, None);
                            st.unavailable_notice = Some((rev_name, None));
                        }
                        return false;
                    }
                    if self.begin_on(thread, &prompt, &rev, Mode::Review, cx) {
                        self.mark_last_user_karya_started(thread);
                        return true;
                    }
                }
                false
            }
            ReviewPhase::Idle => {
                if self.peer_review.get(thread.as_str()).is_some_and(|s| s.interrupted) {
                    return false;
                }
                let from_swarm = was_agy_swarm || self.peer_review.get_mut(thread.as_str()).is_some_and(|s| std::mem::take(&mut s.pending_from_swarm));
                let Some(rev) = self.effective_reviewer_for(Some(finished_model)) else { return false };
                if &rev == finished_model {
                    return false;
                }
                let changed_files = git_changed.unwrap_or_else(|| self.turn_changed_files_heuristic(thread));
                let main_name = self.model_name(finished_model).to_string();
                let action = {
                    let st = self.peer_review.entry(thread.0.clone()).or_default();
                    st.unavailable_notice = None;
                    st.main_model = Some(finished_model.clone());
                    st.reviewer_model = Some(rev.clone());
                    st.machine.start_if_due(changed_files, from_swarm, &main_name)
                };
                if let ReviewAction::StartReview { prompt, .. } = action {
                    let rev_name = self.model_name(&rev).to_string();
                    if self.providers.find(&rev).is_none() || !self.providers.is_ready(&rev) {
                        if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
                            st.machine.on_reviewer_unavailable(&rev_name, None);
                            st.unavailable_notice = Some((rev_name, None));
                        }
                        return false;
                    }
                    if self.begin_on(thread, &prompt, &rev, Mode::Review, cx) {
                        self.mark_last_user_karya_started(thread);
                        return true;
                    }
                }
                false
            }
        }
    }

    fn peer_review_banner(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let open = self.open.as_ref()?;
        if let Some(started_at) = self.antigravity_swarm_threads.get(open.id.as_str()) {
            let secs = started_at.elapsed().as_secs();
            let text = SharedString::from(format!("{} · {secs}s", crate::peer_review_view::antigravity_own_agents_label(l)));
            return Some(
                div()
                    .id("swarm-antigravity-running")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .flex()
                    .items_center()
                    .px_3()
                    .py_1p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_size(px(13.))
                    .text_color(c.subtle)
                    .child(text)
                    .into_any_element(),
            );
        }
        let st = self.peer_review.get(open.id.as_str())?;
        if let Some((name, reason)) = &st.unavailable_notice {
            return Some(crate::peer_review_view::unavailable_notice_line("peer-review-unavailable", name, reason.as_deref(), l, c).into_any_element());
        }
        use ks_code_core::peer_review::{MAX_REVIEWS, ReviewPhase};
        match st.machine.phase() {
            ReviewPhase::Idle => None,
            ReviewPhase::Reviewing { round } => {
                let name = st.reviewer_model.as_ref().map_or_else(String::new, |m| self.model_name(m).to_string());
                Some(
                    crate::peer_review_view::peer_review_status_bar(
                        "peer-review-status",
                        &name,
                        *round,
                        MAX_REVIEWS,
                        crate::peer_review_view::PeerReviewPhase::Reviewing,
                        l,
                        c,
                        cx.listener(|this, _, _, cx| this.stop_peer_review(cx)),
                    )
                    .into_any_element(),
                )
            }
            ReviewPhase::MainResponding { round } => {
                let name = st.main_model.as_ref().map_or_else(String::new, |m| self.model_name(m).to_string());
                Some(
                    crate::peer_review_view::peer_review_status_bar(
                        "peer-review-status",
                        &name,
                        *round,
                        MAX_REVIEWS,
                        crate::peer_review_view::PeerReviewPhase::Responding,
                        l,
                        c,
                        cx.listener(|this, _, _, cx| this.stop_peer_review(cx)),
                    )
                    .into_any_element(),
                )
            }
        }
    }

    /// The person decides what the open thread's program asked. `id` is the question they saw.
    fn reply(&mut self, id: &str, reply: Reply, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        if let Some(running) = self.running.get_mut(open.as_str())
            && running.turn.decide(id, reply)
            && let Some(waker) = running.decided.take()
        {
            waker.wake();
        }
        cx.notify();
    }

    fn trust(&self) -> Trust {
        self.open.as_ref().and_then(|t| self.trusts.get(t.id.as_str())).copied().unwrap_or_default()
    }

    fn project_folder_of(&self, project: &ProjectId) -> Option<PathBuf> {
        self.projects
            .iter()
            .find(|(p, _)| &p.id == project)
            .and_then(|(p, _)| p.folder.as_deref())
            .map(PathBuf::from)
    }

    /// Loads the project's write policy (`"Only read"` roots, or `deny_all()` if the sealed file
    /// cannot be read). Returns `None` when no data folder or no `"Only read"` restriction exists.
    fn project_write_policy(&self, project: &ProjectId) -> Option<ks_code_core::files::WritePolicy> {
        let data = self.ledger.data_folder()?;
        match ks_code_core::projects_store::load(&self.ledger, data, project.as_str()) {
            Ok(file) => (!file.context.readonly_roots().is_empty()).then(|| file.context.write_policy()),
            Err(_) => Some(ks_code_core::files::WritePolicy::deny_all()),
        }
    }

    fn ask_kind_word(kind: AskKind) -> &'static str {
        match kind {
            AskKind::Command => "command",
            AskKind::Change => "change",
            AskKind::Helper => "helper",
            AskKind::TakeOver => "takeover",
            AskKind::Other => "other",
        }
    }

    fn read_clipboard_concealed_tags(&self) -> (Vec<String>, bool) {
        #[cfg(test)]
        {
            if let Some(reader) = &self.clipboard_tags_override {
                return reader();
            }
            (Vec::new(), false)
        }
        #[cfg(not(test))]
        {
            ks_code_cli::clipboard_tags::current_clipboard_concealed_tags()
        }
    }

    fn project_always_allows(&self, project: &ProjectId, folder: &str, command: &str) -> bool {
        let Some(data) = self.ledger.data_folder() else { return false };
        match ks_code_core::projects_store::load(&self.ledger, data, project.as_str()) {
            Ok(file) => file.context.is_command_always_allowed(folder, command),
            // Unreadable project file means: ask (never auto-allow).
            Err(_) => false,
        }
    }

    fn project_file_readable(&self, project: &ProjectId) -> bool {
        let Some(data) = self.ledger.data_folder() else { return false };
        ks_code_core::projects_store::load(&self.ledger, data, project.as_str()).is_ok()
    }

    fn save_always_allowed(&mut self, project: &ProjectId, folder: &str, command: &str) -> bool {
        let Some(data) = self.ledger.data_folder().map(Path::to_path_buf) else {
            return false;
        };
        let Ok(mut file) = ks_code_core::projects_store::load(&self.ledger, &data, project.as_str()) else {
            return false;
        };
        file.context.add_always_allowed(folder, command);
        if let Err(e) = ks_code_core::projects_store::save(&self.ledger, &data, project.as_str(), &file) {
            self.error = Some(e.to_string().into());
            return false;
        }
        ks_code_core::journal::record_permission_event("always-allowed");
        true
    }

    /// Unified permission check order for all agents (`D102`, `08:01`, `08:06`, `08:07`):
    /// 1. `"Only read"` / corrupt project file -> refuse immediately (even under Bypass).
    /// 2. Bypass (`Trust::All`) -> allow permissions including connectors, guarded, and helpers (via `approver`).
    /// 3. Always allowed -> exact `(folder, command)` match from project's sealed file (unguarded non-connector commands only).
    /// 4. One-shot late-answer permit -> consume exact `(thread, kind, what, detail)` match.
    /// 5. Ask the person.
    fn allow_trusted(&mut self, thread: &ThreadId) {
        let trust = self.trusts.get(thread.as_str()).copied().unwrap_or_default();
        let Some(project) = self.running.get(thread.as_str()).map(|r| r.turn.project().clone()) else {
            return;
        };
        let policy = self.project_write_policy(&project);
        let working_root = self.project_folder_of(&project);
        let folder_str = working_root.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let blocks_allow_files = match (&policy, &working_root) {
            (Some(p), Some(root)) => p.has_readonly_inside(root),
            (Some(p), None) => p.deny_all,
            _ => false,
        };
        loop {
            let Some(ask) = self.running.get(thread.as_str()).and_then(|r| r.turn.asked().cloned()) else {
                break;
            };
            // 1. Only read / corrupt project file always refuses first.
            if let Some(p) = &policy
                && let Err(reason) = p.check_ask(working_root.as_deref(), &ask)
            {
                if let Some(running) = self.running.get_mut(thread.as_str()) {
                    let _ = running.turn.deny_ask(&ask.id);
                }
                self.error = Some(reason.into());
                continue;
            }
            // 2. Bypass skips all permission asks (connectors, guarded, browser/computer via approver).
            if trust == Trust::All {
                let approved = self
                    .running
                    .get_mut(thread.as_str())
                    .is_some_and(|r| r.turn.allow_bypass(&ask.id));
                if approved {
                    // Drop any matching live pending row created before Bypass was turned on.
                    let stale_ids: Vec<String> = self
                        .attention
                        .pending()
                        .into_iter()
                        .filter(|w| &w.thread == thread && w.reason == Reason::Permission && !w.agent_stopped_waiting && w.ask_id.as_deref() == Some(ask.id.as_str()))
                        .map(|w| w.id)
                        .collect();
                    for sid in stale_ids {
                        let _ = self.attention.drop_pending(&sid);
                    }
                    continue;
                }
                break;
            }
            // 3. Always allowed exact command (never guarded, never connector, never non-empty detail).
            if ask.kind == AskKind::Command
                && ask.server.is_none()
                && !ask.is_guarded()
                && ask.detail.trim().is_empty()
                && !folder_str.is_empty()
                && self.project_always_allows(&project, &folder_str, &ask.what)
            {
                if let Some(running) = self.running.get_mut(thread.as_str()) {
                    let _ = running.turn.allow_remembered(&ask.id);
                }
                continue;
            }
            // 4. One-shot late-answer permit.
            if let Some(permit) = self.late_permits.get(thread.as_str())
                && permit.0 == Self::ask_kind_word(ask.kind)
                && permit.1 == ask.what
                && permit.2 == ask.detail
            {
                let (_, _, _, reply) = self.late_permits.remove(thread.as_str()).unwrap();
                if let Some(running) = self.running.get_mut(thread.as_str()) {
                    let _ = running.turn.decide(&ask.id, reply);
                }
                continue;
            }
            // 5. Trust::Files (only when no Only-read root lies inside the working folder).
            let effective_trust = if blocks_allow_files && trust == Trust::Files { Trust::Ask } else { trust };
            if !effective_trust.allows(&ask) {
                break;
            }
            if !self.running.get_mut(thread.as_str()).is_some_and(|r| r.turn.allow_beforehand(&ask.id)) {
                break;
            }
        }
    }

    /// Asks and reads the answer, always away from the window's thread, until the turn is over.
    fn ask(&self, thread: ThreadId, mut next: Next, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let background = cx.background_executor().clone();
            while let Next::Ask(adapter, mut request) = next {
                let opt_in = this
                    .update(cx, |this, _| {
                        let model_sees = this.providers.find(&request.model).is_some_and(|(_, d)| d.sees);
                        if let Some(data) = this.data_folder() {
                            ks_code_core::pictures::resolve_pictures_for_request(
                                &this.ledger,
                                &data,
                                &thread,
                                &mut request,
                                model_sees,
                            );
                        }
                        this.should_opt_in_suggestion(&thread, &request.model)
                    })
                    .unwrap_or(false);
                let ask_adapter = adapter.clone();
                let ask_model = request.model.clone();
                let asked = background
                    .spawn(async move {
                        if opt_in {
                            adapter.ask_with_suggestion(&request)
                        } else {
                            adapter.ask(&request)
                        }
                    })
                    .await;
                let mut answer = match asked {
                    Ok(answer) => answer,
                    Err(e) => {
                        match this.update(cx, |this, cx| this.failed(&thread, &e, None, 0, None, cx)) {
                            Ok(Some(retry)) => {
                                next = retry;
                                continue;
                            }
                            _ => return,
                        }
                    }
                };
                let (stopper, replier) = (answer.stopper(), answer.replier());
                let mut last_billed: u64 = 0;
                let mut cap_reached: Option<(u64, u64)> = None;
                let going_on = this.update(cx, |this, _| {
                    let running = this.running.get_mut(thread.as_str())?;
                    running.stopper = stopper;
                    running.turn.listen(replier);
                    Some(())
                });
                if !matches!(going_on, Ok(Some(()))) {
                    return;
                }
                next = loop {
                    // The program says nothing new before the person has decided, so no thread waits for it.
                    std::future::poll_fn(|task| {
                        let waits = this.update(cx, |this, _| {
                            this.allow_trusted(&thread);
                            let running = this.running.get_mut(thread.as_str()).filter(|r| r.turn.asked().is_some());
                            running.map(|r| r.decided = Some(task.waker().clone())).is_some()
                        });
                        if matches!(waits, Ok(true)) { Poll::Pending } else { Poll::Ready(()) }
                    })
                    .await;
                    let (same, piece) = background
                        .spawn(async move {
                            let piece = answer.next();
                            (answer, piece)
                        })
                        .await;
                    answer = same;
                    let cur_usage = answer.usage();
                    let cur_context = answer.context_tokens();
                    let cur_tok_s = answer.tokens_per_second();
                    let cur_billed = cur_usage.map_or(0, |u| u.billable_tokens());
                    let billed_delta = cur_billed.saturating_sub(last_billed);
                    if cur_billed > last_billed {
                        last_billed = cur_billed;
                    }
                    let (sugg_waiter, sugg_snap) = if opt_in && matches!(piece, Ok(None)) {
                        (answer.take_suggestion_waiter(), answer.take_whole_snapshot())
                    } else {
                        (None, None)
                    };
                    let speed_provider = ask_model.provider.clone();
                    let _ = this.update(cx, |this, _| {
                        if let Some(running) = this.running.get_mut(thread.as_str()) {
                            running.turn.note_live(cur_usage, cur_context);
                        }
                        if let Some(rate) = cur_tok_s
                            && rate.is_finite()
                            && rate > 0.0
                        {
                            this.model_speeds.insert(speed_provider, rate);
                        }
                    });
                    let after = this.update(cx, |this, cx| match piece {
                        Ok(Some(piece)) => {
                            let is_text = matches!(&piece, Delta::Text(_));
                            let is_tool = matches!(&piece, Delta::ToolCall { .. } | Delta::ToolStarted { .. } | Delta::Asks(_) | Delta::Uses(_));
                            if billed_delta > 0
                                && let Some(hit) = this.record_billable_delta(&thread, billed_delta)
                            {
                                // Keep remaining text of this already-paid round; prevent any tool or next round.
                                cap_reached = Some(hit);
                            }
                            if cap_reached.is_some() {
                                let stops_round = answer.stop_next_round();
                                if is_tool && !stops_round {
                                    // Adapter cannot block the next round itself: stop cleanly at the first tool piece.
                                    return this.complete(&thread, cur_usage, 0, cap_reached, cx).map(Some);
                                }
                                if !is_text {
                                    // Skip tool-starting pieces emitted in the same round after crossing the cap.
                                    return Some(None);
                                }
                            }
                            this.arrived(&thread, piece, cx).then_some(None)
                        }
                        Ok(None) => {
                            let ended_text = this
                                .running
                                .get(thread.as_str())
                                .is_some_and(|r| !r.turn.text.trim().is_empty());
                            let res = this.complete(&thread, cur_usage, billed_delta, cap_reached, cx);
                            if res.is_none() {
                                this.maybe_start_suggestion(
                                    &thread,
                                    ask_adapter.clone(),
                                    ask_model.clone(),
                                    sugg_waiter,
                                    sugg_snap,
                                    ended_text,
                                    cap_reached.is_some(),
                                    cx,
                                );
                            }
                            res.map(Some)
                        }
                        Err(e) => this.failed(&thread, &e, cur_usage, billed_delta, cap_reached, cx).map(Some),
                    });
                    match after {
                        Ok(Some(None)) => {}
                        Ok(Some(Some(next))) => break next,
                        // The turn is over, or the window is closed.
                        _ => return,
                    }
                };
            }
        })
    }

    /// False when the turn cannot go on.
    fn arrived(&mut self, thread: &ThreadId, piece: Delta, cx: &mut Context<Self>) -> bool {
        let Some(running) = self.running.get_mut(thread.as_str()) else { return false };
        let project = running.turn.project().clone();
        let is_text = matches!(piece, Delta::Text(_));
        let door_text = match &piece {
            Delta::Text(t) => Some(t.clone()),
            _ => None,
        };
        let tool_started_door = match &piece {
            Delta::ToolStarted { id, name, input } => Some((id.clone(), name.clone(), input.clone())),
            Delta::Uses(call) => Some((call.id.clone(), call.name.clone(), call.input.to_string())),
            _ => None,
        };
        let tool_ended_door = match &piece {
            Delta::ToolEnded { id, good, .. } => Some((id.clone(), *good)),
            _ => None,
        };
        let ask_snapshot = match &piece {
            Delta::Asks(a) => Some(a.clone()),
            _ => None,
        };
        let ask_gone_id = match &piece {
            Delta::AskGone(id) => Some(id.clone()),
            _ => None,
        };
        let ask_person_snapshot = match &piece {
            Delta::Uses(call) if call.name == ks_code_core::attention::ASK_PERSON.name => {
                ks_code_core::attention::parse_ask_person(&call.input).ok().map(|parsed| (call.id.clone(), parsed))
            }
            _ => None,
        };
        if matches!(piece, Delta::Text(_) | Delta::Uses(_) | Delta::Asks(_)) {
            self.in_flight_tells.remove(thread.as_str());
        }
        let mail_call_snapshot = match &piece {
            Delta::Uses(call) if ks_code_core::mail::MAIL_TOOLS.iter().any(|t| t.name == call.name) => {
                Some((call.id.clone(), call.name.clone(), call.input.clone()))
            }
            _ => None,
        };
        let journal_call_snapshot = match &piece {
            Delta::Uses(call) if call.name == ks_code_core::journal_entry::ADD_TO_JOURNAL.name => {
                ks_code_core::journal_entry::parse_add_to_journal(&call.input).ok()
            }
            _ => None,
        };
        let added = running.turn.add(&mut self.ledger, piece);
        let good = self.ok(added).is_some();
        let trust = self.trusts.get(thread.as_str()).copied().unwrap_or_default();
        let policy = self.project_write_policy(&project);
        let working_root = self.project_folder_of(&project);
        let folder_str = working_root.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let project_readable = self.project_file_readable(&project);
        let blocks_allow_files = match (&policy, &working_root) {
            (Some(p), Some(root)) => p.has_readonly_inside(root),
            (Some(p), None) => p.deny_all,
            _ => false,
        };
        if good {
            if let Some((_, ref tname, _)) = tool_started_door {
                let lower = tname.to_ascii_lowercase();
                if matches!(lower.as_str(), "bash" | "shell" | "run_command" | "command" | "execute" | "terminal") {
                    self.maybe_prompt_agni_forge(crate::agni_popup_view::AgniTrigger::FirstAgentCommand, cx);
                }
            }
            let mut ask_already_handled = false;
            if let Some(mut ask) = ask_snapshot {
                let denied_by_policy = policy
                    .as_ref()
                    .and_then(|p| p.check_ask(working_root.as_deref(), &ask).err());
                if let Some(reason) = denied_by_policy {
                    if let Some(running) = self.running.get_mut(thread.as_str()) {
                        let _ = running.turn.deny_ask(&ask.id);
                    }
                    self.error = Some(reason.into());
                    ask_already_handled = true;
                } else if trust == Trust::All {
                    if let Some(running) = self.running.get_mut(thread.as_str()) {
                        let _ = running.turn.allow_bypass(&ask.id);
                        if let Some(waker) = running.decided.take() {
                            waker.wake();
                        }
                    }
                    ask_already_handled = true;
                } else if ask.kind == AskKind::Command
                    && ask.server.is_none()
                    && !ask.is_guarded()
                    && ask.detail.trim().is_empty()
                    && !folder_str.is_empty()
                    && self.project_always_allows(&project, &folder_str, &ask.what)
                {
                    if let Some(running) = self.running.get_mut(thread.as_str()) {
                        let _ = running.turn.allow_remembered(&ask.id);
                        if let Some(waker) = running.decided.take() {
                            waker.wake();
                        }
                    }
                    ask_already_handled = true;
                } else {
                    let consumed_permit = self
                        .late_permits
                        .get(thread.as_str())
                        .is_some_and(|p| p.0 == Self::ask_kind_word(ask.kind) && p.1 == ask.what && p.2 == ask.detail);
                    if consumed_permit {
                        let (_, _, _, reply) = self.late_permits.remove(thread.as_str()).unwrap();
                        if let Some(running) = self.running.get_mut(thread.as_str()) {
                            let _ = running.turn.decide(&ask.id, reply);
                            if let Some(waker) = running.decided.take() {
                                waker.wake();
                            }
                        }
                        ask_already_handled = true;
                    } else {
                        let effective_trust = if blocks_allow_files && trust == Trust::Files { Trust::Ask } else { trust };
                        let auto_allowed = effective_trust.allows(&ask) && ask.server.is_none() && ask.kind != AskKind::Other;
                        if !auto_allowed {
                            if blocks_allow_files {
                                ask.files = false;
                            }
                            let allow_always = project_readable
                                && ask.kind == AskKind::Command
                                && ask.server.is_none()
                                && !ask.is_guarded()
                                && ask.detail.trim().is_empty();
                            if let Ok(row) = self.attention.push_ask_with_options(
                                project.clone(),
                                thread.clone(),
                                None,
                                &ask,
                                ks_code_core::attention::now_ms(),
                                allow_always,
                            ) {
                                self.door_broadcast(ks_code_core::door::DoorDeltaKind::WaitingAdded { waiting: Box::new(row) }, Some(thread.clone()));
                            }
                            self.sync_beside_if_open(thread, cx);
                            self.invalidate_agents_pane();
                            self.notify_attention_if_due();
                            self.refresh_needs_you_badge();
                            self.sync_badge_title(cx);
                            self.refresh_wide_board_if_open(cx);
                        }
                    }
                }
            }
            if !ask_already_handled {
                self.allow_trusted(thread);
            }
            if let Some(gone_id) = ask_gone_id {
                // Spec 24 §2 / 07:59 point 2: scope by BOTH thread and ask_id.
                let _ = self.attention.mark_ask_gone(thread, &gone_id);
                self.door_broadcast(ks_code_core::door::DoorDeltaKind::WaitingGone { thread_id: thread.clone(), ask_id: gone_id }, Some(thread.clone()));
                self.sync_beside_if_open(thread, cx);
                self.invalidate_agents_pane();
                self.refresh_needs_you_badge();
                self.sync_badge_title(cx);
                self.refresh_wide_board_if_open(cx);
            }
            if let Some((call_id, parsed)) = ask_person_snapshot {
                if let Ok(row) = self.attention.push_ask_person_with_call(
                    project,
                    thread.clone(),
                    None,
                    &parsed,
                    Some(call_id),
                    ks_code_core::attention::now_ms(),
                ) {
                    if parsed.choices.is_empty() {
                        let field = cx.new(|cx| Field::new("attention-input", 1, cx));
                        self.attention_inputs.insert(row.id.clone(), field);
                    }
                    self.door_broadcast(ks_code_core::door::DoorDeltaKind::WaitingAdded { waiting: Box::new(row) }, Some(thread.clone()));
                }
                self.sync_beside_if_open(thread, cx);
                self.invalidate_agents_pane();
                self.notify_attention_if_due();
                self.refresh_needs_you_badge();
                self.sync_badge_title(cx);
                self.refresh_wide_board_if_open(cx);
            }
            if let Some((call_id, tool_name, input)) = mail_call_snapshot {
                if let Some(reply) = self.handle_mail_tool_call(thread, &call_id, &tool_name, &input, cx)
                    && let Some(running) = self.running.get_mut(thread.as_str())
                {
                    let _ = running.turn.answer_person_ask(&call_id, &reply);
                }
                cx.notify();
            }
            if let Some(draft) = journal_call_snapshot {
                self.open_journal_card_draft(draft, cx);
            }
        } else {
            let undo_ctx = self.running.remove(thread.as_str()).and_then(|r| r.undo_ctx);
            self.take_undo_snapshot_after(thread, undo_ctx, cx);
        }
        if good {
            if let Some((id, name, input)) = tool_started_door {
                self.door_broadcast(ks_code_core::door::DoorDeltaKind::ToolStarted { id, name, input }, Some(thread.clone()));
            }
            if let Some((id, ok)) = tool_ended_door {
                self.door_broadcast(ks_code_core::door::DoorDeltaKind::ToolEnded { id, good: ok }, Some(thread.clone()));
            }
        }
        if good && is_text {
            if let Some(txt) = door_text {
                self.sync_beside_text(thread, &txt, cx);
                self.door_broadcast(ks_code_core::door::DoorDeltaKind::Text { text: txt }, Some(thread.clone()));
            }
            self.connected_live(thread, cx);
        }
        if self.is_open(thread) {
            if good && is_text {
                match self.stream_coalescer.on_chunk(Instant::now()) {
                    CoalesceAction::NotifyNow => {
                        let start = self.visible_entry_start();
                        let vis_len = self.entries.len().saturating_sub(start);
                        let rows = self.rows();
                        if vis_len <= rows {
                            self.list.remeasure_items(vis_len..rows);
                        }
                        cx.notify();
                    }
                    CoalesceAction::ScheduleAfter(wait) => {
                        let open_id = thread.clone();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(wait).await;
                            let _ = this.update(cx, |this, cx| {
                                this.stream_coalescer.flushed(Instant::now());
                                if this.is_open(&open_id) {
                                    this.list.remeasure_items(this.entries.len()..this.rows());
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                    CoalesceAction::AlreadyScheduled => {}
                }
                return good;
            }
            self.stream_coalescer.reset();
            self.reload_thread();
            cx.notify();
        } else if good && (ask_snapshot_present_in_attention(&self.attention, thread)) {
            // Non-open project received a waiting item: update sidebar badge and title immediately.
            cx.notify();
        }
        good
    }

    /// Records a billable token delta in memory during an answer (no disk write per round) and
    /// queues it for a single off-thread write at answer end via [`Shell::flush_fallback_usage`].
    /// Returns `Some((used, limit))` if the active model reached its cap.
    fn record_billable_delta(&mut self, thread: &ThreadId, delta: u64) -> Option<(u64, u64)> {
        let model = self.running.get(thread.as_str())?.turn.model.clone();
        self.unusable_providers.remove(&model.provider);
        let list = self.effective_fallback(thread).to_vec();
        if list.is_empty() {
            return None;
        }
        if delta > 0 {
            let fb = self.fallback_states.entry(thread.0.clone()).or_default();
            fb.record_usage(&model, delta);
            let pending = self.pending_fallback_usage.entry(thread.0.clone()).or_default();
            let entry = pending.entry(model.clone()).or_insert(0);
            *entry = entry.saturating_add(delta);
        }
        self.fallback_states.get(thread.as_str()).and_then(|fb| fb.token_limit_reached(&model, &list))
    }

    /// Flushes accumulated fallback token usage once off the window's thread.
    /// Does nothing when no fallback list exists or no billable tokens were recorded.
    fn flush_fallback_usage(&mut self, thread: &ThreadId) {
        self.pending_fallback_flushes.retain(|rx| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        let Some(deltas) = self.pending_fallback_usage.remove(thread.as_str()) else {
            return;
        };
        if deltas.is_empty() || self.effective_fallback(thread).is_empty() {
            return;
        }
        let Some(store) = self.helper_store(thread) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_fallback_flushes.push(rx);
        std::thread::spawn(move || {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (model, delta) in deltas {
                if delta > 0 {
                    let _ = guard.add_fallback_usage(&model, delta);
                }
            }
            let _ = tx.send(());
        });
    }

    /// Synchronously writes pending fallback token usage for `thread` before the app exits.
    fn flush_fallback_usage_sync(&mut self, thread: &ThreadId) {
        let Some(deltas) = self.pending_fallback_usage.remove(thread.as_str()) else {
            return;
        };
        if deltas.is_empty() || self.effective_fallback(thread).is_empty() {
            return;
        }
        let Some(store) = self.helper_store(thread) else {
            return;
        };
        let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (model, delta) in deltas {
            if delta > 0 {
                let _ = guard.add_fallback_usage(&model, delta);
            }
        }
    }

    /// The model has said everything: what to ask next, or none when the turn is over.
    fn complete(
        &mut self,
        thread: &ThreadId,
        usage: Option<ks_code_core::provider::Usage>,
        billed_delta: u64,
        prior_cap: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) -> Option<Next> {
        let list = self.effective_fallback(thread).to_vec();
        let est_delta = if billed_delta > 0 {
            billed_delta
        } else if usage.is_none()
            && let Some(running) = self.running.get(thread.as_str())
        {
            running.turn.last_request_tokens().saturating_add(fallback::estimate_text_tokens(&running.turn.text))
        } else {
            0
        };
        let cap_hit = self.record_billable_delta(thread, est_delta).or(prior_cap);
        let model = self.running.get(thread.as_str())?.turn.model.clone();
        self.unusable_providers.remove(&model.provider);
        if let Some(running) = self.running.get_mut(thread.as_str()) {
            running.turn.record_usage(usage);
        }
        let finished = self.running.get_mut(thread.as_str())?.turn.finish(&mut self.ledger);
        let next = self.ok(finished).filter(|n| matches!(n, Next::Ask(..)));
        if let Some((used, limit)) = cap_hit
            && !list.is_empty()
        {
            self.fallback_notices.insert(thread.0.clone(), FallbackNotice::TokenLimitReached { model: model.clone(), used, limit });
            if let Some(Next::Ask(..)) = &next {
                // Paid response finished; refuse sending any follow-up request / tool round.
                if let Some(mut running) = self.running.remove(thread.as_str()) {
                    let undo_ctx = running.undo_ctx.take();
                    let _ = running.turn.cancel(&mut self.ledger);
                    self.take_undo_snapshot_after(thread, undo_ctx, cx);
                }
                self.drain_queue_to_composer(thread, cx);
                self.after_turn(thread, cx);
                return None;
            }
        }
        let model_for_review = model.clone();
        if next.is_none() {
            self.stream_coalescer.reset();
            self.flush_fallback_usage(thread);
            if let Some(fb) = self.fallback_states.get_mut(thread.as_str()) {
                fb.finish_answer();
            }
            let undo_ctx = self.running.remove(thread.as_str()).and_then(|r| r.undo_ctx);
            let was_agy_swarm = self.antigravity_swarm_threads.remove(thread.as_str()).is_some();
            self.late_permits.remove(thread.as_str());
            let _ = self.attention.mark_thread_process_ended(thread);
            self.invalidate_agents_pane();
            if !self.window_focused {
                self.unread_done = self.unread_done.saturating_add(1);
            }
            self.refresh_needs_you_badge();
            self.sync_badge_title(cx);
            let ready_body = self.language().t("notice.answer_ready");
            crate::notice::notify_message_for_thread(
                !self.settings.notices_off,
                self.window_focused,
                crate::notice::DEFAULT_TITLE,
                &ready_body,
                Some(thread.as_str()),
            );
            self.door_broadcast(
                ks_code_core::door::DoorDeltaKind::TurnEnded {
                    thread_id: thread.clone(),
                    outcome: "done".into(),
                },
                Some(thread.clone()),
            );
            let has_queued_human = !self.unrestored_queue_threads.contains(thread.as_str())
                && !self.paused_queue_threads.contains(thread.as_str())
                && !self.message_queue.for_thread(thread.as_str()).is_empty();
            let mut started_queued = false;
            if cap_hit.is_some() {
                self.take_undo_snapshot_after(thread, undo_ctx, cx);
                self.restore_unread_tells(thread, cx);
                self.drain_queue_to_composer(thread, cx);
            } else {
                self.restore_unread_tells(thread, cx);
                if has_queued_human {
                    self.take_undo_snapshot_after(thread, undo_ctx, cx);
                    self.interrupt_peer_review(thread);
                    if let Some(queued) = self
                        .message_queue
                        .for_thread(thread.as_str())
                        .into_iter()
                        .find(|m| m.kind == crate::queue_view::QueueKind::AfterAnswer)
                        && let Some(m) = self.ledger.thread(thread).ok().flatten().and_then(|t| t.model).or_else(|| self.default_model())
                    {
                        let mode = self.modes.get(thread.as_str()).copied().unwrap_or_default();
                        if self.begin_on(thread, &queued.text, &m, mode, cx) {
                            let _ = self.message_queue.remove(queued.id);
                            started_queued = true;
                        }
                    }
                } else if let Some((turn_seq, ref folder)) = undo_ctx
                    && let Some(data) = self.data_folder()
                    && self.effective_reviewer_for(Some(&model_for_review)).is_some()
                    && self
                        .peer_review
                        .get(thread.as_str())
                        .is_none_or(|s| !s.machine.is_active() && !s.interrupted)
                {
                    // Point 2: finish `snapshot_after_turn` FIRST off the UI thread, then compare `before_tree != after_tree`.
                    let tid = thread.0.clone();
                    let t_clone = thread.clone();
                    let m_clone = model_for_review.clone();
                    let folder = folder.clone();
                    let bg = cx.background_executor().spawn(async move {
                        let _ = ks_code_core::undo_store::snapshot_after_turn(&data, &tid, turn_seq, &folder);
                        ks_code_core::undo_store::turn_changed_files(&data, &tid, turn_seq)
                    });
                    self.reviews_to_come += 1;
                    cx.spawn(async move |this, cx| {
                        let git_changed = bg.await;
                        let _ = this.update(cx, |this, cx| {
                            this.reviews_to_come -= 1;
                            if this.running.contains_key(t_clone.as_str()) {
                                return;
                            }
                            let started = this.advance_peer_review(&t_clone, &m_clone, was_agy_swarm, git_changed, cx);
                            if !started {
                                this.run_codesweep_after_answer(&t_clone, cx);
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    started_queued = true;
                } else {
                    self.take_undo_snapshot_after(thread, undo_ctx, cx);
                    if self.advance_peer_review(thread, &model_for_review, was_agy_swarm, None, cx) {
                        started_queued = true;
                    }
                }
            }
            if !started_queued && cap_hit.is_none() {
                self.run_codesweep_after_answer(thread, cx);
            }
        }
        self.after_turn(thread, cx);
        next
    }

    fn failed(
        &mut self,
        thread: &ThreadId,
        error: &ProviderError,
        usage: Option<ks_code_core::provider::Usage>,
        billed_delta: u64,
        prior_cap: Option<(u64, u64)>,
        cx: &mut Context<Self>,
    ) -> Option<Next> {
        let is_limit = error.problem == ks_code_core::provider::Problem::LimitReached;
        if matches!(error.problem, ks_code_core::provider::Problem::NoProgram | ks_code_core::provider::Problem::NotAllowed)
            && let Some(running) = self.running.get(thread.as_str())
        {
            self.unusable_providers.insert(running.turn.model.provider.clone());
        }
        if is_limit {
            self.limit_resets.insert(thread.0.clone(), error.reset_at.clone());
        } else {
            self.limit_resets.remove(thread.as_str());
        }
        let list = self.effective_fallback(thread).to_vec();
        let mut recorded_cap: Option<(u64, u64)> = None;
        if is_limit && !list.is_empty() {
            let est_delta = if billed_delta > 0 {
                billed_delta
            } else if usage.is_none()
                && let Some(running) = self.running.get(thread.as_str())
            {
                running.turn.last_request_tokens().saturating_add(fallback::estimate_text_tokens(&running.turn.text))
            } else {
                0
            };
            recorded_cap = self.record_billable_delta(thread, est_delta);
            let fb = self.fallback_states.entry(thread.0.clone()).or_default();
            let result = {
                let running = self.running.get_mut(thread.as_str())?;
                let failed_model = running.turn.model.clone();
                let turn_project = running.turn.project().clone();
                let turn_mode = running.turn.mode;
                running
                    .turn
                    .switch_with_fallback(&mut self.ledger, fb, &list, error, fallback::now_unix())
                    .map(|(d, n)| (failed_model, turn_project, turn_mode, d, n))
            };
            if let Some((failed_model, turn_project, turn_mode, decision, next)) = self.ok(result) {
                match decision {
                    FallbackDecision::Switch { next: to, original, .. } => {
                        if let Some(next_step) = next {
                            self.fallback_notices.insert(thread.0.clone(), FallbackNotice::Switched { from: failed_model, to, first: original });
                            self.reload_thread();
                            cx.notify();
                            return Some(next_step);
                        }
                    }
                    FallbackDecision::NeedsConsent { next: target, provider_name, provider_known_as, .. } => {
                        if let Some(mut running) = self.running.remove(thread.as_str()) {
                            let undo_ctx = running.undo_ctx.take();
                            let written = running.turn.fail(&mut self.ledger, error);
                            self.ok(written);
                            self.take_undo_snapshot_after(thread, undo_ctx, cx);
                        }
                        self.queue_fallback_consent(
                            thread.clone(),
                            turn_project,
                            (provider_known_as, provider_name),
                            target,
                            turn_mode,
                            HandOverTarget::Leader,
                        );
                        self.after_turn(thread, cx);
                        return None;
                    }
                    FallbackDecision::TokenLimitReached { next: model, used, limit } => {
                        self.fallback_notices.insert(thread.0.clone(), FallbackNotice::TokenLimitReached { model: model.clone(), used, limit });
                    }
                    FallbackDecision::Exhausted { .. } => {
                        self.fallback_notices.insert(thread.0.clone(), FallbackNotice::Exhausted);
                    }
                    FallbackDecision::NotLimit | FallbackDecision::Disabled => {}
                }
            }
        } else if billed_delta > 0 {
            recorded_cap = self.record_billable_delta(thread, billed_delta);
        }
        if let Some((used, limit)) = recorded_cap.or(prior_cap)
            && !list.is_empty()
            && let Some(model) = self.running.get(thread.as_str()).map(|r| r.turn.model.clone())
        {
            self.fallback_notices.insert(thread.0.clone(), FallbackNotice::TokenLimitReached { model: model.clone(), used, limit });
        }
        self.stream_coalescer.reset();
        let is_too_long = error.detail.contains(ks_code_core::turn::TOO_LONG)
            || (error.problem == ks_code_core::provider::Problem::Rejected && error.detail.to_ascii_lowercase().contains("too long"));
        if is_too_long {
            let retry_after = self.running.get(thread.as_str()).and_then(|r| {
                let model = r.turn.model.clone();
                let mode = r.turn.mode;
                let last_q = self.ledger.entries_without_tool_texts(thread).ok()?.into_iter().rev().find_map(|e| match e.body {
                    Body::Message { role: Writer::User, text, .. } => Some(text),
                    _ => None,
                })?;
                Some((last_q, model, mode))
            });
            let _ = self.try_auto_compact(thread, retry_after, cx);
        }
        self.flush_fallback_usage(thread);
        if let Some(mut running) = self.running.remove(thread.as_str()) {
            let undo_ctx = running.undo_ctx.take();
            let failed_model = running.turn.model.clone();
            self.late_permits.remove(thread.as_str());
            let written = running.turn.fail(&mut self.ledger, error);
            self.ok(written);
            self.take_undo_snapshot_after(thread, undo_ctx, cx);
            if self.peer_review.get(thread.as_str()).is_some_and(|s| s.machine.is_active()) {
                let failed_name = self.model_name(&failed_model).to_string();
                let reason = error.detail.trim();
                let reason_opt = (!reason.is_empty()).then_some(reason);
                if let Some(st) = self.peer_review.get_mut(thread.as_str()) {
                    st.machine.on_reviewer_unavailable(&failed_name, reason_opt);
                    st.unavailable_notice = Some((failed_name, reason_opt.map(str::to_owned)));
                }
            }
            let _ = self.attention.mark_thread_process_ended(thread);
            self.restore_unread_tells(thread, cx);
            self.drain_queue_to_composer(thread, cx);
            self.invalidate_agents_pane();
            self.door_broadcast(
                ks_code_core::door::DoorDeltaKind::TurnEnded {
                    thread_id: thread.clone(),
                    outcome: "failed".into(),
                },
                Some(thread.clone()),
            );
            self.after_turn(thread, cx);
        }
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        None
    }

    /// The runs take themselves off the list when their program has ended.
    fn stop_codesweep(&self) {
        for cancel in &self.codesweep_runs {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn stop(&mut self, _: &Stop, _: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        self.stop_thread(&thread, cx);
    }

    /// Stops the answer of a thread: Stop here, or the computer that reads it asked for it.
    fn stop_thread(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.interrupt_peer_review(thread);
        self.antigravity_swarm_threads.remove(thread.as_str());
        self.stop_codesweep();
        self.flush_fallback_usage(thread);
        if let Some(mut running) = self.running.remove(thread.as_str()) {
            let undo_ctx = running.undo_ctx.take();
            self.late_permits.remove(thread.as_str());
            let written = running.turn.cancel(&mut self.ledger);
            self.ok(written);
            self.take_undo_snapshot_after(thread, undo_ctx, cx);
            // 07:59 small point: pressing Stop removes that conversation's waiting questions
            // instead of marking them "the agent stopped waiting".
            let _ = self.attention.remove_for_thread(thread);
            // Spec 84: Stop pauses queued follow-ups instead of discarding them, showing Resume/Edit/Clear above composer.
            self.restore_unread_tells(thread, cx);
            if !self.message_queue.for_thread(thread.as_str()).is_empty() {
                self.paused_queue_threads.insert(thread.0.clone());
            }
            self.invalidate_agents_pane();
            self.door_broadcast(
                ks_code_core::door::DoorDeltaKind::TurnEnded {
                    thread_id: thread.clone(),
                    outcome: "cancelled".into(),
                },
                Some(thread.clone()),
            );
            self.after_turn(thread, cx);
        }
    }

    fn is_open(&self, thread: &ThreadId) -> bool {
        self.open.as_ref().is_some_and(|t| t.id == *thread)
    }

    fn after_turn(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.connected_quiet(thread, cx);
        self.reload_sidebar();
        if self.is_open(thread) {
            self.reload_thread();
            self.refresh_files(cx);
        }
        self.sync_beside_if_open(thread, cx);
        self.resolve_mail_waits_for(thread);
        self.deliver_pending_mail_for(thread, cx);
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        let pending_for_thread: Vec<(String, AnswerReply, AnswerFrom)> = {
            let mut run_now = Vec::new();
            let mut keep = Vec::new();
            for item in std::mem::take(&mut self.queued_late_answers) {
                if self
                    .attention
                    .peek_pending(&item.0)
                    .is_some_and(|w| &w.thread == thread)
                {
                    run_now.push(item);
                } else {
                    keep.push(item);
                }
            }
            self.queued_late_answers = keep;
            run_now
        };
        for (id, reply, from) in pending_for_thread {
            let _ = self.answer_attention_from_at(&id, reply, from, ks_code_core::attention::now_ms(), cx);
        }
        cx.notify();
    }

    /// Counts `(running_answers, running_helpers)` across all threads for the quit prompt (`4e.4`).
    pub(in crate::shell) fn busy_for_quit(&self) -> (usize, usize) {
        let answers = self.running.len();
        let turn_helpers: usize = self
            .running
            .values()
            .map(|r| r.turn.helpers().into_iter().filter(|h| h.state == HelperState::Running).count())
            .sum();
        let standalone_helpers: usize = self
            .standalone_workers
            .values()
            .map(|w| w.all().into_iter().filter(|h| h.state == HelperState::Running).count())
            .sum();
        (answers, turn_helpers.saturating_add(standalone_helpers))
    }

    /// Returns `true` when it is safe to quit immediately; otherwise opens the confirmation prompt.
    pub(crate) fn request_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let busy = self.busy_for_quit();
        if !self.works() {
            self.quit_prompt = None;
            self.ledger_compact_cancel.store(true, std::sync::atomic::Ordering::Release);
            self.end();
            return true;
        }
        self.quit_prompt = Some(busy);
        cx.notify();
        false
    }

    /// Called once the window has drawn its first picture and the updater has confirmed a good
    /// start (`confirm::confirm_startup`). Enables version 2 events (so `user_version = 3` is
    /// written lazily on the first v2 event) and kicks off a single background streaming rewrite
    /// if the store still holds version 1 events and free disk space is at least 110% of its size.
    pub(crate) fn on_startup_confirmed(&mut self, cx: &mut Context<Self>) {
        self.ledger.enable_v2_events();
        if self.ledger_compact_started || self.ended || !self.ledger.is_owner() {
            return;
        }
        if self.ledger.has_open_turn().unwrap_or(true) || !self.ledger.has_v1_events().unwrap_or(false) {
            return;
        }
        let Some(folder) = self.ledger.data_folder().map(Path::to_path_buf) else {
            return;
        };
        let Ok(plan) = self.ledger.prepare_background_compact() else {
            return;
        };
        self.ledger_compact_started = true;
        let cancel = Arc::clone(&self.ledger_compact_cancel);
        let stage_task = cx.background_executor().spawn(async move {
            ks_code_core::ledger::stage_compact_to_v2(&plan, &cancel)
        });
        cx.spawn(async move |this, cx| {
            let Ok(staged) = stage_task.await else {
                return;
            };
            let finish = this.update(cx, |this, _| {
                if this.ended {
                    return None;
                }
                this.ledger.finish_background_compact(staged).ok()
            });
            if let Ok(Some(verifier)) = finish {
                cx.background_executor()
                    .spawn(async move {
                        let _ = verifier.verify_and_remove_old(&folder);
                    })
                    .detach();
            }
        })
        .detach();
    }

    /// Recomputes and updates the OS Dock/taskbar "needs you" badge across ALL projects (`Spec 24 §2`).
    pub(in crate::shell) fn refresh_needs_you_badge(&mut self) {
        let count = self.attention.total_count().saturating_add(self.unread_done);
        if count != self.last_badge {
            self.last_badge = count;
            crate::notice::set_dock_badge(count);
        }
    }

    /// Updates the OS window/taskbar title for `last_badge` even when the window is minimised and
    /// `render()` is not called (deferred to avoid GPUI `RefCell` re-entrancy panics).
    pub(in crate::shell) fn sync_badge_title(&mut self, cx: &mut Context<Self>) {
        if self.last_titled_badge == self.last_badge {
            return;
        }
        let handle = self.window_handle;
        let entity = cx.entity().downgrade();
        let badge = self.last_badge;
        let title = self.formatted_window_title();
        cx.defer(move |cx| {
            let should_update = entity
                .update(cx, |this, _| {
                    if this.last_badge == badge && this.last_titled_badge != badge {
                        this.last_titled_badge = badge;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if should_update {
                let _ = handle.update(cx, |_, window, _| window.set_window_title(&title));
            }
        });
    }

    pub(in crate::shell) fn current_answer_from() -> AnswerFrom {
        if cfg!(target_os = "windows") { AnswerFrom::Windows } else { AnswerFrom::Mac }
    }

    /// Evaluates Spec 24 §2 repeat notices for all currently waiting items across all projects.
    pub(in crate::shell) fn notify_attention_if_due(&mut self) {
        let pending = self.attention.pending();
        let items: Vec<crate::notice::WaitingNoticeItem<'_>> = pending
            .iter()
            .map(|w| crate::notice::WaitingNoticeItem {
                id: w.id.as_str(),
                reason: w.reason.word(),
                since_ms: w.since_ms,
            })
            .collect();
        let now_ms = ks_code_core::attention::now_ms();
        let sound_ids: Vec<&str> = items.iter().map(|i| i.id).collect();
        crate::sound::play_wait_sound_for_items(&sound_ids, self.settings.wait_sound_on);
        if let Some((msg, due_ids)) = self.notice_tracker.plan_due(&items, now_ms, !self.settings.notices_off, self.window_focused) {
            let target_thread = due_ids
                .first()
                .and_then(|id| pending.iter().find(|w| &w.id == id))
                .map(|w| w.thread.as_str());
            crate::notice::notify_message_for_thread(
                !self.settings.notices_off,
                self.window_focused,
                &msg.title,
                &msg.body,
                target_thread,
            );
        }
    }

    /// Single answer door for every surface (`Spec 24 §6`). Routes through `AttentionHub::answer`.
    pub(in crate::shell) fn answer_attention(&mut self, id: &str, reply: AnswerReply, cx: &mut Context<Self>) -> Option<AnswerOutcome> {
        self.answer_attention_from_at(id, reply, Self::current_answer_from(), ks_code_core::attention::now_ms(), cx)
    }

    pub(in crate::shell) fn answer_attention_from_at(
        &mut self,
        id: &str,
        reply: AnswerReply,
        from: AnswerFrom,
        at_ms: u64,
        cx: &mut Context<Self>,
    ) -> Option<AnswerOutcome> {
        if matches!(reply, AnswerReply::AlwaysAllowCommand)
            && matches!(from, AnswerFrom::Terminal | AnswerFrom::Phone)
        {
            return None;
        }
        if let Some(pending) = self.attention.peek_pending(id) {
            // Point 3: never drop a stopped-waiting row before restart succeeds.
            if pending.agent_stopped_waiting && matches!(pending.reason, Reason::Permission | Reason::Question | Reason::Release) {
                if self.running.contains_key(pending.thread.as_str()) {
                    if !self.queued_late_answers.iter().any(|(qid, _, _)| qid == id) {
                        self.queued_late_answers.push((id.to_owned(), reply, from));
                    }
                    self.sync_attention_inputs(cx);
                    self.invalidate_agents_pane();
                    cx.notify();
                    return None;
                }
                let model = self
                    .ledger
                    .thread(&pending.thread)
                    .ok()
                    .flatten()
                    .and_then(|t| t.model)
                    .or_else(|| self.default_model());
                let Some(m) = model else {
                    ks_code_core::journal::record_late_answer_restart(false);
                    self.error = Some("No model is available to continue this conversation.".into());
                    return None;
                };
                let installed_permit = if pending.reason == Reason::Permission
                    && matches!(
                        reply,
                        AnswerReply::AllowOnce | AnswerReply::AllowFiles | AnswerReply::AlwaysAllowCommand | AnswerReply::Approve
                    )
                    && let (Some(k), Some(w), Some(d)) = (&pending.ask_kind, &pending.ask_what, &pending.ask_detail)
                {
                    let provider_reply = match reply {
                        AnswerReply::AllowFiles => Reply::AllowFiles,
                        _ => Reply::Allow,
                    };
                    self.late_permits.insert(pending.thread.0.clone(), (k.clone(), w.clone(), d.clone(), provider_reply));
                    true
                } else {
                    false
                };
                let answer_word = match &reply {
                    AnswerReply::AllowOnce => "allow once",
                    AnswerReply::AllowFiles => "allow files",
                    AnswerReply::AlwaysAllowCommand => "always allow",
                    AnswerReply::Approve => "approve",
                    AnswerReply::NotNow => "not now",
                    AnswerReply::Deny => "deny",
                    AnswerReply::Choice(s) | AnswerReply::Text(s) | AnswerReply::SendBack(s) => s.as_str(),
                    AnswerReply::TakeAndSettle => "take and settle",
                    AnswerReply::SettleWithout => "settle without",
                };
                let prompt = if matches!(pending.reason, Reason::Question | Reason::Release) {
                    format!("Late answer to \"{}\": {}", pending.sentence, answer_word)
                } else {
                    format!("Late answer ({answer_word}): {}", pending.sentence)
                };
                let started = self.begin_on(&pending.thread, &prompt, &m, Mode::Quick, cx);
                if !started {
                    if installed_permit {
                        self.late_permits.remove(pending.thread.as_str());
                    }
                    ks_code_core::journal::record_late_answer_restart(false);
                    return None;
                }
                if matches!(reply, AnswerReply::AlwaysAllowCommand)
                    && pending.ask_detail.as_deref().is_some_and(|d| d.trim().is_empty())
                    && let Some(cmd) = pending.ask_what.as_deref()
                    && let Some(folder) = self.project_folder_of(&pending.project)
                {
                    let folder_str = folder.to_string_lossy();
                    let _ = self.save_always_allowed(&pending.project, &folder_str, cmd);
                }
                let outcome = self.ok(self.attention.answer_at(id, reply, from, at_ms))?;
                self.attention_inputs.remove(id);
                ks_code_core::journal::record_late_answer_restart(true);
                self.invalidate_agents_pane();
                self.refresh_needs_you_badge();
                self.sync_badge_title(cx);
                cx.notify();
                return Some(outcome);
            }
            // Point 4: apply the real git branch BEFORE settling or removing the Review row.
            if pending.reason == Reason::Review
                && matches!(reply, AnswerReply::TakeAndSettle)
                && let Some(task_id) = pending.task.as_deref()
                && let Some(store) = self.helper_store(&pending.thread)
            {
                let needs_apply = store
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(task_id)
                    .is_some_and(|r| r.branch.is_some() && !r.applied);
                if needs_apply {
                    let Some(project_folder) = self.project_folder_of(&pending.project) else {
                        self.error = Some("The project folder could not be found.".into());
                        return None;
                    };
                    let helpers_folder = self
                        .data_folder()
                        .map(|d| d.join("helpers"))
                        .unwrap_or_else(|| std::env::temp_dir().join("ks-code-helpers"));
                    if let Err(msg) = ks_code_core::workers::apply_helper_branch(&project_folder, &helpers_folder, &store, task_id) {
                        self.error = Some(msg.into());
                        self.invalidate_agents_pane();
                        cx.notify();
                        return None;
                    }
                }
            }
        }
        let outcome = self.ok(self.attention.answer_at(id, reply, from, at_ms))?;
        match &outcome {
            AnswerOutcome::Accepted { waiting, reply, .. } => {
                self.door_broadcast(
                    ks_code_core::door::DoorDeltaKind::WaitingAnswered {
                        thread_id: waiting.thread.clone(),
                        id: waiting.id.clone(),
                        by: Self::current_answer_from(),
                        message: "Answered".into(),
                    },
                    Some(waiting.thread.clone()),
                );
                self.apply_attention_reply(waiting, reply, cx);
                self.sync_beside_if_open(&waiting.thread, cx);
            }
            AnswerOutcome::AlreadyAnswered { message, .. } => {
                self.error = Some(message.clone().into());
            }
            AnswerOutcome::NotFound => {}
        }
        self.attention_inputs.remove(id);
        self.invalidate_agents_pane();
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        self.refresh_wide_board_if_open(cx);
        cx.notify();
        Some(outcome)
    }

    fn apply_attention_reply(&mut self, waiting: &Waiting, reply: &AnswerReply, cx: &mut Context<Self>) {
        match waiting.reason {
            Reason::Permission => {
                if matches!(reply, AnswerReply::AlwaysAllowCommand)
                    && waiting.ask_detail.as_deref().is_some_and(|d| d.trim().is_empty())
                    && let Some(cmd) = waiting.ask_what.as_deref()
                    && let Some(folder) = self.project_folder_of(&waiting.project)
                {
                    let folder_str = folder.to_string_lossy();
                    let _ = self.save_always_allowed(&waiting.project, &folder_str, cmd);
                }
                let provider_reply = match reply {
                    AnswerReply::AllowOnce | AnswerReply::AlwaysAllowCommand | AnswerReply::Approve => Reply::Allow,
                    AnswerReply::AllowFiles => Reply::AllowFiles,
                    _ => Reply::Deny,
                };
                if waiting.agent_stopped_waiting {
                    let model = self
                        .ledger
                        .thread(&waiting.thread)
                        .ok()
                        .flatten()
                        .and_then(|t| t.model)
                        .or_else(|| self.default_model());
                    let worked = match model {
                        Some(m) if !self.running.contains_key(waiting.thread.as_str()) => {
                            let answer_word = match reply {
                                AnswerReply::AllowOnce => "allow once",
                                AnswerReply::AllowFiles => "allow files",
                                _ => "deny",
                            };
                            let prompt = format!("Late answer ({answer_word}): {}", waiting.sentence);
                            self.begin_on(&waiting.thread, &prompt, &m, Mode::Quick, cx)
                        }
                        _ => false,
                    };
                    ks_code_core::journal::record_late_answer_restart(worked);
                    return;
                }
                if let Some(ask_id) = waiting.ask_id.as_deref()
                    && let Some(running) = self.running.get_mut(waiting.thread.as_str())
                    && running.turn.decide(ask_id, provider_reply)
                    && let Some(waker) = running.decided.take()
                {
                    waker.wake();
                }
            }
            Reason::Review => {
                if let Some(task_id) = waiting.task.as_deref() {
                    match reply {
                        AnswerReply::TakeAndSettle => self.settle_helper_record(&waiting.thread, task_id, true, cx),
                        AnswerReply::SettleWithout => self.settle_helper_record(&waiting.thread, task_id, false, cx),
                        AnswerReply::SendBack(msg) => {
                            if let Some(store) = self.helper_store(&waiting.thread) {
                                let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                let _ = guard.update(task_id, |r| {
                                    r.review_state = None;
                                    r.needs_review = Some(false);
                                });
                            }
                            if let Some(running) = self.running.get_mut(waiting.thread.as_str()) {
                                let _ = running.turn.redirect_helper(task_id, msg);
                            }
                            if self.is_open(&waiting.thread) {
                                self.reload_thread();
                            }
                        }
                        _ => {}
                    }
                } else if let Some(ask_id) = waiting.ask_id.as_deref() {
                    let provider_reply = match reply {
                        AnswerReply::TakeAndSettle | AnswerReply::AllowOnce | AnswerReply::Approve => Reply::Allow,
                        _ => Reply::Deny,
                    };
                    if let Some(running) = self.running.get_mut(waiting.thread.as_str())
                        && running.turn.decide(ask_id, provider_reply)
                        && let Some(waker) = running.decided.take()
                    {
                        waker.wake();
                    }
                }
            }
            Reason::Release | Reason::Question => {
                let reply_text = match reply {
                    AnswerReply::Choice(s) | AnswerReply::Text(s) | AnswerReply::SendBack(s) => s.clone(),
                    AnswerReply::Approve => "approve".into(),
                    AnswerReply::NotNow => "not now".into(),
                    AnswerReply::AllowOnce | AnswerReply::AlwaysAllowCommand => "allow once".into(),
                    AnswerReply::AllowFiles => "allow files".into(),
                    AnswerReply::Deny => "deny".into(),
                    AnswerReply::TakeAndSettle => "take and settle".into(),
                    AnswerReply::SettleWithout => "settle without".into(),
                };
                if let Some(ask_id) = waiting.ask_id.as_deref()
                    && let Some(running) = self.running.get_mut(waiting.thread.as_str())
                {
                    if running.turn.answer_person_ask(ask_id, &reply_text) {
                        if let Some(waker) = running.decided.take() {
                            waker.wake();
                        }
                        return;
                    }
                    let provider_reply = match reply {
                        AnswerReply::Approve | AnswerReply::AllowOnce => Reply::Allow,
                        AnswerReply::NotNow | AnswerReply::Deny => Reply::Deny,
                        _ => Reply::Allow,
                    };
                    if running.turn.decide(ask_id, provider_reply)
                        && let Some(waker) = running.decided.take()
                    {
                        waker.wake();
                    }
                }
            }
        }
    }

    /// Mirrors finished helpers in the open thread into `AttentionHub` (Review) or auto-settles
    /// read-only helpers that only read something for the lead (`Spec 24 §3`).
    pub(in crate::shell) fn sync_open_thread_helpers_to_attention(&mut self) {
        let Some(thread) = self.open.clone() else { return };
        let chain_helper_ids: HashSet<String> = self
            .chain_store_for(&thread.project)
            .file
            .chains
            .iter()
            .flat_map(|c| c.steps.iter().filter_map(|s| s.helper_id.clone()))
            .collect();
        let Some(store) = self.helper_store(&thread.id) else { return };
        let now = ks_code_core::attention::now_ms();
        let mut to_review: Vec<(String, String, String)> = Vec::new();
        let mut changed_store = false;
        {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for r in &mut guard.file.records {
                let finished = matches!(r.state, HelperRecordState::Done | HelperRecordState::Stopped | HelperRecordState::Failed);
                if !finished || r.review_state.as_deref() == Some("settled") {
                    continue;
                }
                if chain_helper_ids.contains(&r.id) {
                    // B30: chain steps share ONE combined Review row emitted by `push_chain_review_row`.
                    r.review_state = Some("settled".into());
                    r.settled_at_ms = Some(now);
                    r.settled_took_changes = Some(false);
                    r.needs_review = Some(false);
                    changed_store = true;
                    continue;
                }
                let read_only = r.branch.is_none() && !r.may_change && r.needs_review != Some(true);
                if read_only {
                    r.review_state = Some("settled".into());
                    r.settled_at_ms = Some(now);
                    r.settled_took_changes = Some(false);
                    r.needs_review = Some(false);
                    changed_store = true;
                } else if r.branch.is_some() && !r.applied || r.may_change || r.needs_review == Some(true) {
                    if r.review_state.as_deref() != Some("review") {
                        r.review_state = Some("review".into());
                        r.needs_review = Some(true);
                        changed_store = true;
                    }
                    let sentence = format!("Review task {}: {}", r.id, r.title);
                    let detail = r.second_look.clone().unwrap_or_else(|| r.last_report.clone());
                    to_review.push((r.id.clone(), sentence, detail));
                }
            }
            if changed_store {
                let _ = guard.persist();
            }
            self.thread_helper_records = guard.file.records.clone();
        }
        for (task_id, sentence, detail) in to_review {
            let _ = self.attention.push_review(
                thread.project.clone(),
                thread.id.clone(),
                task_id,
                sentence,
                detail,
                now,
            );
        }
    }

    /// Settles a helper task: updates optional `HelperRecord` fields and stops any live helper copy.
    fn settle_helper_record(&mut self, thread: &ThreadId, task_id: &str, took_changes: bool, _cx: &mut Context<Self>) {
        if let Some(running) = self.running.get(thread.as_str()) {
            let _ = running.turn.stop_helper(task_id);
        }
        if let Some(sw) = self.standalone_workers.get(thread.as_str()) {
            let _ = sw.stop_one(task_id);
        }
        let now = ks_code_core::attention::now_ms();
        if let Some(store) = self.helper_store(thread) {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = guard.update(task_id, |r| {
                r.review_state = Some("settled".into());
                r.settled_at_ms = Some(now);
                r.settled_took_changes = Some(took_changes);
                r.needs_review = Some(false);
                if took_changes {
                    r.applied = true;
                }
            });
            if self.is_open(thread) {
                self.thread_helper_records = guard.file.records.clone();
                self.thread_helpers = self.thread_helper_records.iter().map(Helper::from_record).collect();
            }
        }
    }

    /// Returns a settled task back to `Review` inside `AttentionHub` (`Spec 24 §2`).
    pub(in crate::shell) fn bring_back_task(&mut self, thread: &ThreadId, task_id: &str, cx: &mut Context<Self>) {
        let project = self
            .ledger
            .thread(thread)
            .ok()
            .flatten()
            .map(|t| t.project);
        let Some(project) = project else { return };
        let mut review_info = None;
        if let Some(store) = self.helper_store(thread) {
            let mut guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = guard.update(task_id, |r| {
                r.review_state = Some("review".into());
                r.needs_review = Some(true);
                r.settled_at_ms = None;
                r.settled_took_changes = None;
                review_info = Some((
                    format!("Review task {}: {}", r.id, r.title),
                    r.second_look.clone().unwrap_or_else(|| r.last_report.clone()),
                ));
            });
            if self.is_open(thread) {
                self.thread_helper_records = guard.file.records.clone();
                self.thread_helpers = self.thread_helper_records.iter().map(Helper::from_record).collect();
            }
        }
        if let Some((sentence, detail)) = review_info {
            let _ = self.attention.push_review(
                project,
                thread.clone(),
                task_id.to_owned(),
                sentence,
                detail,
                ks_code_core::attention::now_ms(),
            );
        }
        self.invalidate_agents_pane();
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        cx.notify();
    }

    fn quit_prompt_panel(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let (answers, helpers) = self.quit_prompt?;
        let title = l.t("quit.title");
        let body = if (answers, helpers) == (0, 0) {
            l.t("quit.body_other").to_string()
        } else {
            l.with("quit.body", "answers", &answers.to_string()).replace("{helpers}", &helpers.to_string())
        };
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::hsla(0., 0., 0., 0.35))
                    .occlude()
                    .child(
                        div()
                            .id("quit-prompt")
                            .role(Role::Alert)
                            .aria_label(title.clone())
                            .w(px(440.))
                            .max_w_full()
                            .p_5()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.raised)
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                            .child(div().text_size(px(13.)).text_color(c.subtle).child(body))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .justify_end()
                                    .gap_2()
                                    .child(button("quit-keep", l.t("quit.keep"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                                        this.quit_prompt = None;
                                        cx.notify();
                                    })))
                                    .child(button("quit-stop", l.t("quit.stop"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                                        this.quit_prompt = None;
                                        this.stop_and_end();
                                        cx.quit();
                                    })))
                                    .child(primary("quit-background", l.t("quit.background"), c).on_click(cx.listener(|this, _, window, cx| {
                                        this.go_to_background(window, cx);
                                    }))),
                            ),
                    ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    /// The app ends, and nobody chose to stop the answers: they are kept as far as they came, and the next
    /// start offers to continue. Also when an update is installed at once.
    fn end(&mut self) {
        self.end_answers(Turn::interrupt);
    }

    /// "Stop & Quit": the person stopped them.
    fn stop_and_end(&mut self) {
        self.end_answers(Turn::cancel);
    }

    /// Runs once.
    fn end_answers(&mut self, how: fn(&mut Turn, &mut Ledger) -> ks_code_core::ledger::Result<()>) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        self.ledger_compact_cancel.store(true, std::sync::atomic::Ordering::Release);
        self.awake = None;
        self.stop_codesweep();
        for (_, cancel) in self.running_own_command.values() {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.end_dictation();
        self.end_connected();
        self.next_message.clear_all();
        let _ = self.message_queue.persist_now();
        self.standalone_workers.clear();
        let pending_threads: Vec<ThreadId> = self.pending_fallback_usage.keys().map(|k| ThreadId(k.clone())).collect();
        for tid in pending_threads {
            self.flush_fallback_usage_sync(&tid);
        }
        // Wait at most 1 second total for any already-spawned off-thread usage flush.
        let deadline = Instant::now() + Duration::from_secs(1);
        for rx in self.pending_fallback_flushes.drain(..) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let _ = rx.recv_timeout(left);
        }
        for (_, mut job) in self.compact_running.drain() {
            job.stopped.store(true, std::sync::atomic::Ordering::Release);
            drop(job.stopper.take());
        }
        for (_, mut running) in self.running.drain() {
            // If this cannot be written, the next start marks the turn as interrupted.
            let _ = how(&mut running.turn, &mut self.ledger);
        }
        self.save_settings();
    }

    /// Where the app keeps its files.
    fn data_folder(&self) -> Option<PathBuf> {
        self.settings_path.as_deref().and_then(Path::parent).map(Path::to_owned)
    }

    /// Whether they are saved; what went wrong is shown.
    fn save_settings(&mut self) -> bool {
        let Some(path) = &self.settings_path else { return true };
        let saved = self.settings.save(path);
        if let Err(e) = &saved {
            self.error = Some(self.language().with("error.settings", "reason", &e.to_string()));
        }
        saved.is_ok()
    }

    // ---- Focus, popups, settings ----

    fn focus_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Focus on something that is not shown would leave the keys without effect.
        if self.logs_page.shown {
            let field = self.logs_filter.focus_handle(cx);
            window.focus(&field, cx);
        } else if self.open.is_some() && !self.settings_shown && !self.providers.is_empty() {
            window.focus(&self.composer.focus_handle(cx), cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Escape: closes the topmost thing, or stops the answer.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.undo_modal.handle_escape() {
            self.undo_question = None;
            self.focus_main(window, cx);
            cx.notify();
        } else if self.journal_card.take().is_some() || self.delete_confirm.take().is_some() {
            self.focus_main(window, cx);
            cx.notify();
        } else if self.dismiss_focused_suggestion(window, cx) {
            cx.notify();
        } else if self.agni_popup.is_some() {
            self.settings.agni_terminal_choice = crate::settings::AgniTerminalChoice::UseDefault;
            self.save_settings();
            self.agni_popup = None;
            cx.notify();
        } else if self.updating.popup {
            self.not_now(window, cx);
        } else if self.palette.open {
            self.close_palette(window, cx);
        } else if self.btw_view.is_some() {
            self.close_btw(window, cx);
        } else if self.compact_ui.handle_escape() {
            self.composer.update(cx, |f, _| f.set_intercept_arrows(self.mention_popup.is_some()));
            cx.notify();
        } else if self.chat_selection.borrow_mut().clear() {
            cx.notify();
        } else if self.popup.is_some() {
            self.close_popup(window, cx);
        } else if self.error.take().is_some() {
            cx.notify();
        } else if self.settings_shown || self.logs_page.shown {
            self.settings_shown = false;
            self.logs_page = LogsPage { plain: self.logs_page.plain, ..Default::default() };
            self.focus_main(window, cx);
            cx.notify();
        } else if self.swarm_ui.selected.is_some() {
            self.swarm_ui.selected = None;
            cx.notify();
        } else if self.swarm_ui.open {
            self.swarm_ui.open = false;
            cx.notify();
        } else if self.swarm_ui.bar_open {
            self.swarm_ui.bar_open = false;
            self.swarm_ui.error = None;
            cx.notify();
        } else if self.files.preview.is_some() {
            self.close_preview(window, cx);
        } else if !self.cancel_dictation(cx) {
            self.stop(&Stop, window, cx);
        }
    }

    fn show_settings(&mut self, _: &ShowSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_shown = true;
        crate::notice::refresh_mac_status();
        self.look_at_extensions(cx);
        self.look_at_connected();
        self.logs_page.shown = false;
        self.popup = None;
        self.focus_main(window, cx);
        cx.notify();
    }

    fn open_popup(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        if popup != Popup::HandOver {
            self.handover_target = None;
        }
        let at = self.choices(popup).iter().position(|(_, chosen)| *chosen).unwrap_or(0);
        self.before_popup = window.focused(cx);
        self.popup = Some((popup, at));
        window.focus(&self.popup_focus, cx);
        cx.notify();
    }

    fn close_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = None;
        self.handover_target = None;
        match self.before_popup.take() {
            Some(before) => window.focus(&before, cx),
            None => self.focus_main(window, cx),
        }
        cx.notify();
    }

    fn move_in_popup(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some((popup, at)) = self.popup {
            let count = self.choices(popup).len().max(1) as isize;
            self.popup = Some((popup, (at as isize + by).rem_euclid(count) as usize));
            cx.notify();
        }
    }

    /// Models sorted stably with usable (ready and not failed as missing/disallowed) providers first.
    pub(in crate::shell) fn ordered_models(&self) -> Vec<(ModelRef, &ks_code_core::provider::Model)> {
        let mut list: Vec<(ModelRef, &ks_code_core::provider::Model)> = self.providers.models().collect();
        list.sort_by_key(|(m, _)| !(self.providers.is_ready(m) && !self.unusable_providers.contains(&m.provider)));
        list
    }

    /// What a popup offers, and which of it is chosen now.
    fn choices(&self, popup: Popup) -> Vec<(SharedString, bool)> {
        let l = self.language();
        match popup {
            Popup::Mode => MODES.map(|m| (l.t(&format!("mode.{}", m.word())), m == self.mode())).to_vec(),
            Popup::Trust => Trust::ALL.map(|t| (l.t(&format!("trust.{}", t.word())), t == self.trust())).to_vec(),
            Popup::Model => {
                let now = self.model();
                self.ordered_models().into_iter().map(|(m, d)| (SharedString::from(d.name.clone()), Some(&m) == now.as_ref())).collect()
            }
            Popup::PeerReviewer => {
                let mut list = vec![(l.t("peer_reviewer.off"), self.settings.peer_reviewer.is_none())];
                list.extend(
                    self.ordered_models()
                        .into_iter()
                        .map(|(m, d)| (SharedString::from(d.name.clone()), self.settings.peer_reviewer.as_ref() == Some(&m))),
                );
                list
            }
            Popup::AuxFastModel => {
                let mut list = vec![(l.t("aux.model.none"), self.settings.aux_fast_model.is_none())];
                list.extend(self.ordered_models().into_iter().map(|(m, d)| {
                    let kind = if self.settings.is_paid_api(&m) {
                        l.t("aux.model.cloud")
                    } else {
                        l.t("aux.model.local")
                    };
                    (
                        SharedString::from(format!("{} · {kind}", d.name)),
                        self.settings.aux_fast_model.as_ref() == Some(&m),
                    )
                }));
                list
            }
            Popup::SessionSpendCap => {
                let mut list = vec![(l.t("aux.cap.off"), self.settings.session_spend_cap_cents.is_none())];
                list.extend(crate::settings::SPEND_CAP_PRESETS.iter().map(|&cents| {
                    (
                        SharedString::from(crate::settings::format_spend_cap_usd(cents)),
                        self.settings.session_spend_cap_cents == Some(cents),
                    )
                }));
                list
            }
            Popup::HandOver => {
                self.ordered_models().into_iter().map(|(_, d)| (SharedString::from(d.name.clone()), false)).collect()
            }
            Popup::FallbackModel => {
                self.providers
                    .models()
                    .map(|(m, d)| {
                        let label = if self.settings.is_paid_api(&m) {
                            format!("{} ({})", d.name, l.t("fallback.paid"))
                        } else {
                            d.name.clone()
                        };
                        (SharedString::from(label), false)
                    })
                    .collect()
            }
            Popup::Language => LanguageChoice::ALL.map(|c| (l.t(&format!("settings.language.{}", c.word())), c == self.settings.language)).to_vec(),
            Popup::Theme => THEMES.map(|t| (theme_name(l, t), t == self.settings.theme)).to_vec(),
            Popup::Helpers => AT_ONCE.map(|n| (n.to_string().into(), n == self.settings.at_once())).to_vec(),
            Popup::HelperModel => {
                let mut list = vec![(l.t("helpers.model.default"), self.settings.helper_model.is_none())];
                list.extend(self.ordered_models().into_iter().map(|(m, d)| (SharedString::from(d.name.clone()), self.settings.helper_model.as_ref() == Some(&m))));
                list
            }
            Popup::Preset => PRESETS.iter().enumerate().map(|(n, p)| (p.name.into(), n == self.own.preset)).collect(),
            Popup::VoiceLanguage => VOICE_LANGUAGES.map(|v| (voice_language(l, v), v == self.settings.voice.language)).to_vec(),
            Popup::VoiceModel => Model::ALL.map(|m| (voice_model(l, m), m == self.settings.voice.model)).to_vec(),
            Popup::SwarmLeader | Popup::SwarmHelper => {
                let chosen = if popup == Popup::SwarmLeader {
                    self.swarm_ui.leader.clone().or_else(|| self.model())
                } else {
                    self.swarm_ui.helper.clone().or_else(|| self.model())
                };
                self.swarm_popup_items(popup, l)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(label, m, _)| (label, m == chosen))
                    .collect()
            }
            Popup::SwarmReviewer => {
                let mut list = vec![(l.t("peer_reviewer.off"), self.settings.peer_reviewer.is_none())];
                list.extend(
                    self.ordered_models()
                        .into_iter()
                        .map(|(m, d)| (SharedString::from(d.name.clone()), self.settings.peer_reviewer.as_ref() == Some(&m))),
                );
                list
            }
            Popup::SwarmAtOnce => AT_ONCE_CHOICES.map(|n| (n.to_string().into(), n == self.swarm_ui.at_once)).to_vec(),
            Popup::SwarmLimit => BudgetPreset::ALL
                .into_iter()
                .map(|p| {
                    let label: SharedString = match p.symbol() {
                        Some(sym) => sym.into(),
                        None => l.t("swarm.budget.off"),
                    };
                    (label, p == self.swarm_ui.budget)
                })
                .collect(),
        }
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((popup, at)) = self.popup else { return };
        match popup {
            Popup::Mode => {
                if let Some(thread) = &self.open {
                    self.modes.insert(thread.id.0.clone(), MODES[at]);
                }
            }
            Popup::Trust => {
                if let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) {
                    let chosen = Trust::ALL[at];
                    let prev = self.trusts.get(thread.as_str()).copied().unwrap_or_default();
                    if chosen == Trust::All && prev != Trust::All {
                        // D102: always confirm before turning Bypass on.
                        self.bypass_confirm = Some(thread);
                    } else {
                        self.bypass_confirm = None;
                        self.trusts.insert(thread.0.clone(), chosen);
                        if prev == Trust::All && chosen != Trust::All {
                            ks_code_core::journal::record_permission_event("bypass-off");
                            if let Some(running) = self.running.get_mut(thread.as_str()) {
                                running.turn.revoke_bypass_approvals();
                            }
                        }
                        if self.running.contains_key(thread.as_str()) {
                            self.allow_trusted(&thread);
                            if let Some(waker) = self.running.get_mut(thread.as_str()).and_then(|r| r.decided.take()) {
                                waker.wake();
                            }
                        }
                        self.door_broadcast(
                            ks_code_core::door::DoorDeltaKind::TrustChanged {
                                thread_id: thread.clone(),
                                trust_label: chosen.word().to_string(),
                            },
                            Some(thread),
                        );
                    }
                }
            }
            Popup::Model => {
                let model = self.ordered_models().into_iter().nth(at).map(|(m, _)| m);
                if let Some(model) = model {
                    // Spec 40 §1: picking the current reviewer as main model swaps places (and remembers partner).
                    let prev_main = self.model();
                    let next_rev = ks_code_core::peer_review::swap_on_main_change(
                        prev_main.as_ref(),
                        self.settings.peer_reviewer.as_ref(),
                        &model,
                    );
                    if self.settings.peer_reviewer.as_ref() == Some(&model) {
                        self.settings.peer_partner = Some(model.clone());
                    }
                    self.settings.peer_reviewer = next_rev;
                    // The thread's own model changes now; a running answer ends with the old one.
                    if let Some(thread) = self.open.as_ref().map(|t| t.id.clone())
                        && self.may_write()
                    {
                        self.fallback_states.entry(thread.0.clone()).or_default().clear_manual(&model);
                        self.fallback_notices.remove(thread.as_str());
                        let switched = self.ledger.switch_model(&thread, &model);
                        self.ok(switched);
                        self.reload_thread();
                    }
                    self.settings.model = Some(model);
                }
            }
            Popup::PeerReviewer => {
                let chosen = if at == 0 {
                    None
                } else {
                    self.ordered_models().into_iter().nth(at - 1).map(|(m, _)| m)
                };
                if let (Some(target), Some(main)) = (&chosen, self.model())
                    && target == &main
                {
                    // Same model cannot be both main and reviewer.
                    self.set_peer_reviewer(None);
                } else {
                    self.set_peer_reviewer(chosen);
                }
            }
            Popup::AuxFastModel => {
                self.settings.aux_fast_model = if at == 0 {
                    None
                } else {
                    self.ordered_models().into_iter().nth(at - 1).map(|(m, _)| m)
                };
            }
            Popup::SessionSpendCap => {
                self.settings.session_spend_cap_cents = if at == 0 {
                    None
                } else {
                    crate::settings::SPEND_CAP_PRESETS.get(at - 1).copied()
                };
            }
            Popup::HandOver => {
                let model = self.ordered_models().into_iter().nth(at).map(|(m, _)| m);
                if let (Some(model), Some(target)) = (model, self.handover_target.take()) {
                    self.request_handover(target, model, window, cx);
                }
            }
            Popup::FallbackModel => {
                let model = self.providers.models().nth(at).map(|(m, _)| m);
                if let Some(model) = model {
                    self.add_fallback_model(model, cx);
                }
            }
            Popup::Language => self.settings.language = LanguageChoice::ALL[at],
            Popup::Theme => self.settings.theme = THEMES[at],
            Popup::Helpers => self.settings.max_helpers = AT_ONCE[at],
            Popup::HelperModel => {
                self.settings.helper_model = if at == 0 { None } else { self.ordered_models().into_iter().nth(at - 1).map(|(m, _)| m) };
            }
            Popup::Preset => self.own.choose(at, cx),
            Popup::VoiceLanguage => self.settings.voice.language = VOICE_LANGUAGES[at],
            Popup::VoiceModel => self.settings.voice.model = Model::ALL[at],
            Popup::SwarmLeader => {
                self.swarm_ui.leader = self.providers.models().nth(at).map(|(m, _)| m);
                self.swarm_ui.error = None;
            }
            Popup::SwarmHelper => {
                self.swarm_ui.helper = self.providers.models().nth(at).map(|(m, _)| m);
                self.swarm_ui.error = None;
            }
            Popup::SwarmReviewer => {
                let chosen = if at == 0 {
                    None
                } else {
                    self.ordered_models().into_iter().nth(at - 1).map(|(m, _)| m)
                };
                self.set_peer_reviewer(chosen);
            }
            Popup::SwarmAtOnce => {
                if let Some(&n) = AT_ONCE_CHOICES.get(at) {
                    self.swarm_ui.at_once = n;
                }
            }
            Popup::SwarmLimit => {
                if let Some(&p) = BudgetPreset::ALL.get(at) {
                    self.swarm_ui.budget = p;
                }
            }
        }
        self.save_settings();
        self.close_popup(window, cx);
        self.apply_look(window, cx);
    }

    // ---- Drawing ----

    /// Shared floating option list panel for `drop_down` and `handover_button`.
    /// Uses `deferred(anchored()...)` so the popup escapes `overflow_y_scroll` clipping.
    fn popup_panel(&self, popup: Popup, label: SharedString, above: bool, at: usize, cx: &Context<Self>) -> Div {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let options = self.choices(popup).into_iter().enumerate().map(|(n, (name, chosen))| {
            let about = (popup == Popup::Mode).then(|| l.t(&format!("mode.{}.about", MODES[n].word())));
            let spoken = about.as_ref().map_or_else(|| name.clone(), |a| format!("{name}. {a}").into());
            div()
                .id(("option", n))
                .debug_selector(move || format!("option-{n}"))
                .role(Role::ListBoxOption)
                .aria_label(spoken)
                .aria_selected(chosen)
                .when(n == at, |d| d.aria_active_descendant().bg(c.accent).text_color(c.on_accent))
                .px_3()
                .py_1()
                .rounded(px(6.))
                .cursor_pointer()
                .when(n != at, |d| d.hover(|s| s.bg(c.hairline)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.popup = Some((popup, n));
                    this.choose(window, cx);
                }))
                .child(
                    div().flex().gap_2().child(div().flex_none().w(px(12.)).child(if chosen { "\u{2022}" } else { "" })).child(
                        div()
                            .min_w_0()
                            .child(name)
                            .children(about.map(|a| div().text_size(px(12.)).line_height(relative(COMPACT_LINE)).when(n != at, |d| d.text_color(c.subtle)).child(a))),
                    ),
                )
        });
        let panel = div()
            .id("popup")
            .debug_selector(|| "popup".into())
            .key_context("Popup")
            .track_focus(&self.popup_focus)
            .role(Role::ListBox)
            .aria_label(label)
            .occlude()
            .min_w(px(180.))
            .max_w(px(420.))
            .max_h(px(280.))
            .overflow_y_scroll()
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(c.border)
            .bg(c.raised)
            .shadow_md()
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| this.move_in_popup(-1, cx)))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| this.move_in_popup(1, cx)))
            .on_action(cx.listener(|this, _: &MenuChoose, window, cx| this.choose(window, cx)))
            .children(options);
        let corner = if above { gpui::Anchor::BottomLeft } else { gpui::Anchor::TopLeft };
        let place = div().absolute().left_0().map(|d| if above { d.top(px(-4.)) } else { d.bottom(px(-4.)) });
        place.child(deferred(anchored().anchor(corner).snap_to_window_with_margin(px(8.)).child(panel)).with_priority(2))
    }

    /// Hand-over trigger button that attaches `Popup::HandOver` only when its own target is open.
    fn handover_button(&self, id: impl Into<ElementId>, label: SharedString, target: HandOverTarget, cx: &Context<Self>) -> Div {
        let Look { colors: c, .. } = *cx.global::<Look>();
        let open = self
            .popup
            .filter(|(p, _)| *p == Popup::HandOver && self.handover_target.as_ref() == Some(&target))
            .map(|(_, at)| at);
        let debug_name = match &target {
            HandOverTarget::Leader => "limit-go-on".to_owned(),
            HandOverTarget::AllWaiting => "helpers-hand-all".to_owned(),
            HandOverTarget::Helper(hid) => format!("helper-go-on-{hid}"),
            HandOverTarget::Compact { .. } => "compact-consent".to_owned(),
        };
        let trigger = button(id, label.clone(), c)
            .debug_selector(move || debug_name.clone())
            .aria_label(label.clone())
            .aria_expanded(open.is_some())
            .border_color(c.border)
            .flex()
            .gap_2()
            .child(crate::icons::icon(crate::icons::Icon::ChevD, 12.0, c.subtle))
            .on_click(cx.listener(move |this, _, window, cx| this.open_handover_picker(target.clone(), window, cx)));
        let el = div().relative().flex().child(trigger);
        match open {
            Some(at) => el.child(self.popup_panel(Popup::HandOver, label, true, at, cx)),
            None => el,
        }
    }

    /// A button that opens a list, with the list when it is open.
    fn drop_down(&self, popup: Popup, shown: SharedString, cx: &Context<Self>) -> Div {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        // The composer is at the bottom, so its list opens upwards.
        let (id, label, above) = match popup {
            Popup::Mode => ("mode", l.t("composer.mode"), true),
            Popup::Trust => ("trust", l.t("composer.trust"), true),
            Popup::Model => ("model", l.t("composer.model"), true),
            Popup::PeerReviewer => ("peer-reviewer", l.t("swarm.bar.reviewer"), true),
            Popup::AuxFastModel => ("aux-fast-model", l.t("aux.model.label"), false),
            Popup::SessionSpendCap => ("session-spend-cap", l.t("aux.cap.label"), false),
            Popup::HandOver => ("handover", l.t("handover.go_on"), true),
            Popup::FallbackModel => ("fallback-add", l.t("fallback.add"), false),
            Popup::Language => ("language", l.t("settings.language"), false),
            Popup::Theme => ("theme", l.t("settings.theme"), false),
            Popup::Helpers => ("helpers-most", l.t("helpers.most"), false),
            Popup::HelperModel => ("helpers-model", l.t("helpers.model"), false),
            Popup::Preset => ("preset", l.t("models.from"), false),
            Popup::VoiceLanguage => ("voice-language", l.t("extensions.voice.language"), false),
            Popup::VoiceModel => ("voice-model", l.t("extensions.voice.model"), false),
            Popup::SwarmLeader => ("swarm-leader", l.t("swarm.bar.leader"), true),
            Popup::SwarmHelper => ("swarm-helper", l.t("swarm.bar.helper"), true),
            Popup::SwarmReviewer => ("swarm-reviewer", l.t("swarm.bar.reviewer"), true),
            Popup::SwarmAtOnce => ("swarm-at-once", l.t("swarm.bar.at_once"), true),
            Popup::SwarmLimit => ("swarm-limit", l.t("swarm.bar.limit"), true),
        };
        let open = self.popup.filter(|(p, _)| *p == popup).map(|(_, at)| at);
        let trigger = button(id, shown.clone(), c)
            .aria_label(label.clone())
            .aria_value(shown)
            .aria_expanded(open.is_some())
            .border_color(if popup == Popup::Trust && self.trust() == Trust::All { c.warning } else { c.border })
            .flex()
            .gap_2()
            .child(crate::icons::icon(crate::icons::Icon::ChevD, 12.0, c.subtle))
            .on_click(cx.listener(move |this, _, window, cx| this.open_popup(popup, window, cx)));
        let el = div().relative().flex().child(trigger);
        let Some(at) = open else { return el };
        el.child(self.popup_panel(popup, label, above, at, cx))
    }

    fn sidebar(&self, l: Language, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        let open = self.open.as_ref().map(|t| &t.id).or(self.connected.viewing.as_ref().map(|v| &v.thread.id));
        if let Some(session_hits) = &self.session_hits {
            if session_hits.is_empty() {
                rows.push(div().px_3().py_2().text_color(c.muted).child(text!(l.t("sidebar.no_results"))).into_any_element());
            }
            for (n, hit) in session_hits.iter().enumerate() {
                let (title, thread) = (self.title_of(&hit.title), hit.thread.clone());
                let tag_label = l.t(session_hit_tag_key(hit.kind));
                let tag_text: SharedString = match &hit.tool_name {
                    Some(name) if matches!(hit.kind, SessionHitKind::ToolCall | SessionHitKind::ToolOutput) => {
                        format!("{tag_label} · {name}").into()
                    }
                    _ => tag_label,
                };
                let (tag_fg, tag_border) = match hit.kind {
                    SessionHitKind::Title => (c.accent, c.accent),
                    SessionHitKind::Thinking => (c.syn_kw, c.syn_kw),
                    SessionHitKind::ToolCall | SessionHitKind::ToolOutput => (c.syn_num, c.syn_num),
                    SessionHitKind::Message => (c.subtle, c.border),
                };
                let snippet = SharedString::from(hit.excerpt.replace('\n', " "));
                rows.push(
                    row(("hit", n), format!("{title}. {tag_text}. {snippet}").into(), open == Some(&hit.thread), c)
                        .on_click(cx.listener(move |this, _, window, cx| this.show(&thread, window, cx)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .child(div().flex_1().min_w_0().truncate().line_height(relative(COMPACT_LINE)).child(title))
                                .child(
                                    div()
                                        .flex_none()
                                        .px_1p5()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(tag_border)
                                        .text_size(px(10.5))
                                        .line_height(relative(COMPACT_LINE))
                                        .text_color(tag_fg)
                                        .whitespace_nowrap()
                                        .child(tag_text),
                                ),
                        )
                        .child(div().truncate().text_size(px(12.)).line_height(relative(COMPACT_LINE)).text_color(c.subtle).child(snippet))
                        .into_any_element(),
                );
            }
        } else if let Some(hits) = &self.hits {
            if hits.is_empty() {
                rows.push(div().px_3().py_2().text_color(c.muted).child(text!(l.t("sidebar.no_results"))).into_any_element());
            }
            for (n, hit) in hits.iter().enumerate() {
                let (title, thread) = (self.title_of(&hit.title), hit.thread.clone());
                rows.push(
                    row(("hit", n), format!("{title}. {}", hit.excerpt).into(), open == Some(&hit.thread), c)
                        .on_click(cx.listener(move |this, _, window, cx| this.show(&thread, window, cx)))
                        .child(div().truncate().child(title))
                        .child(div().truncate().text_size(px(12.)).text_color(c.subtle).child(SharedString::from(hit.excerpt.replace('\n', " "))))
                        .into_any_element(),
                );
            }
        } else {
            for (n, (project, threads)) in self.projects.iter().enumerate() {
                let id = project.id.clone();
                let id_ctx = project.id.clone();
                let id_grp = project.id.clone();
                let name = SharedString::from(project.name.clone());
                let waiting_for_project = self.attention.count_for_project(&project.id);
                let project_badge = (waiting_for_project > 0).then(|| {
                    let badge_aria = l.with("attention.project_badge", "count", &waiting_for_project.to_string());
                    div()
                        .id(ElementId::Name(format!("project-waiting-{n}").into()))
                        .role(Role::Status)
                        .aria_label(badge_aria.clone())
                        .tooltip(crate::icons::tooltip(badge_aria, c))
                        .flex_none()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px_1()
                        .rounded_full()
                        .bg(c.warning)
                        .text_color(gpui::hsla(0.11, 1., 0.06, 1.))
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(waiting_for_project.to_string())
                });
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .pt_2()
                        .pl_3()
                        .child(div().id(("project", n)).role(Role::Heading).aria_label(name.clone()).flex_1().min_w_0().truncate().text_size(px(12.)).font_weight(gpui::FontWeight::MEDIUM).text_color(c.subtle).child(name))
                        .children(project_badge)
                        .child(
                            crate::icons::icon_button(("ctx-in", n), crate::icons::Icon::More, l.t("sidebar.more"), c)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.project_menu_for.as_ref() == Some(&id_ctx) {
                                        this.project_menu_for = None;
                                    } else {
                                        this.project_menu_for = Some(id_ctx.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            crate::icons::icon_button(("new-in", n), crate::icons::Icon::NewChat, l.with("sidebar.new_thread_in", "project", &project.name), c)
                                .on_click(cx.listener(move |this, _, window, cx| this.new_thread_in(&id, window, cx))),
                        )
                        .into_any_element(),
                );
                if self.project_menu_for.as_ref() == Some(&project.id) {
                    let id_edit = project.id.clone();
                    let id_cs = project.id.clone();
                    let id_grp_menu = id_grp.clone();
                    rows.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .mx_2()
                            .my_1()
                            .p_1()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.raised)
                            .child(
                                div()
                                    .id(("proj-edit", n))
                                    .role(Role::Button)
                                    .aria_label(l.t("project_form.edit_title"))
                                    .focusable()
                                    .tab_stop(true)
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c.hairline))
                                    .child(crate::icons::icon(crate::icons::Icon::Pencil, 14.0, c.subtle))
                                    .child(l.t("project_form.edit_title"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.project_menu_for = None;
                                        this.open_project_context_form(&id_edit, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id(("new-grp-in", n))
                                    .role(Role::Button)
                                    .aria_label(l.t("group.new"))
                                    .focusable()
                                    .tab_stop(true)
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c.hairline))
                                    .child(crate::icons::icon(crate::icons::Icon::FolderPlus, 14.0, c.subtle))
                                    .child(l.t("group.new"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.project_menu_for = None;
                                        this.begin_new_group(&id_grp_menu, window, cx);
                                    })),
                            )
                            .when(self.codesweep_ready() && project.folder.is_some(), |d| {
                                d.child(
                                    div()
                                        .id(("proj-cs", n))
                                        .role(Role::Button)
                                        .aria_label(l.t("codesweep.check_project"))
                                        .focusable()
                                        .tab_stop(true)
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_size(px(12.5))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c.hairline))
                                        .child(crate::icons::icon(crate::icons::Icon::Check, 14.0, c.subtle))
                                        .child(l.t("codesweep.check_project"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.project_menu_for = None;
                                            this.check_whole_project_codesweep(&id_cs, cx);
                                        })),
                                )
                            })
                            .into_any_element(),
                    );
                }
                if self.group_new_for.as_ref() == Some(&project.id) {
                    rows.push(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .child(div().flex_1().min_w_0().child(self.group_input.clone()))
                            .child(button(("grp-new-save", n), l.t("group.save"), c).on_click(cx.listener(|this, _, _, cx| this.commit_group_input(cx))))
                            .child(button(("grp-new-cancel", n), l.t("group.cancel"), c).on_click(cx.listener(|this, _, _, cx| {
                                this.group_new_for = None;
                                cx.notify();
                            })))
                            .into_any_element(),
                    );
                }
                let there = self.there_rows(self.threads_there_in(&project.name), l, c, cx);
                if threads.is_empty() && there.is_empty() {
                    rows.push(div().px_3().text_color(c.muted).child(text!(id = ("no-threads", n), l.t("sidebar.no_threads"))).into_any_element());
                }
                let groups = self
                    .group_files
                    .get(project.id.as_str())
                    .map(|f| f.context.groups.clone())
                    .unwrap_or_default();
                let make_thread_row = |rows: &mut Vec<AnyElement>, project_id: &ProjectId, thread: &Thread, groups: &[ks_code_core::projects_store::ConversationGroup]| {
                    let (id, id_beside, id_move, title) = (thread.id.clone(), thread.id.clone(), thread.id.clone(), self.title_of(&thread.title));
                    let pid_move = project_id.clone();
                    let turn = self.running.get(thread.id.as_str()).map(|r| &r.turn);
                    let (busy, waits) = (turn.is_some(), turn.is_some_and(|t| t.asked().is_some()));
                    let (label, elsewhere) = match self.elsewhere_marker(&thread.id, c) {
                        Some((name, marker)) => (l.with("connected.thread.on", "title", &title).replace("{name}", &name).into(), Some(marker)),
                        None => (title.clone(), None),
                    };
                    let move_open = self.group_move_for.as_ref().is_some_and(|(p, t)| p == project_id && t == &thread.id);
                    let tid_str = thread.id.0.clone();
                    let row_open = open == Some(&thread.id);
                    let row_hovered = self.hovered_thread.as_ref() == Some(&thread.id);
                    let show_row_actions = row_hovered;
                    let id_hover = thread.id.clone();
                    let id_archive = thread.id.clone();
                    let id_delete = thread.id.clone();
                    let dark_mode = c.bg == Colors::new(true).bg;
                    let short_time = if busy {
                        Some(l.t("sidebar.time.now"))
                    } else {
                        self.thread_times.get(thread.id.as_str()).map(|&at_ms| format_short_time(at_ms, l))
                    };
                    let state_mark: AnyElement = if waits {
                        crate::wide_view::render_task_mark(crate::wide_view::TaskMark::NeedsOwner, 12.0, 0, dark_mode, c).into_any_element()
                    } else if busy {
                        crate::wide_view::render_task_mark(crate::wide_view::TaskMark::Running, 12.0, 0, dark_mode, c).into_any_element()
                    } else {
                        div().size(px(12.)).flex_none().into_any_element()
                    };
                    let has_groups = !groups.is_empty();
                    rows.push(
                        row(ElementId::Name(format!("thread-{}", thread.id.as_str()).into()), label, row_open, c)
                            .h(px(32.))
                            .relative()
                            .overflow_hidden()
                            .when(busy, |d| d.aria_description(l.t(if waits { "turn.asks" } else { "turn.waiting" })))
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    if this.hovered_thread.as_ref() != Some(&id_hover) {
                                        this.hovered_thread = Some(id_hover.clone());
                                        cx.notify();
                                    }
                                } else if this.hovered_thread.as_ref() == Some(&id_hover) {
                                    this.hovered_thread = None;
                                    cx.notify();
                                }
                            }))
                            .when(has_groups, |d| {
                                d.on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.group_move_for.as_ref().is_some_and(|(p, t)| p == &pid_move && t == &id_move) {
                                        this.group_move_for = None;
                                    } else {
                                        this.group_move_for = Some((pid_move.clone(), id_move.clone()));
                                    }
                                    cx.notify();
                                }))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| this.show(&id, window, cx)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .size_full()
                                    .child(state_mark)
                                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(title))
                                    .children(elsewhere)
                                    .children(short_time.filter(|_| !show_row_actions).map(|t| {
                                        div().flex_none().text_size(px(11.)).text_color(c.muted).child(t)
                                    })),
                            )
                            .when(show_row_actions, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .right(px(4.))
                                        .top(px(2.))
                                        .bottom(px(2.))
                                        .pl_2()
                                        .flex()
                                        .items_center()
                                        .gap_0p5()
                                        .rounded(px(5.))
                                        .bg(c.raised)
                                        .when(open != Some(&thread.id), |tray| {
                                            tray.child(
                                                crate::icons::icon_button(
                                                    ElementId::Name(format!("beside-open-{tid_str}").into()),
                                                    crate::icons::Icon::Split,
                                                    l.t("beside.open"),
                                                    c,
                                                )
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.open_beside(&id_beside, window, cx);
                                                })),
                                            )
                                        })
                                        .child(
                                            crate::icons::icon_button(
                                                ElementId::Name(format!("archive-row-{tid_str}").into()),
                                                crate::icons::Icon::Archive,
                                                l.t("chats.archive"),
                                                c,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.archive_thread_with_undo(&id_archive, cx);
                                            })),
                                        )
                                        .child(
                                            crate::icons::icon_button_danger(
                                                ElementId::Name(format!("delete-row-{tid_str}").into()),
                                                crate::icons::Icon::Trash,
                                                l.t("chats.row.delete"),
                                                c,
                                            )
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.prompt_delete_thread(&id_delete, window, cx);
                                            })),
                                        ),
                                )
                            })
                            .into_any_element(),
                    );
                    if move_open {
                        let pid_none = project_id.clone();
                        let tid_none = thread.id.clone();
                        let mut bar = div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .px_3()
                            .pb_1()
                            .child(
                                button(ElementId::Name(format!("grp-to-none-{tid_str}").into()), l.t("group.none"), c)
                                    .text_size(px(11.))
                                    .on_click(cx.listener(move |this, _, _, cx| this.move_thread_to_group(&pid_none, &tid_none, None, cx))),
                            );
                        for (gi, g) in groups.iter().enumerate() {
                            let pid_to = project_id.clone();
                            let tid_to = thread.id.clone();
                            let gid_to = g.id.clone();
                            bar = bar.child(
                                button(ElementId::Name(format!("grp-to-{tid_str}-{gi}").into()), SharedString::from(g.name.clone()), c)
                                    .text_size(px(11.))
                                    .on_click(cx.listener(move |this, _, _, cx| this.move_thread_to_group(&pid_to, &tid_to, Some(&gid_to), cx))),
                            );
                        }
                        rows.push(bar.into_any_element());
                    }
                };
                if groups.is_empty() {
                    for thread in threads {
                        make_thread_row(&mut rows, &project.id, thread, &groups);
                    }
                } else {
                    let mut grouped_ids: HashSet<String> = HashSet::new();
                    for (gi, group) in groups.iter().enumerate() {
                        let members: Vec<&Thread> = threads
                            .iter()
                            .filter(|t| group.thread_ids.iter().any(|id| id == &t.id.0))
                            .collect();
                        for m in &members {
                            grouped_ids.insert(m.id.0.clone());
                        }
                        let pid_tog = project.id.clone();
                        let gid_tog = group.id.clone();
                        let pid_ren = project.id.clone();
                        let gid_ren = group.id.clone();
                        let name_ren = group.name.clone();
                        let pid_rm = project.id.clone();
                        let gid_rm = group.id.clone();
                        let chev = if group.collapsed { crate::icons::Icon::ChevR } else { crate::icons::Icon::ChevD };
                        rows.push(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .pl_2()
                                .pt_1()
                                .child(
                                    button(ElementId::Name(format!("grp-tog-{n}-{gi}").into()), SharedString::from(format!("{} ({})", group.name, members.len())), c)
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .flex_1()
                                        .min_w_0()
                                        .px_1()
                                        .text_size(px(12.))
                                        .text_color(c.subtle)
                                        .child(crate::icons::icon(chev, 12.0, c.subtle))
                                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_group_collapsed(&pid_tog, &gid_tog, cx))),
                                )
                                .child(
                                    crate::icons::icon_button(
                                        ElementId::Name(format!("grp-ren-{n}-{gi}").into()),
                                        crate::icons::Icon::Pencil,
                                        l.t("group.rename"),
                                        c,
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| this.begin_rename_group(&pid_ren, gid_ren.clone(), name_ren.clone(), window, cx))),
                                )
                                .child(
                                    crate::icons::icon_button(
                                        ElementId::Name(format!("grp-rm-{n}-{gi}").into()),
                                        crate::icons::Icon::X,
                                        l.t("group.remove"),
                                        c,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_group(&pid_rm, &gid_rm, cx))),
                                )
                                .into_any_element(),
                        );
                        if self.group_rename.as_ref().is_some_and(|(p, g)| p == &project.id && g == &group.id) {
                            rows.push(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py_1()
                                    .child(div().flex_1().min_w_0().child(self.group_input.clone()))
                                    .child(button(ElementId::Name(format!("grp-ren-save-{n}-{gi}").into()), l.t("group.save"), c).on_click(cx.listener(|this, _, _, cx| this.commit_group_input(cx))))
                                    .child(button(ElementId::Name(format!("grp-ren-cancel-{n}-{gi}").into()), l.t("group.cancel"), c).on_click(cx.listener(|this, _, _, cx| {
                                        this.group_rename = None;
                                        cx.notify();
                                    })))
                                    .into_any_element(),
                            );
                        }
                        if !group.collapsed {
                            for thread in members {
                                make_thread_row(&mut rows, &project.id, thread, &groups);
                            }
                        }
                    }
                    let ungrouped: Vec<&Thread> = threads.iter().filter(|t| !grouped_ids.contains(&t.id.0)).collect();
                    if !ungrouped.is_empty() {
                        rows.push(
                            div()
                                .px_3()
                                .pt_1()
                                .text_size(px(11.))
                                .text_color(c.muted)
                                .child(l.t("group.ungrouped"))
                                .into_any_element(),
                        );
                        for thread in ungrouped {
                            make_thread_row(&mut rows, &project.id, thread, &groups);
                        }
                    }
                }
                rows.extend(there);
            }
            rows.extend(self.there_groups(l, c, cx));
            if !self.archived_threads.is_empty() {
                let count = self.archived_threads.len();
                let chev = if self.archived_open { crate::icons::Icon::ChevD } else { crate::icons::Icon::ChevR };
                let heading = l.with("chats.archived.heading", "count", &count.to_string());
                rows.push(
                    div()
                        .pt_3()
                        .child(
                            div()
                                .id("archived-toggle")
                                .role(Role::Button)
                                .aria_label(heading.clone())
                                .aria_expanded(self.archived_open)
                                .focusable()
                                .tab_stop(true)
                                .w_full()
                                .px_2()
                                .py_1()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(c.subtle)
                                .cursor_pointer()
                                .hover(|s| s.bg(c.hairline).text_color(c.text))
                                .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                                .child(crate::icons::icon(chev, 12.0, c.subtle))
                                .child(heading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archived_open = !this.archived_open;
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
                if self.archived_open {
                    for thread in &self.archived_threads {
                        let tid_open = thread.id.clone();
                        let tid_restore = thread.id.clone();
                        let tid_del = thread.id.clone();
                        let tid_str = thread.id.0.clone();
                        let title = self.title_of(&thread.title);
                        rows.push(
                            row(ElementId::Name(format!("archived-{tid_str}").into()), title.clone(), open == Some(&thread.id), c)
                                .on_click(cx.listener(move |this, _, window, cx| this.show(&tid_open, window, cx)))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(div().flex_1().min_w_0().truncate().text_color(c.subtle).child(title))
                                        .child(
                                            button(ElementId::Name(format!("restore-{tid_str}").into()), l.t("chats.archived.bring_back"), c)
                                                .text_size(px(11.))
                                                .px_1()
                                                .py_0p5()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.unarchive_thread(&tid_restore, cx);
                                                })),
                                        )
                                        .child(
                                            button(ElementId::Name(format!("del-arch-{tid_str}").into()), l.t("chats.row.delete"), c)
                                                .text_size(px(11.))
                                                .px_1()
                                                .py_0p5()
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.prompt_delete_thread(&tid_del, window, cx);
                                                })),
                                        ),
                                )
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        let total_chats = self.total_chat_count();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(260.))
            .h_full()
            .border_r_1()
            .border_color(c.hairline)
            .bg(c.surface)
            // Room for macOS traffic-light buttons inside the transparent title bar (`Spec 42` win 11).
            .when(cfg!(target_os = "macos"), |d| {
                d.child(div().flex_none().h(px(36.)).w_full().window_control_area(gpui::WindowControlArea::Drag))
            })
            .child(
                div()
                    .p_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .relative()
                            .child(self.search.clone())
                            .child(
                                div()
                                    .absolute()
                                    .left(px(9.))
                                    .top_0()
                                    .bottom_0()
                                    .flex()
                                    .items_center()
                                    .child(crate::icons::icon(crate::icons::Icon::Search, 14.0, c.muted)),
                            ),
                    )
                    .child(if total_chats > 0 {
                        div()
                            .id("clear-all-chats")
                            .role(Role::Button)
                            .aria_label(l.t("chats.clear_all.label"))
                            .tooltip(crate::icons::tooltip(l.t("chats.clear_all.label"), c))
                            .focusable()
                            .tab_stop(true)
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.border)
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.5))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .hover(|s| s.bg(c.removed_bg).border_color(c.removed).text_color(c.removed))
                            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                            .child(crate::icons::icon(crate::icons::Icon::Trash, 14.0, c.subtle))
                            .child(l.t("chats.clear_all"))
                            .on_click(cx.listener(|this, _, window, cx| this.prompt_clear_all(window, cx)))
                            .into_any_element()
                    } else {
                        div()
                            .id("clear-all-chats-disabled")
                            .role(Role::Button)
                            .aria_label(l.t("chats.clear_all.label"))
                            .tooltip(crate::icons::tooltip(l.t("chats.clear_all.label"), c))
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.border)
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.5))
                            .text_color(c.subtle)
                            .opacity(0.45)
                            .cursor_default()
                            .whitespace_nowrap()
                            .child(crate::icons::icon(crate::icons::Icon::Trash, 14.0, c.subtle))
                            .child(l.t("chats.clear_all"))
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .id("threads")
                    .role(Role::Navigation)
                    .aria_label(l.t("sidebar.projects"))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_2()
                    .border_t_1()
                    .border_color(c.hairline)
                    .child(
                        div()
                            .id("new-project")
                            .role(Role::Button)
                            .aria_label(l.t("sidebar.new_project"))
                            .focusable()
                            .tab_stop(true)
                            .h(px(30.))
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.5))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.hairline).text_color(c.text))
                            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                            .child(crate::icons::icon(crate::icons::Icon::FolderPlus, 15.0, c.subtle))
                            .child(l.t("sidebar.new_project"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_project_form(window, cx))),
                    )
                    .child(
                        div()
                            .id("open-folder")
                            .role(Role::Button)
                            .aria_label(l.t("sidebar.open_folder"))
                            .focusable()
                            .tab_stop(true)
                            .h(px(30.))
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.5))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.hairline).text_color(c.text))
                            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                            .child(crate::icons::icon(crate::icons::Icon::Folder, 15.0, c.subtle))
                            .child(l.t("sidebar.open_folder"))
                            .on_click(cx.listener(|this, _, window, cx| this.open_folder(&OpenFolder, window, cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .pt_0p5()
                            .child(self.settings_button(l, c, cx))
                            .children(self.logs_button(l, c, cx))
                            .child(
                                crate::icons::icon_button_sized(
                                    "sidebar-report-problem",
                                    crate::icons::Icon::Flag,
                                    15.0,
                                    28.0,
                                    l.t("problem_report.title"),
                                    c.subtle,
                                    c,
                                )
                                .on_click(cx.listener(|this, _, window, cx| this.open_report_problem(window, cx))),
                            ),
                    ),
            )
    }

    fn available_model_choices(&self) -> Vec<(String, String)> {
        self.ordered_models()
            .into_iter()
            .map(|(m, d)| (crate::project_form_view::model_ref_id(&m), d.name.clone()))
            .collect()
    }

    fn subscribe_project_form(&mut self, view: &Entity<crate::project_form_view::ProjectFormView>, edit_project: Option<ProjectId>, window: &Window, cx: &mut Context<Self>) {
        let view_for_pick = view.clone();
        let view_for_err = view.clone();
        let window_handle = window.window_handle();
        let sub = cx.subscribe(view, move |this, _, event, cx| match event {
            crate::project_form_view::ProjectFormEvent::Create(draft) => {
                this.create_project_from_draft(draft, cx);
            }
            crate::project_form_view::ProjectFormEvent::SaveContext { project_id, draft } => {
                this.save_project_context_from_draft(project_id, draft, cx);
            }
            crate::project_form_view::ProjectFormEvent::Cancel => {
                this.pending_created_project = None;
                this.project_form = None;
                cx.notify();
            }
            crate::project_form_view::ProjectFormEvent::PickFolder | crate::project_form_view::ProjectFormEvent::PickFiles => {
                let is_folder = matches!(event, crate::project_form_view::ProjectFormEvent::PickFolder);
                let prompt = Some(this.language().t(if is_folder { "project_form.pick_folder" } else { "project_form.pick_files" }));
                let answer = cx.prompt_for_paths(PathPromptOptions {
                    files: !is_folder,
                    directories: is_folder,
                    multiple: !is_folder,
                    prompt,
                });
                let v = view_for_pick.clone();
                let wh = window_handle;
                cx.spawn(async move |_, cx| {
                    let Ok(Ok(Some(paths))) = answer.await else { return };
                    let _ = cx.update_window(wh, |_, _, cx| {
                        v.update(cx, |form, cx| form.add_picked_paths(paths, cx));
                    });
                })
                .detach();
            }
            crate::project_form_view::ProjectFormEvent::AlwaysAllowedRemoved(cmd) => {
                let target_proj = edit_project.clone();
                if let Some(proj) = target_proj
                    && let Some(folder) = this.project_folder_of(&proj)
                    && let Some(data) = this.ledger.data_folder().map(Path::to_path_buf)
                    && let Ok(mut file) = ks_code_core::projects_store::load(&this.ledger, &data, proj.as_str())
                {
                    let folder_str = folder.to_string_lossy();
                    if file.context.remove_always_allowed(&folder_str, cmd) {
                        if let Err(e) = ks_code_core::projects_store::save(&this.ledger, &data, proj.as_str(), &file) {
                            let msg = e.to_string();
                            view_for_err.update(cx, |form, cx| form.set_error(Some(msg.clone()), cx));
                            this.error = Some(msg.into());
                        }
                        cx.notify();
                    }
                }
            }
            crate::project_form_view::ProjectFormEvent::ValidationError(msg) => {
                this.error = Some(msg.clone().into());
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
    }

    fn open_project_form(&mut self, window: &Window, cx: &mut Context<Self>) {
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let lang = self.language();
        let models = self.available_model_choices();
        let view = cx.new(|cx| crate::project_form_view::ProjectFormView::for_new(models, dark, lang, cx));
        self.subscribe_project_form(&view, None, window, cx);
        self.pending_created_project = None;
        self.project_form = Some(view);
        self.wide_board_shown = false;
        self.settings_shown = false;
        self.logs_page.shown = false;
        cx.notify();
    }

    pub(in crate::shell) fn open_project_context_form(&mut self, project_id: &ProjectId, window: &Window, cx: &mut Context<Self>) {
        let dark = self.settings.theme.is_dark(system_is_dark(window));
        let lang = self.language();
        let models = self.available_model_choices();
        let name = self
            .projects
            .iter()
            .find(|(p, _)| &p.id == project_id)
            .map(|(p, _)| p.name.clone())
            .unwrap_or_default();
        let pctx = self
            .ledger
            .data_folder()
            .and_then(|d| ks_code_core::projects_store::load(&self.ledger, d, project_id.as_str()).ok())
            .map(|f| f.context)
            .unwrap_or_default();
        let pid_str = project_id.as_str().to_owned();
        let view = cx.new(|cx| crate::project_form_view::ProjectFormView::for_editing_context(pid_str, name, &pctx, models, dark, lang, cx));
        self.subscribe_project_form(&view, Some(project_id.clone()), window, cx);
        self.project_form = Some(view);
        self.wide_board_shown = false;
        self.settings_shown = false;
        self.logs_page.shown = false;
        cx.notify();
    }

    fn save_project_context_from_draft(&mut self, project_id: &str, draft: &crate::project_form_view::ProjectFormDraft, cx: &mut Context<Self>) {
        let mut pctx = match draft.to_context() {
            Ok(c) => c,
            Err(msg) => {
                if let Some(form) = self.project_form.clone() {
                    form.update(cx, |v, cx| v.set_error(Some(msg.to_owned()), cx));
                }
                self.error = Some(msg.into());
                cx.notify();
                return;
            }
        };
        if let Some(data_dir) = self.ledger.data_folder().map(Path::to_path_buf) {
            let existing = ks_code_core::projects_store::load(&self.ledger, &data_dir, project_id).ok();
            let existing_notes = existing.as_ref().map(|f| f.area_notes.clone()).unwrap_or_default();
            if let Some(prev) = existing {
                pctx.groups = prev.context.groups;
                if pctx.active_folder.is_none()
                    && let Some(prev_active) = prev.context.active_folder
                    && pctx.items.iter().any(|it| match it {
                        ks_code_core::projects_store::ContextItem::Folder { path, .. } => {
                            ks_code_core::files::same_folder(path, &prev_active)
                        }
                        _ => false,
                    })
                {
                    pctx.active_folder = Some(prev_active);
                }
            }
            let file = ks_code_core::projects_store::ProjectFile { context: pctx, area_notes: existing_notes };
            if let Err(e) = ks_code_core::projects_store::save(&self.ledger, &data_dir, project_id, &file) {
                let msg = e.to_string();
                if let Some(form) = self.project_form.clone() {
                    form.update(cx, |v, cx| v.set_error(Some(msg.clone()), cx));
                }
                self.error = Some(msg.into());
                cx.notify();
                return;
            }
            self.group_files.insert(project_id.to_owned(), file);
        }
        self.project_form = None;
        self.reload_sidebar();
        cx.notify();
    }

    fn create_project_from_draft(&mut self, draft: &crate::project_form_view::ProjectFormDraft, cx: &mut Context<Self>) {
        let name = draft.name.trim();
        if name.is_empty() {
            return;
        }
        // Point 7: validate context BEFORE creating the project; keep form open with error on failure.
        let pctx = match draft.to_context() {
            Ok(c) => c,
            Err(msg) => {
                if let Some(form) = self.project_form.clone() {
                    form.update(cx, |v, cx| v.set_error(Some(msg.to_owned()), cx));
                }
                self.error = Some(msg.into());
                cx.notify();
                return;
            }
        };
        let first_folder = draft
            .items
            .iter()
            .find(|it| it.kind == crate::project_form_view::FormItemKind::Folder && it.writable)
            .or_else(|| draft.items.iter().find(|it| it.kind == crate::project_form_view::FormItemKind::Folder))
            .map(|it| ks_code_core::files::strip_verbatim_prefix(&it.value));
        // Reuse ONLY the project this exact form created on a previous failed context save.
        let retry_id = self
            .pending_created_project
            .as_ref()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, id)| id.clone());
        let project_id = match retry_id {
            Some(id) => id,
            None => {
                if self.projects.iter().any(|(p, _)| p.name.trim().eq_ignore_ascii_case(name)) {
                    let msg = self.language().t("project_form.error.duplicate_name").to_string();
                    if let Some(form) = self.project_form.clone() {
                        form.update(cx, |v, cx| v.set_error(Some(msg.clone()), cx));
                    }
                    self.error = Some(msg.into());
                    cx.notify();
                    return;
                }
                let added = self.ledger.add_project(name, first_folder.as_deref());
                let Some(id) = self.ok(added) else {
                    return;
                };
                self.pending_created_project = Some((name.to_owned(), id.clone()));
                id
            }
        };
        if let Some(data_dir) = self.ledger.data_folder().map(Path::to_path_buf) {
            let file = ks_code_core::projects_store::ProjectFile { context: pctx, area_notes: Default::default() };
            if let Err(e) = ks_code_core::projects_store::save(&self.ledger, &data_dir, project_id.as_str(), &file) {
                let msg = e.to_string();
                if let Some(form) = self.project_form.clone() {
                    form.update(cx, |v, cx| v.set_error(Some(msg.clone()), cx));
                }
                self.error = Some(msg.into());
                cx.notify();
                return;
            }
            self.group_files.insert(project_id.0.clone(), file);
        }
        self.pending_created_project = None;
        self.project_form = None;
        self.reload_sidebar();
        cx.notify();
    }

    pub(in crate::shell) fn toggle_wide_board(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.wide_board_shown = !self.wide_board_shown;
        self.project_form = None;
        if self.wide_board_shown {
            let dark = self.settings.theme.is_dark(system_is_dark(window));
            let _ = self.build_wide_board(dark, cx);
        }
        cx.notify();
    }

    fn refresh_wide_board_if_open(&mut self, cx: &mut Context<Self>) {
        if self.wide_board_shown && let Some(existing) = self.wide_board.clone() {
            let data = self.wide_view_data();
            let lang = self.language();
            existing.update(cx, |v, cx| {
                v.data = data;
                v.language = lang;
                cx.notify();
            });
        }
    }

    fn wide_view_data(&self) -> crate::wide_view::WideViewData {
        use crate::wide_view::{WideBucket, WideReason, WideTaskRow, WideViewData, wait_minutes_since};

        let now_ms = ks_code_core::attention::now_ms() as i64;
        let project_name_of = |pid: &ProjectId| {
            self.projects
                .iter()
                .find(|(p, _)| &p.id == pid)
                .map(|(p, _)| p.name.clone())
                .unwrap_or_default()
        };
        let open_proj_id = self.open.as_ref().map(|t| t.project.clone());
        let open_proj_name = open_proj_id
            .as_ref()
            .map(project_name_of)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Karya Code".into());
        let open_goal = open_proj_id
            .as_ref()
            .and_then(|pid| {
                let data = self.ledger.data_folder()?;
                ks_code_core::projects_store::load(&self.ledger, data, pid.as_str()).ok()
            })
            .map(|f| f.context.goal)
            .unwrap_or_default();

        let mut rows = Vec::new();
        let mut next_id = 1u64;
        for w in self.attention.pending() {
            let reason = match w.reason {
                ks_code_core::attention::Reason::Release => WideReason::Release,
                ks_code_core::attention::Reason::Permission => WideReason::Permission,
                ks_code_core::attention::Reason::Question => WideReason::Question,
                ks_code_core::attention::Reason::Review => WideReason::Review,
            };
            let p_name = project_name_of(&w.project);
            rows.push(WideTaskRow {
                id: next_id,
                thread_id: w.thread.0.clone(),
                helper_id: w.task.clone(),
                project_id: w.project.0.clone(),
                project_name: p_name,
                area: None,
                title: w.sentence.clone(),
                model: String::new(),
                bucket: WideBucket::Waiting,
                reason: Some(reason),
                wait_minutes: wait_minutes_since(w.since_ms as i64, now_ms),
                step_done: 0,
                step_total: 0,
                now_doing: None,
                ask: Some(w.sentence),
                summary: (!w.detail.is_empty()).then_some(w.detail),
            });
            next_id += 1;
        }
        let open_tid = self.open.as_ref().map(|t| t.id.0.clone()).unwrap_or_default();
        let open_pid = open_proj_id.as_ref().map(|p| p.0.clone()).unwrap_or_default();
        for h in self.current_helpers() {
            let rec = self.thread_helper_records.iter().find(|r| r.id == h.id);
            if rec.and_then(|r| r.review_state.as_deref()) == Some("settled") {
                rows.push(WideTaskRow {
                    id: next_id,
                    thread_id: open_tid.clone(),
                    helper_id: Some(h.id.clone()),
                    project_id: open_pid.clone(),
                    project_name: open_proj_name.clone(),
                    area: None,
                    title: h.title,
                    model: self.model_name(&h.model).to_string(),
                    bucket: WideBucket::Settled,
                    reason: None,
                    wait_minutes: 0,
                    step_done: h.steps.len(),
                    step_total: h.steps.len(),
                    now_doing: None,
                    ask: None,
                    summary: (!h.report.is_empty()).then_some(h.report),
                });
                next_id += 1;
            } else if h.state == HelperState::Running {
                let done = h.steps.iter().filter(|(_, d)| *d).count();
                rows.push(WideTaskRow {
                    id: next_id,
                    thread_id: open_tid.clone(),
                    helper_id: Some(h.id.clone()),
                    project_id: open_pid.clone(),
                    project_name: open_proj_name.clone(),
                    area: None,
                    title: h.title,
                    model: self.model_name(&h.model).to_string(),
                    bucket: WideBucket::Running,
                    reason: None,
                    wait_minutes: 0,
                    step_done: done,
                    step_total: h.steps.len(),
                    now_doing: (!h.current_action.is_empty()).then_some(h.current_action),
                    ask: None,
                    summary: None,
                });
                next_id += 1;
            }
        }
        WideViewData {
            open_project_id: open_proj_id.map(|p| p.0),
            project_name: open_proj_name,
            project_goal: open_goal,
            queued_count: 0,
            thread_count: self.projects.iter().map(|(_, ts)| ts.len()).sum(),
            has_other_projects: self.projects.len() > 1,
            filter_to_open_project: false,
            tasks: rows,
        }
    }

    fn build_wide_board(&mut self, dark: bool, cx: &mut Context<Self>) -> Entity<crate::wide_view::WideView> {
        let data = self.wide_view_data();
        let lang = self.language();
        match self.wide_board.clone() {
            Some(existing) => {
                existing.update(cx, |v, cx| {
                    let keep_filter = v.data.filter_to_open_project;
                    v.data = crate::wide_view::WideViewData {
                        filter_to_open_project: keep_filter,
                        ..data
                    };
                    v.dark = dark;
                    v.language = lang;
                    cx.notify();
                });
                existing
            }
            None => {
                let created = cx.new(|_| crate::wide_view::WideView::new(data, dark, lang));
                let sub = cx.subscribe(&created, |this, _, event: &crate::wide_view::WideViewEvent, cx| {
                    let crate::wide_view::WideViewEvent::OpenTask { thread_id, helper_id } = event;
                    this.wide_board_shown = false;
                    if !thread_id.is_empty() && this.ledger.thread(&ThreadId(thread_id.clone())).is_ok_and(|t| t.is_some()) {
                        this.open_thread(&ThreadId(thread_id.clone()), cx);
                    }
                    if helper_id.is_some() {
                        this.open_agents_pane(cx);
                    }
                    cx.notify();
                });
                self._subscriptions.push(sub);
                self.wide_board = Some(created.clone());
                created
            }
        }
    }

    /// Ensures every pending free-text `Question` row has an inline `Field` entity
    /// (needed after app restart when `attention_inputs` starts empty, `08:31` point 1).
    pub(in crate::shell) fn sync_attention_inputs(&mut self, cx: &mut Context<Self>) {
        for row in self.attention.pending() {
            if row.reason == Reason::Question
                && row.choices.is_empty()
                && !self.attention_inputs.contains_key(&row.id)
            {
                let field = cx.new(|cx| Field::new("attention-input", 1, cx));
                self.attention_inputs.insert(row.id, field);
            }
        }
    }

    /// Re-publishes any asks put back when Bypass was turned off mid-`approver` (`08:31` point 6).
    pub(in crate::shell) fn drain_requeued_asks(&mut self) {
        let mut to_push = Vec::new();
        for (tid, running) in &mut self.running {
            let drained = running.turn.drain_requeued_asks();
            if !drained.is_empty() {
                let project = running.turn.project().clone();
                for ask in drained {
                    to_push.push((project.clone(), ThreadId(tid.clone()), ask));
                }
            }
        }
        let changed = !to_push.is_empty();
        for (project, thread, ask) in to_push {
            let allow_always = self.project_file_readable(&project)
                && ask.kind == AskKind::Command
                && ask.server.is_none()
                && !ask.is_guarded()
                && ask.detail.trim().is_empty();
            let _ = self.attention.push_ask_with_options(
                project,
                thread,
                None,
                &ask,
                ks_code_core::attention::now_ms(),
                allow_always,
            );
        }
        if changed {
            self.invalidate_agents_pane();
            self.refresh_needs_you_badge();
        }
    }

    fn turn_off_bypass(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.trusts.insert(thread.0.clone(), Trust::Ask);
        ks_code_core::journal::record_permission_event("bypass-off");
        if let Some(running) = self.running.get_mut(thread.as_str()) {
            running.turn.revoke_bypass_approvals();
        }
        self.drain_requeued_asks();
        let label = self.trusts.get(thread.as_str()).copied().unwrap_or_default().word().to_string();
        self.door_broadcast(ks_code_core::door::DoorDeltaKind::TrustChanged { thread_id: thread.clone(), trust_label: label }, Some(thread.clone()));
        self.sync_beside_if_open(thread, cx);
        cx.notify();
    }

    fn confirm_enable_bypass(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.bypass_confirm = None;
        self.trusts.insert(thread.0.clone(), Trust::All);
        ks_code_core::journal::record_permission_event("bypass-on");
        if self.running.contains_key(thread.as_str()) {
            self.allow_trusted(thread);
            if let Some(waker) = self.running.get_mut(thread.as_str()).and_then(|r| r.decided.take()) {
                waker.wake();
            }
        }
        let label = self.trusts.get(thread.as_str()).copied().unwrap_or_default().word().to_string();
        self.door_broadcast(ks_code_core::door::DoorDeltaKind::TrustChanged { thread_id: thread.clone(), trust_label: label }, Some(thread.clone()));
        self.sync_beside_if_open(thread, cx);
        self.invalidate_agents_pane();
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        cx.notify();
    }

    fn bypass_confirm_panel(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let thread = self.bypass_confirm.clone()?;
        let title = l.t("trust.bypass.title");
        let body = l.t("trust.bypass.confirm");
        let thread_yes = thread.clone();
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::hsla(0., 0., 0., 0.45))
                    .occlude()
                    .child(
                        div()
                            .id("bypass-confirm-dialog")
                            .role(Role::AlertDialog)
                            .aria_label(format!("{title}. {body}"))
                            .w(px(460.))
                            .p_5()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(c.warning)
                            .bg(c.raised)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(c.text).child(title))
                            .child(div().text_size(px(14.)).text_color(c.text).child(body))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        primary("bypass-cancel", l.t("trust.bypass.cancel"), c).on_click(cx.listener(|this, _, _, cx| {
                                            this.bypass_confirm = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        button("bypass-enable", l.t("trust.bypass.enable"), c)
                                            .border_color(c.warning)
                                            .text_color(c.warning)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.confirm_enable_bypass(&thread_yes, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn delete_confirm_panel(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let confirm = self.delete_confirm.as_ref()?;
        let mut details: Vec<SharedString> = Vec::new();
        let (title, confirm_label, lent, running_count, show_remove_projects, remove_projects) = match confirm {
            DeleteConfirm::All {
                active_count,
                archived_count,
                pinned_count,
                remove_projects,
                running_count,
                lent,
            } => {
                let total = active_count + archived_count;
                let msg = if *archived_count > 0 {
                    l.with("chats.clear_all.title_with_archived", "count", &total.to_string())
                        .replace("{active}", &active_count.to_string())
                        .replace("{archived}", &archived_count.to_string())
                        .into()
                } else {
                    l.with("chats.clear_all.title", "count", &total.to_string())
                };
                if *pinned_count > 0 {
                    details.push(l.with("chats.delete.pinned_note", "count", &pinned_count.to_string()));
                }
                (msg, l.t("chats.clear_all.confirm"), *lent, *running_count, true, *remove_projects)
            }
            DeleteConfirm::One {
                title,
                child_titles,
                pinned_count,
                running_count,
                lent,
                ..
            } => {
                let msg = l.with("chats.delete.title", "title", title);
                if !child_titles.is_empty() {
                    details.push(
                        l.with("chats.delete.branches_note", "count", &child_titles.len().to_string())
                            .replace("{names}", &child_titles.join(", "))
                            .into(),
                    );
                }
                if *pinned_count > 0 {
                    details.push(l.with("chats.delete.pinned_note", "count", &pinned_count.to_string()));
                }
                (msg, l.t("chats.delete.confirm"), *lent, *running_count, false, false)
            }
        };

        let cancel = button("delete-cancel", l.t("chats.delete.cancel"), c)
            .track_focus(&self.delete_cancel_focus)
            .border_color(c.border)
            .on_click(cx.listener(|this, _, window, cx| {
                this.delete_confirm = None;
                this.focus_main(window, cx);
                cx.notify();
            }));

        let action = if lent {
            None
        } else if running_count > 0 {
            Some(
                button("delete-stop-and-go", l.t("chats.delete.stop_and_delete"), c)
                    .border_color(c.warning)
                    .text_color(c.warning)
                    .on_click(cx.listener(|this, _, window, cx| this.execute_delete_confirm(true, window, cx))),
            )
        } else {
            Some(
                button("delete-confirm", confirm_label, c)
                    .border_color(c.warning)
                    .text_color(c.warning)
                    .on_click(cx.listener(|this, _, window, cx| this.execute_delete_confirm(false, window, cx))),
            )
        };

        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::hsla(0., 0., 0., 0.45))
                    .occlude()
                    .child(
                        div()
                            .id("delete-confirm-dialog")
                            .role(Role::AlertDialog)
                            .aria_label(title.clone())
                            .w(px(460.))
                            .p_5()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(c.warning)
                            .bg(c.raised)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(c.text).child(title))
                            .children(details.into_iter().map(|d| div().text_size(px(13.)).text_color(c.subtle).child(d)))
                            .when(show_remove_projects && !lent, |d| {
                                let label = l.t("chats.clear_all.remove_projects");
                                let check_icon = if remove_projects { crate::icons::Icon::CheckBox } else { crate::icons::Icon::Square };
                                d.child(
                                    div()
                                        .id("clear-all-remove-projects")
                                        .role(Role::CheckBox)
                                        .aria_label(label.clone())
                                        .aria_toggled(gpui::Toggled::from(remove_projects))
                                        .focusable()
                                        .tab_stop(true)
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(DeleteConfirm::All { remove_projects, .. }) = &mut this.delete_confirm {
                                                *remove_projects = !*remove_projects;
                                                cx.notify();
                                            }
                                        }))
                                        .child(crate::icons::icon(check_icon, 16.0, if remove_projects { c.accent } else { c.subtle }))
                                        .child(div().text_size(px(13.)).text_color(c.text).child(label)),
                                )
                            })
                            .when(lent, |d| {
                                d.child(div().text_size(px(13.)).text_color(c.warning).child(l.t("chats.delete.lent")))
                            })
                            .when(!lent && running_count > 0, |d| {
                                d.child(div().text_size(px(13.)).text_color(c.warning).child(l.t("chats.delete.running")))
                            })
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(cancel)
                                    .children(action),
                            ),
                    ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn archive_undo_banner(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let (_, title, started) = self.archive_undo.as_ref()?;
        if started.elapsed() > Duration::from_secs(ks_code_core::deleted_store::ARCHIVE_UNDO_SECS as u64) {
            return None;
        }
        let msg = l.with("chats.archived.undo_banner", "title", title);
        Some(
            div()
                .id("archive-undo-banner")
                .role(Role::Status)
                .aria_label(msg.clone())
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(c.border)
                .bg(c.raised)
                .child(div().text_size(px(13.)).child(text!(msg)))
                .child(
                    button("archive-undo-btn", l.t("chats.archived.undo"), c)
                        .border_color(c.border)
                        .on_click(cx.listener(|this, _, _, cx| this.undo_archive(cx))),
                ),
        )
    }

    pub(super) fn settings_button(&self, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let active = self.settings_shown;
        div()
            .id("settings")
            .role(Role::Button)
            .aria_label(l.t("sidebar.settings"))
            .aria_selected(active)
            .tooltip(crate::icons::tooltip(l.t("sidebar.settings"), c))
            .focusable()
            .tab_stop(true)
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(active, |d| d.bg(c.raised))
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(12.5))
            .text_color(if active { c.text } else { c.subtle })
            .cursor_pointer()
            .whitespace_nowrap()
            .hover(|s| s.bg(c.hairline).text_color(c.text))
            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
            .child(crate::icons::icon(crate::icons::Icon::Settings, 15.0, if active { c.text } else { c.subtle }))
            .child(div().truncate().child(l.t("sidebar.settings")))
            .on_click(cx.listener(|this, _, window, cx| this.show_settings(&ShowSettings, window, cx)))
    }

    fn current_helpers(&self) -> Vec<Helper> {
        let mut out: Vec<Helper> = self.open_turn().map(Turn::helpers).unwrap_or_default();
        if let Some(thread) = &self.open {
            if let Some(sw) = self.standalone_workers.get(thread.id.as_str()) {
                for h in sw.all() {
                    if let Some(existing) = out.iter_mut().find(|e| e.id == h.id) {
                        *existing = h;
                    } else {
                        out.push(h);
                    }
                }
            }
            for p in &self.thread_helpers {
                if out.iter().any(|e| e.id == p.id) {
                    continue;
                }
                let tracked = self
                    .thread_helper_records
                    .iter()
                    .find(|r| r.id == p.id)
                    .is_some_and(|r| matches!(r.review_state.as_deref(), Some("settled" | "review")));
                let relevant = tracked
                    || matches!(p.state, HelperState::Waiting | HelperState::Running)
                    || (p.branch.is_some() && !p.applied && !matches!(p.state, HelperState::HandedOver));
                if relevant {
                    out.push(p.clone());
                }
            }
        }
        out
    }

    fn current_recovery_warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(turn) = self.open_turn() {
            for (path, _) in turn.recovery_warnings() {
                out.push(path.display().to_string());
            }
        }
        if let Some(thread) = &self.open
            && let Some(sw) = self.standalone_workers.get(thread.id.as_str())
        {
            for (path, _) in sw.recovery_warnings() {
                out.push(path.display().to_string());
            }
        }
        out
    }

    fn open_handover_picker(&mut self, target: HandOverTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.handover_target = Some(target);
        self.open_popup(Popup::HandOver, window, cx);
    }

    fn request_handover(&mut self, target: HandOverTarget, model: ModelRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let untold = Turn::untold(&self.ledger, &self.providers, &thread, &model)
            .map(|u| u.map(|(project, p)| (project, (p.known_as(), p.name.clone()))));
        match self.ok(untold) {
            None => return,
            Some(Some((project, provider))) => {
                self.set_telling(Telling {
                    thread,
                    project,
                    provider,
                    question: String::new(),
                    model,
                    mode: self.mode(),
                    handover: Some(target),
                });
                cx.notify();
                return;
            }
            Some(None) => {}
        }
        self.execute_handover(target, model, window, cx);
    }

    fn execute_handover(&mut self, target: HandOverTarget, model: ModelRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().cloned() else { return };
        match target {
            HandOverTarget::Leader => {
                let switched = self.ledger.switch_model(&thread.id, &model);
                if self.ok(switched).is_some() {
                    ks_code_core::journal::record_handover(&model.provider, &model.model);
                    self.settings.model = Some(model.clone());
                    let q = self.language().t("handover.continue_question").to_string();
                    self.begin(&q, &model, self.mode(), window, cx);
                }
            }
            HandOverTarget::Compact { focus } => {
                let _ = self.start_compact_for(&thread.id, focus.as_deref(), false, None, true, cx);
            }
            HandOverTarget::Helper(id) => {
                let res = if let Some(running) = self.running.get_mut(thread.id.as_str()) {
                    running.turn.hand_over_helper(&id, &model).map(|_| ())
                } else {
                    self.with_thread_workers(&thread, &model, |w, p| w.hand_over(&id, &model, p).map(|_| ()))
                };
                if let Err(reason) = res {
                    self.error = Some(reason.into());
                }
                self.reload_thread();
            }
            HandOverTarget::AllWaiting => {
                let res = if let Some(running) = self.running.get_mut(thread.id.as_str()) {
                    running.turn.hand_over_all_waiting(&model).map(|_| ())
                } else {
                    self.with_thread_workers(&thread, &model, |w, p| w.hand_over_all_waiting(&model, p).map(|_| ()))
                };
                if let Err(reason) = res {
                    self.error = Some(reason.into());
                }
                self.reload_thread();
            }
        }
        cx.notify();
    }

    fn with_thread_workers<F>(&mut self, thread: &Thread, model: &ModelRef, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut Workers, &Providers) -> Result<(), String>,
    {
        let Some(data) = self.data_folder() else {
            return Err("No data folder.".into());
        };
        let Some(helpers) = self.settings.helpers(&data) else {
            return Err("Helpers are turned off in Settings.".into());
        };
        let folder = self
            .projects
            .iter()
            .find(|(p, _)| p.id == thread.project)
            .and_then(|(p, _)| p.folder.as_deref())
            .map(PathBuf::from)
            .ok_or_else(|| "This project has no folder.".to_owned())?;
        let agreed = self.ledger.agreed(&thread.project).map_err(|e| e.to_string())?;
        let providers = self.providers.clone().with_helpers(Some(helpers.clone()));
        let key = thread.id.0.clone();
        if !self.standalone_workers.contains_key(&key) {
            let store = self.helper_store(&thread.id).ok_or_else(|| "No data folder.".to_owned())?;
            let w = Workers::new(helpers, folder, model.clone(), true, &format!("ho-{}", thread.id.as_str()), agreed.clone())
                .with_gates(self.gate_logs.entry(thread.id.0.clone()).or_default().clone())
                .with_store(store);
            self.standalone_workers.insert(key.clone(), w);
        }
        let w = self.standalone_workers.get_mut(&key).expect("inserted above");
        // Always refresh project consent so newly agreed providers work immediately.
        w.set_agreed(agreed);
        f(w, &providers)
    }

    /// The helpers of the open thread's answer (plus persisted waiting/unapplied ones), one line each.
    fn helpers_line(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let all = self.current_helpers();
        let warnings = self.current_recovery_warnings();
        if all.is_empty() && warnings.is_empty() {
            return None;
        }
        let waiting_count = all.iter().filter(|h| h.state == HelperState::Waiting).count();
        let mut lines: Vec<AnyElement> = Vec::new();
        for (n, path) in warnings.iter().enumerate() {
            let said = l.with("helpers.recovery_failed", "path", path);
            lines.push(div().flex_none().text_color(c.warning).child(text!(id = ("helper-warn", n), said)).into_any_element());
        }
        for (n, h) in all.iter().enumerate() {
            let state = match h.state {
                HelperState::Running => l.t("helpers.running"),
                HelperState::Done => l.t("helpers.done"),
                HelperState::Waiting => l.t("helpers.waiting"),
                HelperState::Stopped => l.t("helpers.stopped"),
                HelperState::Failed => l.t("helpers.failed"),
                HelperState::HandedOver => match &h.handed_over_to {
                    Some(to) => l.with("helpers.handed_over_to", "id", to),
                    None => l.t("helpers.handed_over"),
                },
            };
            let reset_note = (h.state == HelperState::Waiting).then(|| {
                match &h.reset_at {
                    Some(t) => l.with("handover.reset_at", "time", t),
                    None => l.t("handover.no_reset_time"),
                }
            });
            let line = SharedString::from(format!("{}: {} ({})", h.title, state, self.model_name(&h.model)));
            let row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().flex_none().truncate().child(text!(id = ("helper", n), line)))
                .children(reset_note.map(|r| div().flex_none().text_color(c.subtle).child(text!(id = ("helper-reset", n), r))))
                .when(h.state == HelperState::Waiting, |d| {
                    d.child(self.handover_button(("helper-go-on", n), l.t("handover.go_on"), HandOverTarget::Helper(h.id.clone()), cx))
                });
            lines.push(row.into_any_element());
        }
        if waiting_count >= 1 {
            lines.push(
                div()
                    .pt_1()
                    .child(self.handover_button("helpers-hand-all", l.t("handover.all_waiting"), HandOverTarget::AllWaiting, cx))
                    .into_any_element(),
            );
        }
        Some(div().id("helpers").role(Role::Status).aria_label(l.t("helpers.title")).max_h(px(160.)).overflow_y_scroll().flex().flex_col().gap_1().text_size(px(13.)).text_color(c.subtle).children(lines))
    }

    fn copyable_rows(&self) -> Vec<crate::selectable_text::CopyableRow> {
        let start = self.visible_entry_start();
        let mut rows: Vec<crate::selectable_text::CopyableRow> = self
            .entries
            .iter()
            .enumerate()
            .map(|(idx, e)| {
                let is_visible = idx >= start;
                let text = match &e.body {
                    Body::Message { text, .. } => text.clone(),
                    Body::Tool { name, input, result, .. } => {
                        let summary = tool_summary::summarize_tool_call(name, input);
                        let mut parts = Vec::new();
                        if let Some(d) = summary.detail() {
                            parts.push(d.to_owned());
                        } else {
                            parts.push(input.clone());
                        }
                        if let Some((_, output)) = result
                            && !output.is_empty()
                        {
                            parts.push(output.clone());
                        }
                        parts.join("\n\n")
                    }
                    _ => String::new(),
                };
                crate::selectable_text::CopyableRow::new(idx, text.clone(), is_visible && !text.is_empty())
            })
            .collect();
        if let Some(t) = self.live_there() {
            rows.push(crate::selectable_text::CopyableRow::new(self.entries.len(), t.to_owned(), true));
        } else if let Some(turn) = self.open_turn()
            && !turn.text.is_empty()
        {
            rows.push(crate::selectable_text::CopyableRow::new(self.entries.len(), turn.text.clone(), true));
        }
        rows
    }

    fn selection_change_cb(&self, cx: &Context<Self>) -> crate::selectable_text::SelectionChangeCallback {
        let weak = cx.entity().downgrade();
        std::rc::Rc::new(move |window: &mut Window, app: &mut App| {
            let _ = weak.update(app, |this, cx| {
                if !this.chat_focus.is_focused(window) {
                    window.focus(&this.chat_focus, cx);
                }
                cx.notify();
            });
        })
    }

    fn entry(&mut self, n: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let n = self.visible_entry_start() + n;
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let sel_state = std::rc::Rc::clone(&self.chat_selection);
        let on_sel_change = self.selection_change_cb(cx);
        let note = |text: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = ("note", n), text));
        let content = match self.entries.get(n) {
            None => {
                // The answer that is arriving there, on the computer that writes in the thread.
                if let Some(text) = self.live_there() {
                    let name = self.holder_there().map_or_else(|| l.t("connected.thread.another"), |h| self.computer_name(&h));
                    let body = message_text(n, text, l, c, sel_state, on_sel_change);
                    return div().w_full().flex().justify_center().px_4().py_2().child(div().w_full().min_w_0().max_w(px(760.)).child(who(name, c)).child(body)).into_any_element();
                }
                // The answer that is arriving.
                let Some(turn) = self.open_turn() else { return div().into_any_element() };
                let body = if turn.text.is_empty() {
                    div().child(note(l.t(if turn.asked().is_some() { "turn.asks" } else { "turn.waiting" })))
                } else {
                    message_text(n, &turn.text, l, c, sel_state, on_sel_change)
                };
                div().child(who(self.model_name(&turn.model), c)).child(body)
            }
            Some(entry) => match &entry.body {
                Body::Message { role, text, model, .. } => {
                    let (copied, at, mine) = (text.clone(), entry.seq, *role == Writer::User);
                    let karya_started = mine
                        && (ks_code_core::peer_review::is_karya_started_message(text)
                            || self
                                .open
                                .as_ref()
                                .is_some_and(|t| self.karya_started_messages.contains(&(t.id.0.clone(), at))));
                    // Model name only when the model changes from the previous assistant message (`Spec 42` win 7).
                    let show_model_name = !mine
                        && model.is_some()
                        && self.entries[..n].iter().rev().find_map(|prev| match &prev.body {
                            Body::Message { role: Writer::Assistant, model: pm, .. } => Some(pm.as_ref()),
                            _ => None,
                        }) != Some(model.as_ref());
                    let model_label = model.as_ref().map(|m| self.model_name(m)).unwrap_or_default();
                    let is_last_answer = !mine
                        && !self.entries[n + 1..].iter().any(|next| {
                            matches!(&next.body, Body::Message { role: Writer::Assistant, .. })
                        });
                    let row_hovered = self.hovered_entry == Some(n);
                    let show_all_actions = row_hovered;
                    let show_copy_only = !show_all_actions && is_last_answer;
                    let body_el: AnyElement = if mine {
                        message_text(n, text, l, c, sel_state, on_sel_change).into_any_element()
                    } else {
                        crate::markdown::render_message(n, text, l.t("copy.code_block"), c)
                    };
                    let act_btn = |id: ElementId, ik: crate::icons::Icon, label: SharedString, c: Colors| {
                        div()
                            .id(id)
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .tooltip(crate::icons::tooltip(label.clone(), c))
                            .focusable()
                            .tab_stop(true)
                            .h(px(24.))
                            .px_1p5()
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(c.subtle)
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(|s| s.bg(c.hairline).text_color(c.text))
                            .focus_visible(|s| s.shadow(crate::icons::focus_ring(c.accent)))
                            .child(crate::icons::icon(ik, 13.0, c.subtle))
                            .child(label)
                    };
                    let actions_row = div()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .when(mine, |d| d.justify_end())
                        .when(show_all_actions || show_copy_only, |d| {
                            d.child(
                                act_btn(("copy", n).into(), crate::icons::Icon::Copy, l.t("message.copy"), c)
                                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
                            )
                        })
                        .when(show_all_actions && !mine && self.connected.viewing.is_none(), |d| {
                            let send_text = text.clone();
                            let from_title = self.open.as_ref().map(|t| self.title_of(&t.title).to_string()).unwrap_or_default();
                            d.child(
                                act_btn(("send-to", n).into(), crate::icons::Icon::SendTo, l.t("send_to.button"), c)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_send_to_picker(n, &from_title, &send_text, window, cx);
                                    })),
                            )
                        })
                        .when(show_all_actions && self.connected.viewing.is_none(), |d| {
                            d.child(
                                act_btn(("branch", n).into(), crate::icons::Icon::Branch, l.t("message.branch"), c)
                                    .on_click(cx.listener(move |this, _, window, cx| this.branch(at, window, cx))),
                            )
                        })
                        .when(show_all_actions && mine && self.connected.viewing.is_none() && self.open_turn().is_none(), |d| {
                            let undo_text = text.clone();
                            d.child(
                                act_btn(("undo", n).into(), crate::icons::Icon::Undo, l.t(crate::undo_view::ACTION_LABEL_KEY), c)
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_undo_modal(at, undo_text.clone(), cx))),
                            )
                        });
                    if mine {
                        div().child(div()
                            .id(("msg-wrap", n))
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_0p5()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    if this.hovered_entry != Some(n) {
                                        this.hovered_entry = Some(n);
                                        cx.notify();
                                    }
                                } else if this.hovered_entry == Some(n) {
                                    this.hovered_entry = None;
                                    cx.notify();
                                }
                            }))
                            .when(karya_started, |d| {
                                d.child(crate::peer_review_view::started_by_karya_pill(("karya-started", n), l, c))
                            })
                            .child(
                                div()
                                    .max_w(relative(0.78))
                                    .px_3p5()
                                    .py_2p5()
                                    .rounded(px(12.))
                                    .border_1()
                                    .border_color(c.hairline)
                                    .bg(c.raised)
                                    .child(body_el),
                            )
                            .child(actions_row))
                    } else {
                        div().child(div()
                            .id(("msg-wrap", n))
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    if this.hovered_entry != Some(n) {
                                        this.hovered_entry = Some(n);
                                        cx.notify();
                                    }
                                } else if this.hovered_entry == Some(n) {
                                    this.hovered_entry = None;
                                    cx.notify();
                                }
                            }))
                            .when(show_model_name, |d| d.child(who(model_label, c)))
                            .child(body_el)
                            .child(actions_row)
                            .when_some(
                                self.send_to_picker.as_ref().filter(|(idx, _)| *idx == n).map(|(_, p)| p.clone()),
                                |d, picker| d.child(div().pt_1().child(picker)),
                            ))
                    }
                }
                Body::Tool { name, input, result, .. } => {
                    // Fold consecutive tool rows into a single summary line (`Spec 42` win 4).
                    // Failed steps and currently running steps always stay visible.
                    let group_start = {
                        let mut s = n;
                        while s > 0 && matches!(self.entries[s - 1].body, Body::Tool { .. }) {
                            s -= 1;
                        }
                        s
                    };
                    let mut group_end = n + 1;
                    while group_end < self.entries.len() && matches!(self.entries[group_end].body, Body::Tool { .. }) {
                        group_end += 1;
                    }
                    let group_len = group_end - group_start;
                    let group_has_running = (group_start..group_end).any(|idx| {
                        matches!(&self.entries[idx].body, Body::Tool { result: None, .. })
                    });
                    let group_has_failed = (group_start..group_end).any(|idx| {
                        matches!(&self.entries[idx].body, Body::Tool { result: Some((status, _)), .. } if *status != ks_code_core::ledger::ToolStatus::Done)
                    });
                    let group_open = self.open_tool_groups.contains(&group_start) || group_has_running;
                    let is_failed = matches!(result, Some((status, _)) if *status != ks_code_core::ledger::ToolStatus::Done);
                    if n != group_start && !group_open && !is_failed {
                        return div().into_any_element();
                    }
                    let summary_header = (n == group_start).then(|| {
                        let label = if group_len == 1 {
                            l.t("tool.worked_one")
                        } else {
                            l.with("tool.worked_steps", "count", &group_len.to_string())
                        };
                        let dot_color = if group_has_failed {
                            c.removed
                        } else if group_has_running {
                            c.accent
                        } else {
                            c.added
                        };
                        let chev = if group_open { crate::icons::Icon::ChevD } else { crate::icons::Icon::ChevR };
                        div()
                            .id(("tool-group", group_start))
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .aria_expanded(group_open)
                            .focusable()
                            .tab_stop(true)
                            .py_0p5()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(12.5))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.text_color(c.text))
                            .child(div().size(px(8.)).rounded_full().bg(dot_color))
                            .child(label)
                            .child(crate::icons::icon(chev, 12.0, c.subtle))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.open_tool_groups.remove(&group_start) {
                                    this.open_tool_groups.insert(group_start);
                                }
                                cx.notify();
                            }))
                    });
                    if !group_open && !is_failed {
                        return div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .px_4()
                            .py_1()
                            .child(div().w_full().min_w_0().max_w(px(760.)).children(summary_header))
                            .into_any_element();
                    }
                    let seq = entry.seq;
                    let state = match result {
                        None => l.t("tool.running"),
                        Some((status, _)) => l.t(&format!("tool.{}", status.word().replace('-', "_"))),
                    };
                    let summary = tool_summary::summarize_tool_call(name, input);
                    let expanded = self.expanded_tools.contains(&seq);
                    let headline: SharedString = match &summary {
                        ToolSummary::Readable { .. } => format!("{} · {state}", summary.format_with(|k| l.t(k).to_string())).into(),
                        ToolSummary::Raw { .. } => format!("{} - {state}", l.with("tool.call", "name", name)).into(),
                    };
                    let has_detail = match &summary {
                        ToolSummary::Readable { detail, .. } => detail.is_some() || result.as_ref().is_some_and(|(_, o)| !o.is_empty()),
                        ToolSummary::Raw { .. } => true,
                    };
                    let target_btn = summary.target().map(|t| {
                        let path_str = t.path.clone();
                        let label_text = match t.line {
                            Some(ln) => format!("{}:{}", t.path, ln),
                            None => t.path.clone(),
                        };
                        let open_label = l.with("tool.open_file", "file", &label_text);
                        button(("tool-file", n), label_text.into(), c)
                            .aria_label(open_label)
                            .text_size(px(12.))
                            .border_color(c.hairline)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.look_at_file(&path_str, cx);
                            }))
                    });
                    let toggle_btn = has_detail.then(|| {
                        let label = l.t(if expanded { "tool.hide_detail" } else { "tool.show_detail" });
                        button(("tool-toggle", n), label, c)
                            .text_size(px(12.))
                            .border_color(c.hairline)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded_tools.remove(&seq) {
                                    this.expanded_tools.insert(seq);
                                }
                                cx.notify();
                            }))
                    });
                    let detail_text = expanded.then(|| {
                        let mut parts = Vec::new();
                        if let Some(d) = summary.detail() {
                            parts.push(d.to_owned());
                        } else {
                            parts.push(input.clone());
                        }
                        if let Some((_, output)) = result
                            && !output.is_empty()
                        {
                            parts.push(output.clone());
                        }
                        parts.join("\n\n")
                    });
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(summary_header)
                        .child(
                            div()
                                .pl_3()
                                .border_l_2()
                                .border_color(if is_failed { c.removed } else { c.hairline })
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .child(div().flex_1().min_w_0().child(note(headline).when(is_failed, |d| d.text_color(c.removed))))
                                        .children(target_btn)
                                        .when(
                                            matches!(name.to_ascii_lowercase().as_str(), "bash" | "shell" | "run_command" | "command" | "execute" | "terminal"),
                                            |d| {
                                                d.child(
                                                    crate::icons::icon_button(("tool-term", n), crate::icons::Icon::Terminal, l.t("agni.show_in_terminal"), c)
                                                        .on_click(cx.listener(|this, _, _, cx| this.open_terminal(cx))),
                                                )
                                            },
                                        )
                                        .children(toggle_btn),
                                )
                                .children(detail_text.map(|d| {
                                    crate::selectable_text::code_block_with_copy(
                                        ("tool", n),
                                        n,
                                        0,
                                        d,
                                        l.t("copy.code_block"),
                                        c,
                                        sel_state,
                                        Some(on_sel_change),
                                    )
                                })),
                        )
                }
                Body::Spec { path: Some(path), .. } => note(l.with(if is_update(&self.entries, n) { "spec.updated" } else { "spec.locked" }, "file", path)),
                Body::Spec { path: None, .. } => note(l.t("plan.approved")),
                Body::ModelSwitched { to } => note(l.with("turn.switched", "model", &self.model_name(to))),
                Body::TurnEnded { outcome, detail } => {
                    let mut said = l.t(&format!("turn.{}", outcome.word())).to_string();
                    if *outcome == TurnOutcome::Failed {
                        said = l.failure(detail).to_string();
                    }
                    let is_latest_limit = *outcome == TurnOutcome::Failed
                        && detail.starts_with("limit-reached")
                        && n + 1 == self.entries.len()
                        && self.open_turn().is_none();
                    let line = note(said.into())
                        .min_w_0()
                        .max_w_full()
                        .text_color(if *outcome == TurnOutcome::Failed { c.text } else { c.subtle })
                        .when(*outcome == TurnOutcome::Failed, |d| d.pl_2().border_l_2().border_color(c.warning));
                    let failed_report = (*outcome == TurnOutcome::Failed).then(|| {
                        let model_ref = self.open.as_ref().and_then(|t| t.model.clone()).or_else(|| self.model());
                        let ctx = crate::failed_report::FailedReportContext::from_model_ref(model_ref.as_ref());
                        let l_btn = l;
                        crate::failed_report::failed_answer_report_button_with(
                            ("failed-report", n),
                            l_btn.t("problem_report.title"),
                            l_btn.t("problem_report.failed_a11y"),
                            c,
                            cx.listener(move |this, _, window, cx| {
                                this.open_report_problem_for(&ctx, window, cx);
                            }),
                        )
                    });
                    if is_latest_limit {
                        let reset_msg = self
                            .open
                            .as_ref()
                            .and_then(|t| self.limit_resets.get(t.id.as_str()))
                            .and_then(|r| r.as_deref())
                            .map_or_else(|| l.t("handover.no_reset_time"), |t| l.with("handover.reset_at", "time", t));
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(line)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .pl_2()
                                    .text_size(px(13.))
                                    .text_color(c.subtle)
                                    .child(text!(id = ("limit-reset", n), reset_msg))
                                    .child(self.handover_button("limit-go-on", l.t("handover.go_on"), HandOverTarget::Leader, cx))
                                    .children(failed_report),
                            )
                    } else if let Some(report_btn) = failed_report {
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(line)
                            .child(report_btn)
                    } else if n + 1 == self.entries.len() && self.is_cut_off() {
                        div().flex().flex_wrap().items_center().gap_2().child(line).child(
                            button("turn-continue", l.t("turn.continue"), c)
                                .border_color(c.border)
                                .on_click(cx.listener(|this, _, window, cx| this.continue_cut_off(window, cx))),
                        )
                    } else {
                        line
                    }
                }
            },
        };
        let mut dividers_after: Vec<AnyElement> = Vec::new();
        if self.show_earlier_cleared
            && let Some(rec) = self.compact_record.as_ref().filter(|r| r.is_clear())
        {
            for (seq, ts) in rec.earlier_clear_cutoffs() {
                if clear_divider_after_index(&self.entries, seq) == Some(n) {
                    let st = crate::compact_view::DividerState::clear_with(seq, ts, true, false);
                    dividers_after.push(self.compact_divider_for_state(&st, l, c, cx));
                }
            }
        }
        if self.compact_record
            .as_ref()
            .filter(|r| (r.is_clear() && self.show_earlier_cleared) || (!r.is_clear() && !r.summary.is_empty()))
            .and_then(|r| clear_divider_after_index(&self.entries, r.up_to_seq))
            .is_some_and(|idx| idx == n)
            && let Some(div_el) = self.compact_divider_element(l, c, cx)
        {
            dividers_after.push(div_el);
        }
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .px_4()
            .py_2()
            .child(content.w_full().min_w_0().max_w(px(760.)))
            .children(dividers_after.into_iter().map(|d| div().w_full().min_w_0().max_w(px(760.)).pt_2().child(d)))
            .into_any_element()
    }

    fn queue_fallback_consent(
        &mut self,
        thread: ThreadId,
        project: ProjectId,
        provider: (String, String),
        model: ModelRef,
        mode: Mode,
        handover: HandOverTarget,
    ) {
        self.background_consents.insert(
            thread.0.clone(),
            Telling {
                thread,
                project,
                provider,
                question: String::new(),
                model,
                mode,
                handover: Some(handover),
            },
        );
    }

    fn effective_fallback(&self, thread: &ThreadId) -> &[FallbackEntry] {
        fallback::effective_list(&self.settings.fallback, self.fallback_overrides.get(thread.as_str()).map(Vec::as_slice))
    }

    fn add_fallback_model(&mut self, model: ModelRef, cx: &mut Context<Self>) {
        let raw = self.fallback_token_field.read(cx).text().trim().replace([',', '_', ' '], "");
        let token_limit = if raw.is_empty() { None } else { raw.parse::<u64>().ok() };
        let entry = FallbackEntry::new(model.clone(), token_limit);
        if let Err(err) = fallback::validate_entry_paid(&entry, self.settings.is_paid_api(&model)) {
            self.fallback_error = Some(match err {
                fallback::FallbackConfigError::MissingTokenLimit(_) | fallback::FallbackConfigError::ZeroTokenLimit(_) => {
                    self.language().t("fallback.token_required")
                }
            });
            cx.notify();
            return;
        }
        self.fallback_error = None;
        self.settings.fallback.push(entry);
        self.fallback_token_field.update(cx, |f, cx| f.set("", cx));
        self.save_settings();
        cx.notify();
    }

    fn move_fallback(&mut self, idx: usize, delta: isize, cx: &mut Context<Self>) {
        let next = idx as isize + delta;
        if next >= 0 && (next as usize) < self.settings.fallback.len() {
            self.settings.fallback.swap(idx, next as usize);
            self.save_settings();
            cx.notify();
        }
    }

    fn remove_fallback(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.settings.fallback.len() {
            self.settings.fallback.remove(idx);
            self.fallback_error = None;
            self.save_settings();
            cx.notify();
        }
    }

    fn fallback_notice_line(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let thread = self.open.as_ref()?;
        let notice = self.fallback_notices.get(thread.id.as_str())?;
        let tid = thread.id.clone();
        match notice {
            FallbackNotice::Switched { from, to, first } => {
                let text = l
                    .t("fallback.switched")
                    .replace("{from}", &self.model_name(from))
                    .replace("{to}", &self.model_name(to));
                let back_label = l.with("fallback.back_to", "model", &self.model_name(first));
                let first_model = first.clone();
                let tid_stop = tid.clone();
                Some(
                    div()
                        .id("fallback-notice")
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(c.border)
                        .bg(c.raised)
                        .text_size(px(13.))
                        .child(div().flex_1().min_w_0().child(text!(text)))
                        .child(button("fallback-stop", l.t("composer.stop"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_thread(&tid_stop, cx);
                            this.fallback_notices.remove(tid_stop.as_str());
                            cx.notify();
                        })))
                        .child(button("fallback-back", back_label, c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_thread(&tid, cx);
                            this.fallback_states.entry(tid.0.clone()).or_default().clear_manual(&first_model);
                            this.fallback_notices.remove(tid.as_str());
                            if this.may_write() {
                                let switched = this.ledger.switch_model(&tid, &first_model);
                                this.ok(switched);
                                this.reload_thread();
                            }
                            this.settings.model = Some(first_model.clone());
                            this.save_settings();
                            cx.notify();
                        }))),
                )
            }
            FallbackNotice::Exhausted => Some(
                div()
                    .id("fallback-notice")
                    .role(Role::Status)
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.warning)
                    .bg(c.raised)
                    .text_size(px(13.))
                    .child(text!(l.t("fallback.exhausted"))),
            ),
            FallbackNotice::TokenLimitReached { model, used, limit } => {
                let msg = l
                    .t("fallback.token_reached")
                    .replace("{model}", &self.model_name(model))
                    .replace("{used}", &used.to_string())
                    .replace("{limit}", &limit.to_string());
                Some(
                    div()
                        .id("fallback-notice")
                        .role(Role::Status)
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(c.warning)
                        .bg(c.raised)
                        .text_size(px(13.))
                        .child(text!(msg)),
                )
            }
            FallbackNotice::HelpersSwitched { to } => {
                let msg = l.with("fallback.helpers_switched", "model", &self.model_name(to));
                Some(
                    div()
                        .id("fallback-notice")
                        .role(Role::Status)
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(c.border)
                        .bg(c.raised)
                        .text_size(px(13.))
                        .child(text!(msg)),
                )
            }
        }
    }

    fn model_name(&self, model: &ModelRef) -> SharedString {
        match self.providers.find(model) {
            Some((_, description)) => description.name.clone().into(),
            None => model.model.clone().into(),
        }
    }

    fn conversation(&self, thread: &Thread, viewport_w: f32, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let title = self.title_of(&thread.title);
        let project_name = self.projects.iter().find(|(p, _)| p.id == thread.project).map(|(p, _)| SharedString::from(p.name.clone()));
        let show_proj_crumb = viewport_w >= 760.;
        let private_label = l.t("thread.private.label");
        let private_btn = div()
            .id("private")
            .role(Role::Switch)
            .aria_label(private_label.clone())
            .aria_toggled(gpui::Toggled::from(thread.private))
            .tooltip(crate::icons::tooltip(private_label, c))
            .focusable()
            .tab_stop(true)
            .flex_none()
            .w(px(28.))
            .h(px(28.))
            .rounded(px(6.))
            .border_1()
            .border_color(if thread.private { c.accent } else { gpui::transparent_black() })
            .when(thread.private, |d| d.bg(c.raised))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(c.hairline))
            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
            .child(crate::icons::icon(
                crate::icons::Icon::Lock,
                15.0,
                if thread.private { c.accent } else { c.subtle },
            ))
            .on_click(cx.listener(|this, _, _, cx| this.switch_private(cx)));
        let header = div()
            .flex_none()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .h(px(44.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .overflow_hidden()
                            .when(show_proj_crumb, |d| {
                                d.children(project_name.map(|pn| {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .flex_none()
                                        .max_w(px(160.))
                                        .overflow_hidden()
                                        .child(div().truncate().text_size(px(13.5)).text_color(c.subtle).child(pn))
                                        .child(div().text_size(px(13.5)).text_color(c.muted).child("/"))
                                }))
                            })
                            .child(
                                div()
                                    .id("thread-title")
                                    .role(Role::Heading)
                                    .aria_label(title.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(14.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(private_btn)
                            .child(self.agents_button(viewport_w, l, c, cx))
                            .child(
                                crate::icons::icon_button_sized(
                                    "chain-btn",
                                    crate::icons::Icon::Chain,
                                    16.0,
                                    28.0,
                                    l.t("chain.button"),
                                    c.subtle,
                                    c,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(pid) = this.open.as_ref().map(|t| t.project.clone()) {
                                        this.open_chain_view(&pid, window, cx);
                                    }
                                })),
                            )
                            .children(self.files_toggle_button(viewport_w, l, c, cx)),
                    ),
            )
            .children(self.parent.as_ref().map(|p| div().truncate().text_size(px(13.)).text_color(c.subtle).child(text!(l.with("thread.branch", "title", p)))))
            .when(thread.archived, |d| {
                let tid_restore = thread.id.clone();
                let banner = l.t("chats.archived.banner");
                d.child(
                    div()
                        .id("archived-thread-banner")
                        .role(Role::Status)
                        .aria_label(banner.clone())
                        .mt_2()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(c.border)
                        .bg(c.raised)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_size(px(13.)).child(text!(banner)))
                        .child(
                            primary("archived-bring-back", l.t("chats.archived.bring_back"), c)
                                .on_click(cx.listener(move |this, _, _, cx| this.unarchive_thread(&tid_restore, cx))),
                        ),
                )
            })
            // What came of "Continue here" or a copy, with the thread it is about.
            .children(self.connected.note.as_ref().filter(|(t, _)| *t == thread.id).map(|(_, said)| div().id("thread-note").role(Role::Status).aria_label(said.clone()).text_size(px(13.)).text_color(c.subtle).child(text!(said.clone()))));
        let clear_header = self
            .has_hidden_clear_header()
            .then(|| self.compact_divider_element(l, c, cx))
            .flatten()
            .map(|d| {
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px_4()
                    .pt_2()
                    .child(div().w_full().min_w_0().max_w(px(760.)).child(d))
            });
        let ctx_menu = self.chat_selection.borrow().context_menu().map(|(pos, row_idx)| {
            let has_sel = self.chat_selection.borrow().has_selection();
            let weak_sel = cx.entity().downgrade();
            let weak_whole = cx.entity().downgrade();
            crate::selectable_text::selection_context_menu(
                pos,
                has_sel,
                l.t("copy.selection"),
                l.t("copy.whole_message"),
                c,
                move |_, app| {
                    let _ = weak_sel.update(app, |this, cx| {
                        let copied = this.chat_selection.borrow().copy_selection(&this.copyable_rows());
                        if let Some(txt) = copied {
                            cx.write_to_clipboard(ClipboardItem::new_string(txt));
                        }
                        this.chat_selection.borrow_mut().close_context_menu();
                        cx.notify();
                    });
                },
                move |_, app| {
                    let _ = weak_whole.update(app, |this, cx| {
                        if let Some(r) = this.copyable_rows().into_iter().find(|r| r.row == row_idx && !r.text.is_empty()) {
                            cx.write_to_clipboard(ClipboardItem::new_string(r.text));
                        }
                        this.chat_selection.borrow_mut().close_context_menu();
                        cx.notify();
                    });
                },
            )
        });
        let middle = div()
            .id("conversation")
            .key_context("Chat")
            .track_focus(&self.chat_focus)
            .role(Role::Log)
            .aria_label(l.t("thread.conversation"))
            .relative()
            .flex_1()
            .min_h_0()
            .on_action(cx.listener(|this, _: &CopyChatSelection, _, cx| {
                let copied = this.chat_selection.borrow().copy_selection(&this.copyable_rows());
                if let Some(txt) = copied {
                    cx.write_to_clipboard(ClipboardItem::new_string(txt));
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAllChat, _, cx| {
                let rows = this.copyable_rows();
                this.chat_selection.borrow_mut().select_all_visible(&rows);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                window.focus(&this.chat_focus, cx);
                if this.chat_selection.borrow_mut().clear() {
                    cx.notify();
                }
            }));
        let sel_for_bounds = std::rc::Rc::clone(&self.chat_selection);
        let bounds_probe = gpui::canvas(
            move |bounds, _, _| {
                sel_for_bounds.borrow_mut().set_viewport_bounds(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let middle = if self.rows() == 0 {
            let proj_name = self
                .projects
                .iter()
                .find(|(p, _)| p.id == thread.project)
                .map(|(p, _)| SharedString::from(p.name.clone()))
                .unwrap_or_else(|| l.t("thread.empty"));
            let model_str = self
                .model()
                .map(|m| self.model_name(&m))
                .unwrap_or_default();
            let changed_n = self.files.git.as_ref().and_then(|g| g.as_ref()).map_or(0, |g| g.changed);
            let subtitle: SharedString = if changed_n > 0 {
                format!("{model_str} · {}", l.with("empty.uncommitted", "count", &changed_n.to_string())).into()
            } else {
                model_str
            };
            let s1 = l.t("empty.starter.explain");
            let s2 = if changed_n > 0 {
                l.with("empty.starter.review_changes", "count", &changed_n.to_string())
            } else {
                l.t("empty.starter.plan")
            };
            let s3 = l.t("empty.starter.check");
            let chip = |id: &'static str, text: SharedString| {
                let fill_text = text.clone();
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(text.clone())
                    .focusable()
                    .tab_stop(true)
                    .px_3()
                    .py_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_size(px(12.5))
                    .text_color(c.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised).border_color(c.accent))
                    .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.composer.update(cx, |f, cx| {
                            f.set(&fill_text, cx);
                        });
                        this.focus_main(window, cx);
                        cx.notify();
                    }))
            };
            middle
                .child(bounds_probe)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2p5()
                .p_6()
                .child(crate::icons::icon(crate::icons::Icon::Agents, 32.0, c.muted))
                .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(c.text).child(proj_name))
                .when(!subtitle.is_empty(), |d| {
                    d.child(div().text_size(px(12.5)).text_color(c.subtle).child(subtitle))
                })
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap_2()
                        .child(chip("empty-starter-1", s1))
                        .child(chip("empty-starter-2", s2))
                        .child(chip("empty-starter-3", s3)),
                )
                .child(div().pt_1().text_size(px(11.5)).text_color(c.muted).child(l.t("empty.hint")))
        } else {
            middle.child(bounds_probe).child(list(self.list.clone(), cx.processor(|this, n: usize, window, cx| this.entry(n, window, cx))).size_full())
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .children(clear_header)
            .child(middle.children(ctx_menu))
            .children(self.codesweep_banner(l, c, cx))
    }

    /// A quiet borderless dropdown trigger for the composer footer line (`Spec 42` message box).
    fn drop_down_meta(&self, popup: Popup, shown: SharedString, icon_kind: Option<crate::icons::Icon>, warn: bool, cx: &Context<Self>) -> Div {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let (id, label) = match popup {
            Popup::Mode => ("mode", l.t("composer.mode")),
            Popup::Trust => ("trust", l.t("composer.trust")),
            Popup::Model => ("model", l.t("composer.model")),
            Popup::PeerReviewer => ("peer-reviewer", l.t("swarm.bar.reviewer")),
            _ => ("meta", shown.clone()),
        };
        let open = self.popup.filter(|(p, _)| *p == popup).map(|(_, at)| at);
        let fg = if warn { c.warning } else { c.subtle };
        let trigger = div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_value(shown.clone())
            .aria_expanded(open.is_some())
            .tooltip(crate::icons::tooltip(label.clone(), c))
            .focusable()
            .when(popup == Popup::Model, |d| d.track_focus(&self.model_focus))
            .tab_stop(true)
            .flex_none()
            .h(px(22.))
            .px_1()
            .rounded(px(5.))
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(12.))
            .line_height(px(20.))
            .text_color(fg)
            .cursor_pointer()
            .whitespace_nowrap()
            .hover(|s| s.bg(c.hairline).text_color(c.text))
            .focus_visible(|s| s.shadow(crate::icons::focus_ring(c.accent)))
            .children(icon_kind.map(|ik| crate::icons::icon(ik, 13.0, fg)))
            .when(!shown.is_empty(), |d| d.child(shown))
            .child(crate::icons::icon(crate::icons::Icon::ChevD, 11.0, fg))
            .on_click(cx.listener(move |this, _, window, cx| this.open_popup(popup, window, cx)));
        let el = div().relative().flex().child(trigger);
        let Some(at) = open else { return el };
        el.child(self.popup_panel(popup, label, true, at, cx))
    }

    fn composer(&self, viewport_w: f32, l: Language, c: Colors, height: Pixels, cx: &Context<Self>) -> Div {
        let chat_w = (viewport_w - 240.).max(0.);
        let narrow = chat_w < 540.;
        let running = self.open_turn().is_some();
        let has_text = self.can_send(cx);
        let name = self.model().map_or_else(|| l.t("composer.choose_model"), |m| self.model_name(&m));
        let proj_name = self
            .open
            .as_ref()
            .and_then(|t| self.projects.iter().find(|(p, _)| p.id == t.project))
            .map(|(p, _)| SharedString::from(p.name.clone()));
        let show_stop = running && !has_text;
        let act_label = if show_stop { l.t("composer.stop") } else { l.t("composer.send") };
        let act_id = if show_stop { "stop" } else { "send" };
        let act_enabled = show_stop || has_text;
        let act = div()
            .id(act_id)
            .role(Role::Button)
            .aria_label(act_label.clone())
            .tooltip(crate::icons::tooltip(act_label, c))
            .focusable()
            .tab_stop(true)
            .flex_none()
            .size(px(30.))
            .rounded_full()
            .bg(c.text)
            .when(!act_enabled, |d| d.opacity(0.38))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .focus_visible(|s| s.shadow(crate::icons::focus_ring(c.accent)))
            .child(crate::icons::icon(
                if show_stop { crate::icons::Icon::Stop } else { crate::icons::Icon::Send },
                15.0,
                c.bg,
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                if show_stop {
                    this.stop(&Stop, window, cx);
                } else {
                    this.send(window, cx);
                }
            }));
        let mode = self.mode();
        let asks = self.model().is_some();
        let trust_warn = asks && self.trust() == Trust::All;
        let trust = asks.then(|| {
            let trust_text = if narrow {
                SharedString::default()
            } else {
                l.t(&format!("trust.{}", self.trust().word()))
            };
            self.drop_down_meta(Popup::Trust, trust_text, Some(crate::icons::Icon::Shield), trust_warn, cx)
        });
        let bypass_pill = (asks && self.trust() == Trust::All).then(|| {
            let open_tid = self.open.as_ref().map(|t| t.id.clone());
            button("bypass-on-toggle", l.t("trust.bypass.active"), c)
                .text_size(px(11.5))
                .py_0p5()
                .border_color(c.warning)
                .bg(c.warning)
                .text_color(gpui::hsla(0.11, 1., 0.06, 1.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(tid) = &open_tid {
                        this.turn_off_bypass(tid, cx);
                    }
                }))
        });
        let can_terminal = !running && !self.entries.is_empty() && self.settings_path.is_some();
        let reviewer_model = (!running && self.standing.plan.is_none() && self.standing.draft.is_none())
            .then(|| self.reviewer())
            .flatten();
        let review_button = reviewer_model.map(|model| {
            let review_by = l.with("review.by", "model", &self.model_name(&model));
            div()
                .id("review")
                .role(Role::Button)
                .aria_label(review_by.clone())
                .tooltip(crate::icons::tooltip(review_by, c))
                .focusable()
                .tab_stop(true)
                .flex_none()
                .px_1p5()
                .h(px(22.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.))
                .text_color(c.subtle)
                .cursor_pointer()
                .hover(|s| s.bg(c.hairline).text_color(c.text))
                .focus_visible(|s| s.shadow(crate::icons::focus_ring(c.accent)))
                .child(crate::icons::icon(crate::icons::Icon::Check, 13.0, c.subtle))
                .when(!narrow, |d| d.child(l.t("review.button")))
                .on_click(cx.listener(|this, _, window, cx| this.review(window, cx)))
        });
        let has_folder = self.open.as_ref().and_then(|t| self.project_folder_of(&t.project)).is_some();
        let plus_menu = self.plus_menu_open.then(|| {
            let shell_add = cx.entity().downgrade();
            let menu_item = |id: &'static str, ik: crate::icons::Icon, label: SharedString| {
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .focusable()
                    .tab_stop(true)
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.5))
                    .text_color(c.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hairline))
                    .child(crate::icons::icon(ik, 15.0, c.subtle))
                    .child(label)
            };
            div()
                .id("composer-plus-menu")
                .role(Role::Menu)
                .aria_label(l.t("composer.add_tools"))
                .flex()
                .flex_col()
                .gap_0p5()
                .w(px(210.))
                .p_1()
                .rounded(px(10.))
                .border_1()
                .border_color(c.border)
                .bg(c.raised)
                .shadow_md()
                .child(menu_item("plus-add-picture", crate::icons::Icon::Image, l.t("pictures.add")).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.plus_menu_open = false;
                        let prompt = cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: true,
                            prompt: None,
                        });
                        let target = shell_add.clone();
                        cx.spawn(async move |_, cx| {
                            if let Ok(Ok(Some(paths))) = prompt.await {
                                let _ = target.update(cx, |this, cx| {
                                    this.pending_pictures.add_paths(&paths);
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                        cx.notify();
                    }),
                ))
                .when(has_folder, |d| {
                    d.child(menu_item("plus-files", crate::icons::Icon::File, l.t("sidebar.files")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.plus_menu_open = false;
                            this.show_files(true, cx);
                        }),
                    ))
                })
                .when(can_terminal, |d| {
                    d.child(menu_item("terminal", crate::icons::Icon::Terminal, l.t("terminal.button")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.plus_menu_open = false;
                            this.open_terminal(cx);
                        }),
                    ))
                })
                .when(has_folder, |d| {
                    d.child(menu_item("plus-review-changes", crate::icons::Icon::Diff, l.t("changes.title")).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.plus_menu_open = false;
                            this.open_project_changes(window, cx);
                        }),
                    ))
                })
        });
        let (ctx_pill, ctx_panel) = self.context_pill_and_panel(l, c, cx);
        let active_model_sees = self
            .model()
            .and_then(|m| self.providers.find(&m).map(|(_, d)| d.sees))
            .unwrap_or(false);
        let vision_suggestion = ks_code_core::pictures::suggest_vision_model(self.providers.models_usable_first())
            .map(|(r, m)| (r, m.name.clone()));
        let shell_rm = cx.entity().downgrade();
        let shell_add = cx.entity().downgrade();
        let shell_sw = cx.entity().downgrade();
        let pictures_strip = (!self.pending_pictures.is_empty()).then(|| {
            crate::pictures_view::render_attachment_strip(
                &self.pending_pictures,
                l,
                c,
                move |idx, _, app| {
                    let _ = shell_rm.update(app, |this, cx| {
                        this.pending_pictures.remove(idx);
                        cx.notify();
                    });
                },
                move |_window, app| {
                    let prompt = app.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: true,
                        prompt: None,
                    });
                    let target = shell_add.clone();
                    app.spawn(async move |cx| {
                        if let Ok(Ok(Some(paths))) = prompt.await {
                            let _ = target.update(cx, |this, cx| {
                                this.pending_pictures.add_paths(&paths);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                },
            )
        });
        let cannot_see_banner = crate::pictures_view::render_cannot_see_banner(
            !self.pending_pictures.is_empty(),
            active_model_sees,
            vision_suggestion,
            l,
            c,
            move |model_ref, _, app| {
                let _ = shell_sw.update(app, |this, cx| {
                    if let Some(tid) = this.open.as_ref().map(|t| t.id.clone()) {
                        let sw = this.ledger.switch_model(&tid, &model_ref);
                        this.ok(sw);
                        this.reload_thread();
                        cx.notify();
                    }
                });
            },
        );
        let gemini_note = self
            .model()
            .is_some_and(|m| m.provider == "gemini")
            .then(|| {
                let note = l.t("provider.antigravity_no_ask_person");
                div().id("antigravity-ask-note").text_size(px(11.)).text_color(c.muted).child(text!(note))
            });
        let reviewer_label = (!narrow).then(|| {
            let r = self
                .effective_reviewer_for(self.model().as_ref())
                .as_ref()
                .map(|m| self.model_name(m));
            r.map(|rm| self.drop_down_meta(Popup::PeerReviewer, rm, None, false, cx))
        }).flatten();
        div()
            .flex_none()
            .flex()
            .justify_center()
            .px_4()
            .pb_3()
            .pt_1()
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                this.pending_pictures.add_paths(paths.paths());
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(self.swarm_bar(l, c, cx))
                    .children(self.peer_review_banner(l, c, cx))
                    .children(self.mail_waiting_card(l, c, cx))
                    .children(self.own_command_banner(l, c, cx))
                    .children(self.queue_bar(l, c, cx))
                    .children(self.fallback_notice_line(l, c, cx))
                    .children(self.helpers_line(l, c, cx))
                    .children(self.compact_running_banner(l, c, cx))
                    .children((self.entries.is_empty() && !self.has_hidden_clear_header()).then(|| self.compact_divider_element(l, c, cx)).flatten())
                    .children(self.rules_consent_panel(l, c, cx))
                    .children(self.dictation_line(l, c))
                    .children(self.decision(l, c, height, cx))
                    .children(self.mention_popup.clone())
                    .children(self.slash_popup_element(l, c, cx))
                    .children(ctx_panel)
                    .children(plus_menu)
                    .children(gemini_note)
                    .children(cannot_see_banner)
                    // One rounded 18 px message box (`Spec 42` message box).
                    .child(
                        div()
                            .id("composer-box")
                            .rounded(px(18.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface)
                            .px_2p5()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(pictures_strip)
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap_1p5()
                                    .min_h(px(30.))
                                    .child(
                                        crate::icons::icon_button_sized(
                                            "composer-plus",
                                            crate::icons::Icon::Plus,
                                            16.0,
                                            30.0,
                                            l.t("composer.add_tools"),
                                            c.subtle,
                                            c,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.plus_menu_open = !this.plus_menu_open;
                                            cx.notify();
                                        })),
                                    )
                                    .child(div().flex_1().min_w_0().child(self.composer.clone()))
                                    .children(self.mic_button(l, c, cx))
                                    .child(act),
                            ),
                    )
                    // Quiet borderless metadata line directly under the box (`Spec 42` message box).
                    .child(
                        div()
                            .h(px(24.))
                            .px_1p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .children(proj_name.map(|pn| {
                                        div()
                                            .id("composer-project")
                                            .tooltip(crate::icons::tooltip(pn.clone(), c))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            .when(narrow, |d| d.flex_none())
                                            .when(!narrow, |d| d.flex_shrink(1.).max_w(px(140.)).overflow_hidden())
                                            .text_size(px(12.))
                                            .text_color(c.subtle)
                                            .child(div().flex_none().child(crate::icons::icon(crate::icons::Icon::Folder, 13.0, c.subtle)))
                                            .when(!narrow, |d| d.child(div().min_w_0().truncate().child(pn)))
                                    }))
                                    .child(self.drop_down_meta(Popup::Mode, l.t(&format!("mode.{}", mode.word())), None, false, cx))
                                    .children(trust)
                                    .children(bypass_pill),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(self.drop_down_meta(Popup::Model, name, None, false, cx))
                                    .children(self.aux_status_pills(l, c, cx))
                                    .children(reviewer_label)
                                    .children(review_button)
                                    .child(ctx_pill),
                            ),
                    ),
            )
    }

    /// What waits for the person above the composer: a program that asks, a plan or a spec. Nothing here takes
    /// the focus by itself, so a key that is being typed never allows something. Its buttons go away when they
    /// are pressed, so each gives the focus back: without one, no shortcut works.
    fn decision(&self, l: Language, c: Colors, height: Pixels, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let tall = px(180.).min(height * 0.2);
        let panel = |id: &'static str, label: SharedString| {
            div().id(id).role(Role::Alert).aria_label(label).flex().flex_col().gap_2().p_3().rounded(px(8.)).border_1().border_color(c.accent).bg(c.raised)
        };
        let row = || div().flex().flex_wrap().gap_2();
        if let Some(ask) = self.open_turn().and_then(Turn::asked) {
            let question = l.question(ask.kind);
            let open_thread = self.open.as_ref().map(|t| (&t.id, &t.project));
            let blocks_allow_files = open_thread.is_some_and(|(_, proj)| {
                let policy = self.project_write_policy(proj);
                let root = self.project_folder_of(proj);
                match (&policy, &root) {
                    (Some(p), Some(r)) => p.has_readonly_inside(r),
                    (Some(p), None) => p.deny_all,
                    _ => false,
                }
            });
            let can_always_allow = open_thread.is_some_and(|(_, proj)| self.project_file_readable(proj))
                && ask.kind == AskKind::Command
                && ask.server.is_none()
                && !ask.is_guarded()
                && ask.detail.trim().is_empty();
            let waiting_id = open_thread.and_then(|(tid, _)| {
                self.attention
                    .pending()
                    .into_iter()
                    .find(|w| &w.thread == tid && w.ask_id.as_deref() == Some(ask.id.as_str()) && !w.agent_stopped_waiting)
                    .map(|w| w.id)
            });
            let act_att = |id: &'static str, text: SharedString, att_reply: AnswerReply, fallback_reply: Reply| {
                let ask = ask.id.clone();
                let wid = waiting_id.clone();
                button(id, text, c).border_color(c.border).on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(wid) = wid.as_deref() {
                        this.answer_attention(wid, att_reply.clone(), cx);
                    } else {
                        if matches!(att_reply, AnswerReply::AlwaysAllowCommand)
                            && let Some(t) = this.open.clone()
                            && let Some(folder) = this.project_folder_of(&t.project)
                            && let Some(cmd) = this
                                .open_turn()
                                .and_then(Turn::asked)
                                .filter(|a| a.detail.trim().is_empty())
                                .map(|a| a.what.clone())
                        {
                            let folder_str = folder.to_string_lossy();
                            let _ = this.save_always_allowed(&t.project, &folder_str, &cmd);
                        }
                        this.reply(&ask, fallback_reply, cx);
                    }
                    this.focus_main(window, cx);
                }))
            };
            let act = |id: &'static str, text: SharedString, reply: Reply| {
                let att_reply = match reply {
                    Reply::Allow => AnswerReply::AllowOnce,
                    Reply::AllowFiles => AnswerReply::AllowFiles,
                    Reply::Deny => AnswerReply::Deny,
                };
                act_att(id, text, att_reply, reply)
            };
            return Some(
                panel("asks", question.clone())
                    .child(div().child(text!(question)))
                    .child(
                        div()
                            .id("asks-what")
                            .max_h(tall)
                            .overflow_y_scroll()
                            .child(code("asks-text", ask.what.clone(), c))
                            .when(!ask.detail.is_empty(), |d| d.child(code("asks-detail", ask.detail.clone(), c))),
                    )
                    .child(
                        row()
                            .child(act("allow", l.t("ask.allow"), Reply::Allow))
                            .when(can_always_allow, |d| d.child(act_att("always-allow", l.t("ask.always_allow"), AnswerReply::AlwaysAllowCommand, Reply::Allow)))
                            .when(ask.files && !blocks_allow_files, |d| d.child(act("allow-files", l.t("ask.allow_files"), Reply::AllowFiles)))
                            .child(act("deny", l.t("ask.deny"), Reply::Deny)),
                    ),
            );
        }
        let pending = self
            .telling
            .as_ref()
            .filter(|t| self.open.as_ref().is_some_and(|o| o.id == t.thread))
            .or_else(|| self.open.as_ref().and_then(|o| self.background_consents.get(o.id.as_str())));
        if let Some(t) = pending {
            let text = l.with("leaves.text", "provider", &t.provider.1);
            let tid = t.thread.0.clone();
            let no = button("leaves-no", l.t("leaves.no"), c).border_color(c.border).on_click(cx.listener(move |this, _, window, cx| {
                if this.telling.as_ref().is_some_and(|x| x.thread.0 == tid) {
                    this.telling = None;
                } else {
                    this.background_consents.remove(&tid);
                }
                this.focus_main(window, cx);
                cx.notify();
            }));
            let yes = primary("leaves-yes", l.t("composer.send"), c).on_click(cx.listener(|this, _, window, cx| {
                this.told(window, cx);
                this.focus_main(window, cx);
            }));
            return Some(panel("leaves", text.clone()).child(div().child(text!(text))).child(row().child(yes).child(no)));
        }
        if self.elsewhere {
            let text = l.t("elsewhere.text");
            let act = button("continue-here", l.t("elsewhere.continue"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| {
                this.continue_here(cx);
                this.focus_main(window, cx);
            }));
            return Some(panel("elsewhere", text.clone()).child(div().child(text!(text))).child(row().child(act)));
        }
        if self.open_turn().is_some() || self.model().is_none() {
            return None;
        }
        if let Some(change) = &self.spec_change {
            let text = l.with("spec.changes", "file", &change.file);
            let act = |button: Stateful<Div>, build: bool| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.update_spec(build, window, cx);
                    this.focus_main(window, cx);
                }))
            };
            let back = button("update-back", l.t("settings.back"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| {
                this.spec_change = None;
                this.focus_main(window, cx);
                cx.notify();
            }));
            let shown = change.shown();
            return Some(
                panel("spec-changes", text.clone())
                    .child(div().child(text!(text)))
                    .child(div().id("spec-diff").max_h((height * 0.5 - px(150.)).clamp(px(60.), px(320.))).overflow_y_scroll().child(code("spec-diff-text", shown, c)))
                    .child(row().child(act(primary("update-build", l.t("spec.update_build"), c), true)).child(act(button("update", l.t("spec.update"), c).border_color(c.border), false)).child(back)),
            );
        }
        if self.standing.draft.is_some() {
            let text = self.spec_place.as_ref().map_or_else(|| l.t("spec.ready"), |file| l.with("spec.ready_file", "file", file));
            let act = |button: Stateful<Div>, build: bool| {
                button.on_click(cx.listener(move |this, _, window, cx| {
                    this.lock_spec(build, window, cx);
                    this.focus_main(window, cx);
                }))
            };
            if !self.spec_there {
                return Some(panel("spec", text.clone()).child(div().child(text!(text))).child(
                    row().child(act(primary("lock-build", l.t("spec.lock_build"), c), true)).child(act(button("lock", l.t("spec.lock"), c).border_color(c.border), false)),
                ));
            }
            let compare = primary("compare", l.t("spec.update"), c).on_click(cx.listener(|this, _, window, cx| {
                this.compare_spec(cx);
                this.focus_main(window, cx);
            }));
            return Some(panel("spec", text.clone()).child(div().child(text!(text))).child(row().child(compare).child(act(button("lock", l.t("spec.lock_new"), c).border_color(c.border), false))));
        }
        self.standing.plan.as_ref()?;
        let text = l.t("plan.ready");
        Some(
            panel("plan", text.clone())
                .child(div().child(text!(text)))
                .child(row().child(primary("approve-plan", l.t("plan.approve"), c).on_click(cx.listener(|this, _, window, cx| {
                    this.approve_plan(window, cx);
                    this.focus_main(window, cx);
                }))).child(button("generate-spec", l.t("spec.generate"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| {
                    this.generate_spec(window, cx);
                    this.focus_main(window, cx);
                })))),
        )
    }

    fn welcome(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let el = div().flex_1().min_h_0().flex().flex_col().items_center().justify_center().gap_2().p_6();
        let body = if self.projects.is_empty() {
            el.child(heading("welcome", l.t("welcome.title")))
                .child(div().max_w(px(440.)).text_center().text_color(c.subtle).child(text!(l.t("welcome.text"))))
                .child(
                    primary("welcome-open", l.t("sidebar.open_folder"), c)
                        .on_click(cx.listener(|this, _, window, cx| this.open_folder(&OpenFolder, window, cx))),
                )
        } else {
            el.text_color(c.subtle).child(text!(l.t("welcome.pick")))
        };
        div().flex().flex_col().size_full().child(body)
    }
}

/// Formats a millisecond epoch timestamp as a compact sidebar age (`now`, `24m`, `3h`, `2d`).
fn format_short_time(at_ms: i64, l: Language) -> SharedString {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let mins = now_ms.saturating_sub(at_ms).max(0) / 60_000;
    if mins < 1 {
        l.t("sidebar.time.now")
    } else if mins < 60 {
        l.with("sidebar.time.mins", "n", &mins.to_string())
    } else if mins < 24 * 60 {
        l.with("sidebar.time.hours", "n", &(mins / 60).to_string())
    } else {
        l.with("sidebar.time.days", "n", &(mins / (24 * 60)).to_string())
    }
}

fn problem_url(version: &str) -> String {
    let system = if cfg!(windows) { "Windows" } else { "macOS" };
    format!("https://github.com/kslabs-apps/karya-code/issues/new?body=Karya%20Code%20{}%2C%20{system}%0A%0A", version.replace('+', "%2B"))
}

/// What a person can choose. A review is a button, not a way to ask.
const MODES: [Mode; 4] = [Mode::Quick, Mode::Plan, Mode::Spec, Mode::Build];

const THEMES: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];

fn theme_name(l: Language, theme: ThemeMode) -> SharedString {
    l.t(&format!("settings.theme.{}", theme.stored_value()))
}

/// The one button a person most likely wants now. Its focus ring is in the colour of the text, as
/// the accent could not be seen on itself.
pub(crate) fn primary(id: impl Into<ElementId>, label: SharedString, c: Colors) -> Stateful<Div> {
    plain_button(id, label).bg(c.accent).text_color(c.on_accent).hover(|s| s.bg(c.accent.opacity(0.85))).focus_visible(|s| s.border_color(c.text).shadow(crate::icons::focus_ring(c.text)))
}

/// On or off. The label is for screen readers; what is seen stands beside it.
fn switch(id: &'static str, label: SharedString, on: bool, c: Colors) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(gpui::Toggled::from(on))
        .focusable()
        .tab_stop(true)
        .flex_none()
        .w(px(44.))
        .h(px(26.))
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end().bg(c.accent))
        .when(!on, |d| d.bg(c.raised))
        .rounded_full()
        .border_1()
        .border_color(c.border)
        .focus_visible(|s| s.border_color(c.text).shadow(crate::icons::focus_ring(c.text)))
        .cursor_pointer()
        .child(div().size(px(18.)).rounded_full().bg(if on { c.on_accent } else { c.subtle }))
}

/// Whether the spec at this place took the place of one in the same file.
pub(crate) fn is_update(entries: &[Entry], at: usize) -> bool {
    let file = |e: &Entry| if let Body::Spec { path, .. } = &e.body { path.clone() } else { None };
    let Some(this) = entries.get(at).and_then(file) else { return false };
    entries[..at].iter().any(|e| file(e).as_ref() == Some(&this))
}

fn button(id: impl Into<ElementId>, label: SharedString, c: Colors) -> Stateful<Div> {
    plain_button(id, label).hover(|s| s.bg(c.hairline)).focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
}

/// What every button has. The 1 px border is always there, and the 2 px focus ring uses shadow so nothing moves.
fn plain_button(id: impl Into<ElementId>, label: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .flex_none()
        .px_3()
        .py_1()
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .line_height(relative(COMPACT_LINE))
        .child(label)
}

/// A line of the sidebar that opens something.
fn row(id: impl Into<ElementId>, label: SharedString, chosen: bool, c: Colors) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(chosen)
        .focusable()
        .tab_stop(true)
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .line_height(relative(COMPACT_LINE))
        .when(chosen, |d| d.bg(c.raised))
        .hover(|s| s.bg(c.hairline))
        .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
}

fn heading(id: impl Into<ElementId>, label: SharedString) -> Stateful<Div> {
    div().id(id).role(Role::Heading).aria_label(label.clone()).text_size(px(20.)).child(label)
}

fn who(name: SharedString, c: Colors) -> Div {
    div().text_size(px(13.)).text_color(c.subtle).child(name)
}

fn code(id: impl Into<ElementId>, shown: String, c: Colors) -> Div {
    let id: ElementId = id.into();
    div().my_1().p_3().rounded(px(8.)).border_1().border_color(c.hairline).bg(c.surface).font(code_font()).text_size(px(13.)).child(text!(id = id, shown))
}

/// A message, with the parts between ``` lines as code.
fn message_text(
    n: usize,
    message: &str,
    l: Language,
    c: Colors,
    sel_state: std::rc::Rc<std::cell::RefCell<crate::selectable_text::ChatSelectionState>>,
    on_change: crate::selectable_text::SelectionChangeCallback,
) -> Div {
    let highlight = crate::selectable_text::selection_highlight_color(c);
    div().children(parts(message).into_iter().enumerate().map(|(p, (is_code, range))| {
        let id = ElementId::Name(format!("text-{n}-{p}").into());
        let seg_start = range.start;
        let shown = message[range].to_owned();
        if is_code {
            crate::selectable_text::code_block_with_copy(
                id,
                n,
                seg_start,
                shown,
                l.t("copy.code_block"),
                c,
                std::rc::Rc::clone(&sel_state),
                Some(on_change.clone()),
            )
        } else {
            crate::selectable_text::SelectableSegment::new(
                id,
                n,
                seg_start,
                shown,
                highlight,
                std::rc::Rc::clone(&sel_state),
            )
            .with_full_row_text(message.to_owned())
            .on_selection_change(on_change.clone())
            .into_any_element()
        }
    }))
}

/// Cuts a message at its ``` lines: whether a part is code, and where it is. A block that is still
/// being written goes to the end. Empty parts are left out.
fn parts(message: &str) -> Vec<(bool, Range<usize>)> {
    let (mut out, mut from, mut at, mut is_code) = (Vec::new(), 0, 0, false);
    let mut push = |is_code: bool, range: Range<usize>| {
        let part = message[range.clone()].trim_matches('\n');
        if !part.trim().is_empty() {
            let start = range.start + message[range].find(part).unwrap_or(0);
            out.push((is_code, start..start + part.len()));
        }
    };
    for line in message.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            push(is_code, from..at);
            is_code = !is_code;
            from = at + line.len();
        }
        at += line.len();
    }
    push(is_code, from..message.len());
    out
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.render_count.set(self.render_count.get() + 1);
        self.chat_selection.borrow_mut().begin_frame();
        self.window_focused = in_front(window);
        if self.last_titled_badge != self.last_badge {
            self.set_title(window);
        }
        let viewport_w = f32::from(window.viewport_size().width);
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let main = if self.settings_shown {
            self.settings_page(settings_view::nav::is_narrow(f32::from(window.viewport_size().width)), l, c, cx)
        } else if self.logs_page.shown {
            div().size_full().child(self.logs_page(l, c, cx))
        } else if let Some(tp) = {
            #[cfg(feature = "ks-selftest")]
            { self.terminal_preview.clone() }
            #[cfg(not(feature = "ks-selftest"))]
            { Option::<AnyElement>::None }
        } {
            div().flex().flex_col().size_full().child(tp)
        } else if let Some(form) = self.project_form.clone() {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(c.hairline)
                        .child(button("project-form-back", l.t("attention.back_to_chat"), c).on_click(cx.listener(|this, _, _, cx| {
                            this.pending_created_project = None;
                            this.project_form = None;
                            cx.notify();
                        }))),
                )
                .child(div().flex_1().min_h_0().overflow_hidden().child(form))
        } else if let Some(chain) = self.chain_view.clone() {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(div().id("chain-scroll").flex_1().min_h_0().overflow_y_scroll().child(chain))
        } else if let Some(changes) = self.changes_view.clone() {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(c.hairline)
                        .child(button("changes-back", l.t("attention.back_to_chat"), c).on_click(cx.listener(|this, _, _, cx| {
                            this.changes_view = None;
                            cx.notify();
                        }))),
                )
                .child(div().id("changes-scroll").flex_1().min_h_0().overflow_y_scroll().child(changes))
        } else if self.wide_board_shown
            && let Some(board) = self.wide_board.clone()
        {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(c.hairline)
                        .child(button("wide-board-back", l.t("attention.back_to_chat"), c).on_click(cx.listener(|this, _, _, cx| {
                            this.wide_board_shown = false;
                            this.wide_board = None;
                            cx.notify();
                        }))),
                )
                .child(div().id("wide-board-scroll").flex_1().min_h_0().overflow_y_scroll().child(board))
        } else {
            let top = match (&self.open, &self.connected.viewing) {
                (None, Some(viewing)) => self.thread_there_page(viewing, l, c, cx),
                (Some(thread), _) => match &self.files.preview {
                    Some(shown) => self.preview_page(shown, l, c, cx),
                    None => self.conversation(thread, viewport_w, l, c, cx),
                },
                (None, None) => self.welcome(l, c, cx),
            };
            let bottom = if self.providers.is_empty() {
                let (title, said) = (l.t("provider.none.title"), l.t("provider.none.text"));
                Some(
                    div().flex_none().p_4().flex().justify_center().child(
                        div()
                            .id("no-provider")
                            .role(Role::Status)
                            .aria_label(format!("{title}. {said}"))
                            .w_full()
                            .max_w(px(760.))
                            .p_3()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface)
                            .child(title)
                            .child(div().text_color(c.subtle).child(said)),
                    ),
                )
            } else {
                self.open.is_some().then(|| self.composer(viewport_w, l, c, window.viewport_size().height, cx))
            };
            let primary = div().flex().flex_col().size_full().child(div().flex_1().min_h_0().child(top)).children(bottom);
            if let Some(beside) = self.beside_view.clone() {
                let primary_title = self
                    .open
                    .as_ref()
                    .map(|t| self.title_of(&t.title))
                    .unwrap_or_else(|| l.t("thread.untitled"));
                let beside_title = SharedString::from(beside.read(cx).title.clone());
                let primary_focused = self.side_layout.active_pane == crate::beside_view::ActivePane::Primary;
                let primary_wrap = primary
                    .when(primary_focused, |d| d.border_2().border_color(c.accent))
                    .when(!primary_focused, |d| d.border_1().border_color(c.hairline))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        if this.side_layout.active_pane != crate::beside_view::ActivePane::Primary {
                            this.side_layout.select_pane(crate::beside_view::ActivePane::Primary);
                            this.sync_beside_focus(cx);
                            cx.notify();
                        }
                    }));
                if crate::beside_view::SideBySideLayout::is_narrow(viewport_w) {
                    let shell_entity = cx.entity().clone();
                    let switch_bar = self.side_layout.render_narrow_switch(primary_title, beside_title, c, l, move |pane, _, cx| {
                        shell_entity.update(cx, |this, cx| {
                            this.side_layout.select_pane(pane);
                            this.sync_beside_focus(cx);
                            cx.notify();
                        });
                    });
                    let shown = if primary_focused {
                        primary_wrap.into_any_element()
                    } else {
                        beside.into_any_element()
                    };
                    div().flex().flex_col().size_full().child(switch_bar).child(div().flex_1().min_h_0().child(shown))
                } else {
                    let avail_w = (viewport_w - 240.0).max(400.0);
                    let usable_w = (avail_w - 10.0).max(390.0);
                    let left_w = usable_w * crate::beside_view::SideBySideLayout::clamp_ratio(self.side_layout.divider_ratio);
                    let shell_start = cx.entity().clone();
                    let shell_reset = cx.entity().clone();
                    let divider = self.side_layout.render_divider(
                        c,
                        l,
                        move |_, cx| {
                            shell_start.update(cx, |this, cx| {
                                this.side_layout.begin_drag();
                                this.beside_drag_last_x = None;
                                cx.notify();
                            });
                        },
                        move |_, cx| {
                            shell_reset.update(cx, |this, cx| {
                                this.side_layout.set_divider_ratio(0.5);
                                cx.notify();
                            });
                        },
                    );
                    div()
                        .flex()
                        .flex_row()
                        .size_full()
                        .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                            if this.side_layout.is_dragging() {
                                let x = f32::from(ev.position.x);
                                if let Some(prev) = this.beside_drag_last_x {
                                    this.side_layout.apply_drag_delta(x - prev, avail_w);
                                    cx.notify();
                                }
                                this.beside_drag_last_x = Some(x);
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            if this.side_layout.is_dragging() {
                                this.side_layout.end_drag();
                                this.beside_drag_last_x = None;
                                cx.notify();
                            }
                        }))
                        .child(div().flex_none().w(px(left_w)).min_w_0().h_full().overflow_hidden().child(primary_wrap))
                        .child(divider)
                        .child(div().flex_1().min_w_0().h_full().overflow_hidden().child(beside))
                }
            } else {
                primary
            }
        };
        let error = self.error.clone().map(|said| {
            div()
                .id("error")
                .role(Role::Alert)
                .aria_label(said.clone())
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(c.warning)
                .bg(c.raised)
                .child(div().flex_1().min_w_0().child(said))
                .child(button("close-error", l.t("error.close"), c).on_click(cx.listener(|this, _, _, cx| {
                    this.error = None;
                    cx.notify();
                })))
        });
        div()
            .id("shell")
            .key_context("Shell")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .bg(c.bg)
            .text_color(c.text)
            .font(ui_font())
            .text_size(px(14.))
            .line_height(relative(BODY_LINE))
            .on_action(cx.listener(|this, _: &crate::app::Quit, _, cx| {
                if this.request_quit(cx) {
                    cx.quit();
                }
            }))
            .on_action(cx.listener(Self::new_thread))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::show_settings))
            .on_action(cx.listener(Self::report_problem_action))
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(Self::dictate))
            .on_action(cx.listener(|this, _: &Find, window, cx| window.focus(&this.search.focus_handle(cx), cx)))
            .on_action(cx.listener(Self::open_session_search))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(|this, _: &NextThread, window, cx| this.step_thread(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousThread, window, cx| this.step_thread(-1, window, cx)))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                if this.updating.popup {
                    this.step_update_focus(1, window, cx);
                } else if let Some(action) = this.compact_ui.slash_popup.accept_selected() {
                    this.composer.update(cx, |f, cx| {
                        f.set("", cx);
                        f.set_intercept_arrows(this.mention_popup.is_some());
                    });
                    this.handle_compact_action(action, window, cx);
                } else if let Some(mention) = this.mention_popup.clone() {
                    let _ = mention.update(cx, |m, cx| m.pick_highlighted(cx));
                } else if (this.composer.focus_handle(cx).is_focused(window)
                    && this.accept_composer_suggestion(cx))
                    || this.accept_beside_suggestion_if_focused(window, cx)
                {
                    cx.notify();
                } else {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| if this.updating.popup { this.step_update_focus(2, window, cx) } else { window.focus_prev(cx) }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                let (dragging, changed, delta) = {
                    let mut st = this.chat_selection.borrow_mut();
                    if !st.is_dragging() {
                        (false, false, 0.0)
                    } else {
                        let ch = st.hit_test_and_update_drag(ev.position);
                        let d = st.viewport_auto_scroll_delta(ev.position.y);
                        (true, ch, d)
                    }
                };
                if dragging {
                    this.chat_drag_y = Some(ev.position.y);
                    if delta != 0.0 {
                        this.list.scroll_by(px(delta));
                        if !this.chat_scroll_timer_active {
                            this.chat_scroll_timer_active = true;
                            cx.spawn(async move |this, cx| {
                                loop {
                                    cx.background_executor().timer(Duration::from_millis(30)).await;
                                    let keep = this.update(cx, |this, cx| {
                                        let Some(y) = this.chat_drag_y else {
                                            this.chat_scroll_timer_active = false;
                                            return false;
                                        };
                                        let (still, d) = {
                                            let st = this.chat_selection.borrow();
                                            (st.is_dragging(), st.viewport_auto_scroll_delta(y))
                                        };
                                        if !still || d == 0.0 {
                                            this.chat_scroll_timer_active = false;
                                            return false;
                                        }
                                        this.list.scroll_by(px(d));
                                        cx.notify();
                                        true
                                    });
                                    if !matches!(keep, Ok(true)) {
                                        break;
                                    }
                                }
                            })
                            .detach();
                        }
                    }
                    if changed || delta != 0.0 {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.chat_drag_y = None;
                this.chat_scroll_timer_active = false;
                if this.chat_selection.borrow_mut().end_drag() {
                    cx.notify();
                }
            }))
            .child(self.sidebar(l, c, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(error)
                    .children(self.archive_undo_banner(l, c, cx))
                    .child(div().flex_1().min_h_0().child(main)),
            )
            .children(self.agents_pane(viewport_w, c, window, cx))
            .children(self.btw_side_pane(viewport_w, window, cx))
            .children(self.files_pane(viewport_w, l, c, cx))
            .children(self.quit_prompt_panel(l, c, cx))
            .children(self.bypass_confirm_panel(l, c, cx))
            .children(self.delete_confirm_panel(l, c, cx))
            .children(self.summary_modal_element(l, c, cx).map(|m| deferred(div().absolute().inset_0().flex().items_center().justify_center().occlude().child(m)).with_priority(3)))
            .children({
                let weak = cx.entity().downgrade();
                crate::undo_view::render_undo_modal(&self.undo_modal, c, l, move |action, window, cx| {
                    let _ = weak.update(cx, |this, cx| this.handle_undo_action(action, window, cx));
                })
                .map(|m| {
                    deferred(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .p_4()
                            .bg(gpui::black().opacity(0.45))
                            .occlude()
                            .child(m),
                    )
                    .with_priority(4)
                })
            })
            .children(self.update_popup(l, c, cx).map(|p| deferred(p).with_priority(2)))
            .children(self.agni_popup.as_ref().map(|p| deferred(p.clone()).with_priority(4)))
            .children({
                let weak = cx.entity().downgrade();
                crate::utilities_palette::render_utilities_palette(
                    &self.palette,
                    &self.palette_input,
                    l,
                    c,
                    move |action, window, cx| {
                        let _ = weak.update(cx, |this, cx| this.handle_palette_action(action, window, cx));
                    },
                )
                .map(|p| {
                    deferred(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_start()
                            .justify_center()
                            .pt(px(80.))
                            .px_4()
                            .bg(gpui::black().opacity(0.45))
                            .occlude()
                            .child(p),
                    )
                    .with_priority(5)
                })
            })
            .children(self.journal_card.clone().map(|card| {
                deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .bg(gpui::black().opacity(0.45))
                        .occlude()
                        .child(card),
                )
                .with_priority(5)
            }))
            // Under an open list: a click beside it only closes it.
            .when(self.popup.is_some(), |d| {
                let close = cx.listener(|this: &mut Self, _: &gpui::MouseDownEvent, window: &mut Window, cx: &mut Context<Self>| this.close_popup(window, cx));
                d.child(deferred(div().absolute().inset_0().occlude().on_mouse_down(MouseButton::Left, close)).with_priority(1))
            })
    }
}

pub(in crate::shell) const STREAM_COALESCE: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum CoalesceAction {
    NotifyNow,
    ScheduleAfter(Duration),
    AlreadyScheduled,
}

/// Coalesces rapid streaming text chunks into at most one redraw every [`STREAM_COALESCE`] (30 ms).
#[derive(Debug, Default)]
pub(in crate::shell) struct StreamCoalescer {
    last_notify: Option<Instant>,
    scheduled: bool,
}

impl StreamCoalescer {
    pub fn on_chunk(&mut self, now: Instant) -> CoalesceAction {
        match self.last_notify {
            None => {
                self.last_notify = Some(now);
                self.scheduled = false;
                CoalesceAction::NotifyNow
            }
            Some(prev) => {
                let elapsed = now.saturating_duration_since(prev);
                if elapsed >= STREAM_COALESCE {
                    self.last_notify = Some(now);
                    self.scheduled = false;
                    CoalesceAction::NotifyNow
                } else if !self.scheduled {
                    self.scheduled = true;
                    CoalesceAction::ScheduleAfter(STREAM_COALESCE - elapsed)
                } else {
                    CoalesceAction::AlreadyScheduled
                }
            }
        }
    }

    pub fn flushed(&mut self, now: Instant) {
        self.scheduled = false;
        self.last_notify = Some(now);
    }

    pub fn reset(&mut self) {
        self.scheduled = false;
        self.last_notify = None;
    }
}

pub(in crate::shell) struct CompactJob {
    pub stopper: Option<Stopper>,
    pub stopped: Arc<std::sync::atomic::AtomicBool>,
}

/// Returns the entry index after which the `/clear` `"New start"` or `/compact` divider belongs (`entry.seq <= up_to_seq`).
pub(in crate::shell) fn clear_divider_after_index(entries: &[Entry], up_to_seq: Seq) -> Option<usize> {
    entries.iter().rposition(|e| e.seq <= up_to_seq)
}

fn ask_snapshot_present_in_attention(hub: &AttentionHub, thread: &ThreadId) -> bool {
    hub.pending().iter().any(|w| &w.thread == thread)
}

#[path = "background_view.rs"]
mod background_view;
use background_view::in_front;
#[path = "codesweep_glue.rs"]
mod codesweep_glue;
#[path = "compact_glue.rs"]
mod compact_glue;
#[path = "connected_view.rs"]
mod connected_view;
#[path = "connected.rs"]
mod connected;
#[path = "connected_threads.rs"]
mod connected_threads;
#[path = "extensions_view.rs"]
mod extensions_view;
#[path = "files_view.rs"]
mod files_view;
#[path = "live_pill.rs"]
mod live_pill;
#[path = "logs_view.rs"]
mod logs_view;
#[path = "models_view.rs"]
mod models_view;
#[path = "next_message_glue.rs"]
mod next_message_glue;
#[path = "servers_view.rs"]
mod servers_view;
#[path = "settings_view/mod.rs"]
pub mod settings_view;
#[path = "swarm_view.rs"]
mod swarm_view;
#[path = "updates_view.rs"]
pub mod updates_view;
#[path = "voice_settings.rs"]
mod voice_settings;
#[path = "voice_view.rs"]
mod voice_view;

#[derive(Clone)]
struct ActiveChainRun {
    project_id: ProjectId,
    thread_id: ThreadId,
    helper_id: Option<String>,
    /// Root of the kept git worktree copy (used for `remove_kept_worktree`).
    work_folder: PathBuf,
    /// Project subfolder inside the kept worktree copy (used for `run_chain_check`).
    check_folder: PathBuf,
    kept_worktree: bool,
    check_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    checking: bool,
}

enum DoorCmd {
    Send { thread_id: ThreadId, text: String, reply: std::sync::mpsc::SyncSender<ks_code_core::door::CommandStatus> },
    Answer { thread_id: ThreadId, ask_id: String, reply: AnswerReply, from: AnswerFrom, resp: std::sync::mpsc::SyncSender<ks_code_core::door::CommandStatus> },
    Stop { thread_id: ThreadId, reply: std::sync::mpsc::SyncSender<ks_code_core::door::CommandStatus> },
    BypassOff { thread_id: ThreadId, reply: std::sync::mpsc::SyncSender<ks_code_core::door::CommandStatus> },
    Snapshot { thread_id: ThreadId, reply: std::sync::mpsc::SyncSender<(Vec<String>, String, bool)> },
    OpenFolder { path: PathBuf, reply: std::sync::mpsc::SyncSender<ks_code_core::door::CommandStatus> },
}

struct DoorSnapshotState {
    base: ks_code_core::door::DoorSnapshot,
    per_thread: HashMap<ThreadId, (Vec<String>, String, bool)>,
}

struct DoorWake {
    pending: std::sync::atomic::AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl DoorWake {
    fn new() -> Self {
        Self {
            pending: std::sync::atomic::AtomicBool::new(false),
            waker: Mutex::new(None),
        }
    }

    fn notify(&self) {
        self.pending.store(true, std::sync::atomic::Ordering::Release);
        if let Some(w) = self.waker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            w.wake();
        }
    }
}

struct DoorWait<'a>(&'a DoorWake);

impl std::future::Future for DoorWait<'_> {
    type Output = ();
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<()> {
        if self.0.pending.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return Poll::Ready(());
        }
        let mut slot = self.0.waker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(cx.waker().clone());
        drop(slot);
        if self.0.pending.swap(false, std::sync::atomic::Ordering::AcqRel) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

struct AppDoorHandler {
    snapshot: Arc<Mutex<DoorSnapshotState>>,
    tx: std::sync::mpsc::Sender<DoorCmd>,
    wake: Arc<DoorWake>,
}

impl ks_code_core::door::DoorHandler for AppDoorHandler {
    fn snapshot(&self, thread_id: Option<&ThreadId>) -> ks_code_core::door::DoorSnapshot {
        let state = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut snap = state.base.clone();
        drop(state);
        if let Some(tid) = thread_id {
            snap.active_thread = Some(tid.clone());
            let (reply, rx) = std::sync::mpsc::sync_channel(1);
            if self.tx.send(DoorCmd::Snapshot { thread_id: tid.clone(), reply }).is_ok() {
                self.wake.notify();
                if let Ok((recent, active_text, active_running)) = rx.recv_timeout(Duration::from_secs(2)) {
                    snap.recent_lines = recent;
                    snap.active_text = active_text;
                    snap.active_running = active_running;
                    return snap;
                }
            }
            let fallback = self
                .snapshot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .per_thread
                .get(tid)
                .cloned();
            if let Some((_, active_text, active_running)) = fallback {
                snap.recent_lines.clear();
                snap.active_text = active_text;
                snap.active_running = active_running;
            } else {
                snap.recent_lines.clear();
                snap.active_text.clear();
                snap.active_running = false;
            }
        }
        snap
    }

    fn send(&self, thread_id: &ThreadId, text: &str) -> ks_code_core::door::CommandStatus {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(DoorCmd::Send { thread_id: thread_id.clone(), text: text.to_owned(), reply }).is_err() {
            return ks_code_core::door::CommandStatus::Refused { reason: "App closed.".into() };
        }
        self.wake.notify();
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| ks_code_core::door::CommandStatus::Refused { reason: "App did not respond in time.".into() })
    }

    fn answer(&self, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply, from: AnswerFrom) -> ks_code_core::door::CommandStatus {
        let (resp, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(DoorCmd::Answer {
            thread_id: thread_id.clone(),
            ask_id: ask_id.to_owned(),
            reply,
            from,
            resp,
        }).is_err() {
            return ks_code_core::door::CommandStatus::Refused { reason: "App closed.".into() };
        }
        self.wake.notify();
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| ks_code_core::door::CommandStatus::Refused { reason: "App did not respond in time.".into() })
    }

    fn stop(&self, thread_id: &ThreadId) -> ks_code_core::door::CommandStatus {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(DoorCmd::Stop { thread_id: thread_id.clone(), reply }).is_err() {
            return ks_code_core::door::CommandStatus::Refused { reason: "App closed.".into() };
        }
        self.wake.notify();
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| ks_code_core::door::CommandStatus::Refused { reason: "App did not respond in time.".into() })
    }

    fn bypass_off(&self, thread_id: &ThreadId) -> ks_code_core::door::CommandStatus {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(DoorCmd::BypassOff { thread_id: thread_id.clone(), reply }).is_err() {
            return ks_code_core::door::CommandStatus::Refused { reason: "App closed.".into() };
        }
        self.wake.notify();
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| ks_code_core::door::CommandStatus::Refused { reason: "App did not respond in time.".into() })
    }

    fn open_folder(&self, path: &Path) -> ks_code_core::door::CommandStatus {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        if self.tx.send(DoorCmd::OpenFolder { path: path.to_path_buf(), reply }).is_err() {
            return ks_code_core::door::CommandStatus::Refused { reason: "App closed.".into() };
        }
        self.wake.notify();
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| ks_code_core::door::CommandStatus::Refused { reason: "App did not respond in time.".into() })
    }
}

#[cfg(feature = "ks-selftest")]
#[path = "selftest.rs"]
pub mod selftest;

#[cfg(test)]
#[path = "shell_test.rs"]
mod tests;
