//! The live pill: "2 running · 1 waiting for you" in the macOS menu bar or the Windows tray (`specs/workers.md`,
//! "The live pill"). Here is what it counts and says; the system's part is in `ks_code_cli::pill`. It is there
//! only while something runs or waits, or while the app works without its window, and only changes are sent.

use ks_code_cli::pill::{Entry as PillEntry, View};
use ks_code_core::provider::plainly;

use super::*;

/// One chat with something going on in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::shell) struct ChatState {
    pub thread: String,
    pub title: String,
    /// Agents that work and are not waiting for the person.
    pub running: usize,
    /// Questions of this chat that wait for the person.
    pub waiting: usize,
    /// When the oldest of them began to wait; the smallest wins.
    pub since_ms: u64,
}

/// How many agents of one chat work. The leader that waits for the person is not one of them; helpers of the
/// turn and helpers started beside it count once each.
pub(in crate::shell) fn running_agents<'a>(
    leader: Option<bool>,
    helpers: impl Iterator<Item = (&'a str, HelperState)>,
) -> usize {
    let mut ids: Vec<&str> = helpers.filter(|(_, s)| *s == HelperState::Running).map(|(id, _)| id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len() + usize::from(leader == Some(false))
}

/// Compact read-only AI quota, reset, and local speed card rendered inside the native Live Pill.
/// Built strictly from in-memory state — never makes a network request.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::shell) struct QuotaCard {
    pub session_cap_cents: Option<u32>,
    pub limit_resets: Vec<(String, Option<String>)>,
    pub local_speed: Option<(String, f64)>,
}

impl QuotaCard {
    pub(in crate::shell) fn is_empty(&self) -> bool {
        self.session_cap_cents.is_none() && self.limit_resets.is_empty() && self.local_speed.is_none()
    }
}

/// What the pill shows, or nothing when there is no reason for it.
pub(in crate::shell) fn pill_view(
    chats: &[ChatState],
    background: bool,
    quota: Option<&QuotaCard>,
    l: Language,
) -> Option<View> {
    let running: usize = chats.iter().map(|c| c.running).sum();
    let waiting: usize = chats.iter().map(|c| c.waiting).sum();
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(l.with("pill.running", "n", &running.to_string()).to_string());
    }
    if waiting > 0 {
        parts.push(l.with("pill.waiting", "n", &waiting.to_string()).to_string());
    }
    if parts.is_empty() {
        if !background {
            return None;
        }
        parts.push(l.t("pill.finished").to_string());
    }

    let mut asking: Vec<&ChatState> = chats.iter().filter(|c| c.waiting > 0).collect();
    asking.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.thread.cmp(&b.thread)));
    let mut working: Vec<&ChatState> = chats.iter().filter(|c| c.running > 0).collect();
    working.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.thread.cmp(&b.thread)));
    let front = asking.first().or_else(|| working.first()).map(|c| c.thread.clone()).unwrap_or_default();

    let name = |c: &ChatState| {
        let title: String = plainly(&c.title).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
        if title.is_empty() { l.t("pill.untitled").to_string() } else { title }
    };
    let mut entries = Vec::new();
    for (head, list) in [("pill.head.waiting", &asking), ("pill.head.running", &working)] {
        if list.is_empty() {
            continue;
        }
        entries.push(PillEntry::Heading(l.t(head).to_string()));
        entries.extend(list.iter().map(|c| {
            let n = if head == "pill.head.waiting" { c.waiting } else { c.running };
            let label = if n > 1 { format!("{} ({n})", name(c)) } else { name(c) };
            PillEntry::Chat { thread: c.thread.clone(), label }
        }));
    }

    let mut quota_summary = Vec::new();
    if let Some(q) = quota.filter(|q| !q.is_empty()) {
        if !entries.is_empty() {
            entries.push(PillEntry::Line);
        }
        entries.push(PillEntry::Heading(l.t("pill.head.quota").to_string()));
        if let Some(cents) = q.session_cap_cents {
            let amount = crate::settings::format_spend_cap_usd(cents);
            let line = l.with("pill.quota.cap", "amount", &amount).to_string();
            quota_summary.push(line.clone());
            entries.push(PillEntry::Status(line));
        }
        for (provider, reset) in q.limit_resets.iter().take(3) {
            let clean_name: String = plainly(provider).chars().take(24).collect();
            let line = match reset.as_deref().filter(|r| !r.is_empty()) {
                Some(when) => {
                    let clean_when: String = plainly(when).chars().take(32).collect();
                    l.with("pill.quota.reset", "name", &clean_name)
                        .replace("{time}", &clean_when)
                }
                None => l.with("pill.quota.reset_unknown", "name", &clean_name).to_string(),
            };
            quota_summary.push(line.clone());
            entries.push(PillEntry::Status(line));
        }
        if let Some((local_name, rate)) = &q.local_speed
            && rate.is_finite()
            && *rate > 0.0
        {
            let clean_name: String = plainly(local_name).chars().take(24).collect();
            let rate_str = format!("{rate:.1}");
            let line = l
                .with("pill.quota.speed", "name", &clean_name)
                .replace("{rate}", &rate_str);
            quota_summary.push(line.clone());
            entries.push(PillEntry::Status(line));
        }
        entries.push(PillEntry::Status(l.t("pill.quota.readonly").to_string()));
    }

    if !entries.is_empty() {
        entries.push(PillEntry::Line);
    }
    entries.push(PillEntry::Chat { thread: String::new(), label: l.t("pill.open").to_string() });
    let quota_text = (!quota_summary.is_empty()).then(|| quota_summary.join(" · "));
    Some(View { title: parts.join(" · "), quota: quota_text, front, entries })
}

impl Shell {
    /// Builds the read-only in-memory quota/speed snapshot for the Live Pill (zero network).
    pub(in crate::shell) fn quota_card(&self) -> Option<QuotaCard> {
        let mut limit_resets: Vec<(String, Option<String>)> = self
            .limit_resets
            .iter()
            .map(|(thread_id, reset)| {
                let title = self
                    .ledger
                    .thread(&ThreadId(thread_id.clone()))
                    .ok()
                    .flatten()
                    .map(|t| t.title)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| thread_id.chars().take(12).collect());
                (title, reset.clone())
            })
            .collect();
        limit_resets.sort_by(|a, b| a.0.cmp(&b.0));

        let local_speed = self.settings.own.iter().find_map(|source| {
            if !source.is_here() {
                return None;
            }
            let rate = *self.model_speeds.get(&source.id)?;
            (rate.is_finite() && rate > 0.0).then(|| (source.title(), rate))
        });

        let card = QuotaCard {
            session_cap_cents: self.settings.session_spend_cap_cents,
            limit_resets,
            local_speed,
        };
        (!card.is_empty()).then_some(card)
    }

    /// Every chat in which an agent works or a question waits.
    pub(in crate::shell) fn chat_states(&self) -> Vec<ChatState> {
        let mut chats: std::collections::BTreeMap<String, ChatState> = Default::default();
        let mut helpers: std::collections::BTreeMap<String, Vec<Helper>> = Default::default();
        for (thread, running) in &self.running {
            helpers.entry(thread.clone()).or_default().extend(running.turn.helpers());
            chats.entry(thread.clone()).or_default();
        }
        for (thread, workers) in &self.standalone_workers {
            helpers.entry(thread.clone()).or_default().extend(workers.all());
        }
        for (thread, list) in &helpers {
            let leader = self.running.get(thread).map(|r| r.turn.waits_for_person());
            let n = running_agents(leader, list.iter().map(|h| (h.id.as_str(), h.state)));
            if n > 0 {
                chats.entry(thread.clone()).or_default().running = n;
            }
        }
        let mut ask = |thread: &str, since_ms: u64| {
            let chat = chats.entry(thread.to_owned()).or_default();
            chat.since_ms = if chat.waiting == 0 { since_ms } else { chat.since_ms.min(since_ms) };
            chat.waiting += 1;
        };
        for w in self.attention.pending() {
            ask(w.thread.as_str(), w.since_ms);
        }
        // Questions that are only in memory: may this provider get the text, may the project's rules be used.
        for thread in self.background_consents.keys().chain(self.rules_pending.keys()) {
            ask(thread, u64::MAX);
        }
        if let Some(telling) = &self.telling {
            ask(&telling.thread.0, u64::MAX);
        }
        chats.retain(|_, c| c.running > 0 || c.waiting > 0);
        chats
            .into_iter()
            .map(|(thread, mut chat)| {
                chat.title = self.ledger.thread(&ThreadId(thread.clone())).ok().flatten().map(|t| t.title).unwrap_or_default();
                chat.thread = thread;
                chat
            })
            .collect()
    }

    /// Shows, changes or removes the pill. Called once a second; with nothing going on it looks no further.
    pub(in crate::shell) fn sync_pill(&mut self) {
        let off = self.settings.live_pill_off || self.ended;
        let quiet = self.running.is_empty()
            && self.standalone_workers.is_empty()
            && self.background.is_none()
            && self.waiting_questions() == 0;
        let view = if off || quiet {
            None
        } else {
            let quota = self.quota_card();
            pill_view(&self.chat_states(), self.background.is_some(), quota.as_ref(), self.language())
        };
        if view != self.pill {
            // A test never puts anything into the system's bar.
            if !cfg!(test) && std::env::var_os("KS_CODE_NO_OS_NOTICES").is_none() {
                ks_code_cli::pill::show(view.as_ref());
            }
            self.pill = view;
        }
    }
}

#[cfg(test)]
#[path = "live_pill_test.rs"]
mod live_pill_test;
