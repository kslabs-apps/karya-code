//! What the tool gate decided in one answer (`specs/workers.md`, "The agents pane"). Every row comes from a
//! question a provider's program really asked and from what was really answered; nothing is derived from
//! silence or time. A turn and its helpers write into one log, and the window keeps its own handle, so the
//! rows stay until the next question of the same chat.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The leader's rows have this in place of a helper's id.
pub const LEADER: &str = "";
/// How many decided rows are kept to be shown; the counts go on.
pub const KEPT: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Waits for the person.
    Waiting,
    /// Allowed without asking the person: a trust setting, an always-allowed command, a helper in its own copy.
    AutoAllowed,
    /// The person said yes.
    UserApproved,
    /// Said no, by the person or by a rule.
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRow {
    pub agent: String,
    /// The provider's id of the question; only unique per agent.
    pub ask: String,
    /// The command or file, as the person would be shown it.
    pub what: String,
    pub gate: Gate,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GateCounts {
    pub auto_allowed: usize,
    pub user_approved: usize,
    pub waiting: usize,
    pub denied: usize,
}

impl GateCounts {
    pub fn is_empty(&self) -> bool {
        *self == GateCounts::default()
    }

    fn add(&mut self, gate: Gate) {
        *match gate {
            Gate::Waiting => &mut self.waiting,
            Gate::AutoAllowed => &mut self.auto_allowed,
            Gate::UserApproved => &mut self.user_approved,
            Gate::Denied => &mut self.denied,
        } += 1;
    }
}

#[derive(Debug, Default)]
struct Rows {
    waiting: Vec<GateRow>,
    /// The newest last.
    decided: VecDeque<GateRow>,
    counts: HashMap<String, GateCounts>,
}

#[derive(Debug, Clone, Default)]
pub struct GateLog(Arc<Mutex<Rows>>);

impl GateLog {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A question now waits for the person.
    pub fn waiting(&self, agent: &str, ask: &str, what: &str) {
        let mut rows = self.rows();
        rows.waiting.retain(|r| r.agent != agent || r.ask != ask);
        rows.waiting.push(GateRow { agent: agent.into(), ask: ask.into(), what: what.into(), gate: Gate::Waiting });
    }

    pub fn decided(&self, agent: &str, ask: &str, what: &str, gate: Gate) {
        let mut rows = self.rows();
        rows.waiting.retain(|r| r.agent != agent || r.ask != ask);
        rows.counts.entry(agent.into()).or_default().add(gate);
        rows.decided.push_back(GateRow { agent: agent.into(), ask: ask.into(), what: what.into(), gate });
        while rows.decided.len() > KEPT {
            rows.decided.pop_front();
        }
    }

    /// The program does not wait for this question any more: nothing was decided.
    pub fn gone(&self, agent: &str, ask: &str) {
        self.rows().waiting.retain(|r| r.agent != agent || r.ask != ask);
    }

    /// A decision is taken back before it was used (Bypass turned off), and the person is asked after all.
    pub fn taken_back(&self, agent: &str, ask: &str, what: &str) {
        let mut rows = self.rows();
        if let Some(at) = rows.decided.iter().rposition(|r| r.agent == agent && r.ask == ask)
            && let Some(row) = rows.decided.remove(at)
            && let Some(count) = rows.counts.get_mut(agent)
        {
            let n = match row.gate {
                Gate::AutoAllowed => &mut count.auto_allowed,
                Gate::UserApproved => &mut count.user_approved,
                Gate::Denied => &mut count.denied,
                Gate::Waiting => &mut count.waiting,
            };
            *n = n.saturating_sub(1);
        }
        drop(rows);
        self.waiting(agent, ask, what);
    }

    /// The answer is over: nothing waits in it any more.
    pub fn close(&self) {
        self.rows().waiting.clear();
    }

    /// Of one agent, or of all.
    pub fn counts(&self, agent: Option<&str>) -> GateCounts {
        let rows = self.rows();
        let mut out = GateCounts::default();
        for (_, c) in rows.counts.iter().filter(|(a, _)| agent.is_none_or(|x| x == a.as_str())) {
            out.auto_allowed += c.auto_allowed;
            out.user_approved += c.user_approved;
            out.denied += c.denied;
        }
        out.waiting = rows.waiting.iter().filter(|r| agent.is_none_or(|x| x == r.agent)).count();
        out
    }

    /// What waits, then the last decisions, the newest first.
    pub fn latest(&self) -> Vec<GateRow> {
        let rows = self.rows();
        rows.waiting.iter().cloned().chain(rows.decided.iter().rev().cloned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denied_tool_is_counted_as_denied_and_waits_no_more() {
        let log = GateLog::default();
        log.waiting(LEADER, "1", "rm -r build");
        assert_eq!(log.counts(None), GateCounts { waiting: 1, ..Default::default() });
        log.decided(LEADER, "1", "rm -r build", Gate::Denied);
        assert_eq!(log.counts(None), GateCounts { denied: 1, ..Default::default() });
        assert_eq!(log.latest(), [GateRow { agent: LEADER.into(), ask: "1".into(), what: "rm -r build".into(), gate: Gate::Denied }]);
    }

    #[test]
    fn two_agents_wait_at_once_and_each_is_answered_alone() {
        let log = GateLog::default();
        // Both providers number their questions from 1.
        log.waiting(LEADER, "1", "npm test");
        log.waiting("h1", "1", "a.rs");
        assert_eq!(log.counts(None).waiting, 2);
        log.decided("h1", "1", "a.rs", Gate::AutoAllowed);
        assert_eq!(log.counts(Some(LEADER)), GateCounts { waiting: 1, ..Default::default() });
        assert_eq!(log.counts(Some("h1")), GateCounts { auto_allowed: 1, ..Default::default() });
        log.gone(LEADER, "1");
        assert_eq!(log.counts(None), GateCounts { auto_allowed: 1, ..Default::default() });
    }

    #[test]
    fn only_the_last_rows_are_kept_and_the_counts_go_on() {
        let log = GateLog::default();
        for n in 0..20 {
            log.decided(LEADER, &n.to_string(), "ls", Gate::UserApproved);
        }
        assert_eq!((log.latest().len(), log.counts(None).user_approved), (KEPT, 20));
    }

    #[test]
    fn a_taken_back_approval_waits_again() {
        let log = GateLog::default();
        log.decided(LEADER, "1", "open page", Gate::AutoAllowed);
        log.taken_back(LEADER, "1", "open page");
        assert_eq!(log.counts(None), GateCounts { waiting: 1, ..Default::default() });
        log.close();
        assert!(log.counts(None).is_empty() && log.latest().is_empty());
    }
}
