//! Platform-agnostic AX/UIA `<= 400 ms` UI-settle detector (`Spec 81 §2.1`, clean-room MIT).
//!
//! Instead of sleeping blindly or burning an LLM turn on a half-rendered window, callers poll a
//! lightweight [`UiSnapshot`] (AX/UIA tree fingerprint plus optional 48-tile luminance fallback)
//! until consecutive samples stabilize or the bounded `<= 400 ms` wait expires.

/// Hard upper bound for UI settle waits (`Spec 81 §2.1`).
pub const MAX_SETTLE_WAIT_MS: u64 = 400;
/// Number of tiles used in the optional luminance-grid fallback.
pub const LUMINANCE_TILES: usize = 48;

/// Lightweight snapshot of the active UI state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSnapshot {
    /// Fingerprint of the host AX/UIA accessibility subtree.
    pub tree_hash: u64,
    /// Optional 48-tile grayscale luminance summary (`0..=255`) for vision-only fallbacks.
    pub luminance_tiles: Option<[u8; LUMINANCE_TILES]>,
}

impl UiSnapshot {
    pub fn from_tree_hash(tree_hash: u64) -> Self {
        Self {
            tree_hash,
            luminance_tiles: None,
        }
    }

    pub fn with_tiles(tree_hash: u64, tiles: [u8; LUMINANCE_TILES]) -> Self {
        Self {
            tree_hash,
            luminance_tiles: Some(tiles),
        }
    }

    /// True when two snapshots match on tree hash and within `max_tile_delta` across all 48 tiles.
    pub fn is_stable_against(&self, prev: &UiSnapshot, max_tile_delta: u8) -> bool {
        if self.tree_hash != prev.tree_hash {
            return false;
        }
        match (self.luminance_tiles, prev.luminance_tiles) {
            (Some(a), Some(b)) => a
                .iter()
                .zip(b.iter())
                .all(|(x, y)| x.abs_diff(*y) <= max_tile_delta),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Configuration for [`SettleDetector`] (always clamped to [`MAX_SETTLE_WAIT_MS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleConfig {
    pub max_wait_ms: u64,
    pub poll_interval_ms: u64,
    pub required_stable_samples: usize,
    pub max_tile_delta: u8,
}

impl Default for SettleConfig {
    fn default() -> Self {
        Self {
            max_wait_ms: MAX_SETTLE_WAIT_MS,
            poll_interval_ms: 40,
            required_stable_samples: 2,
            max_tile_delta: 4,
        }
    }
}

impl SettleConfig {
    /// Returns the effective bounded wait window (never above [`MAX_SETTLE_WAIT_MS`]).
    pub fn effective_max_wait_ms(&self) -> u64 {
        self.max_wait_ms.min(MAX_SETTLE_WAIT_MS)
    }

    /// Returns the effective required consecutive matching transitions (`>= 1`).
    pub fn effective_required_stable(&self) -> usize {
        self.required_stable_samples.max(1)
    }
}

/// Result returned once a UI settle check completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleOutcome {
    Settled { elapsed_ms: u64, samples: usize },
    TimedOut { elapsed_ms: u64, samples: usize },
}

impl SettleOutcome {
    pub fn is_settled(&self) -> bool {
        matches!(self, SettleOutcome::Settled { .. })
    }

    pub fn elapsed_ms(&self) -> u64 {
        match self {
            SettleOutcome::Settled { elapsed_ms, .. }
            | SettleOutcome::TimedOut { elapsed_ms, .. } => *elapsed_ms,
        }
    }
}

/// Stateful detector accepting timestamped [`UiSnapshot`] samples.
#[derive(Debug, Clone)]
pub struct SettleDetector {
    config: SettleConfig,
    prev: Option<UiSnapshot>,
    stable_streak: usize,
    samples: usize,
}

impl SettleDetector {
    pub fn new(config: SettleConfig) -> Self {
        Self {
            config,
            prev: None,
            stable_streak: 0,
            samples: 0,
        }
    }

    /// Feeds one snapshot observed at `elapsed_ms` since polling started.
    pub fn observe(&mut self, elapsed_ms: u64, snapshot: UiSnapshot) -> Option<SettleOutcome> {
        self.samples += 1;
        if let Some(prev) = &self.prev {
            if snapshot.is_stable_against(prev, self.config.max_tile_delta) {
                self.stable_streak += 1;
            } else {
                self.stable_streak = 0;
            }
        }
        self.prev = Some(snapshot);

        if self.stable_streak >= self.config.effective_required_stable() {
            return Some(SettleOutcome::Settled {
                elapsed_ms: elapsed_ms.min(self.config.effective_max_wait_ms()),
                samples: self.samples,
            });
        }
        if elapsed_ms >= self.config.effective_max_wait_ms() {
            return Some(SettleOutcome::TimedOut {
                elapsed_ms: self.config.effective_max_wait_ms(),
                samples: self.samples,
            });
        }
        None
    }
}

/// Runs a deterministic bounded settle loop using caller-supplied sampling, sleep, and clock hooks.
pub fn wait_for_settle(
    config: SettleConfig,
    mut sample: impl FnMut() -> UiSnapshot,
    mut sleep_ms: impl FnMut(u64),
    mut now_ms: impl FnMut() -> u64,
) -> SettleOutcome {
    let start = now_ms();
    let max_wait = config.effective_max_wait_ms();
    let poll = config.poll_interval_ms.max(1);
    let mut detector = SettleDetector::new(config);
    loop {
        let elapsed = now_ms().saturating_sub(start);
        if let Some(outcome) = detector.observe(elapsed, sample()) {
            return outcome;
        }
        let remaining = max_wait.saturating_sub(elapsed);
        if remaining == 0 {
            return SettleOutcome::TimedOut {
                elapsed_ms: max_wait,
                samples: detector.samples,
            };
        }
        sleep_ms(poll.min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_after_transient_churn_within_400ms() {
        let seq = [10u64, 11, 20, 20, 20];
        let mut idx = 0usize;
        let clock = std::cell::Cell::new(0u64);
        let outcome = wait_for_settle(
            SettleConfig {
                max_wait_ms: 400,
                poll_interval_ms: 50,
                required_stable_samples: 2,
                max_tile_delta: 4,
            },
            || {
                let h = seq[idx.min(seq.len() - 1)];
                idx += 1;
                UiSnapshot::from_tree_hash(h)
            },
            |d| clock.set(clock.get() + d),
            || clock.get(),
        );
        assert_eq!(
            outcome,
            SettleOutcome::Settled {
                elapsed_ms: 200,
                samples: 5
            }
        );
    }

    #[test]
    fn clamps_max_wait_at_400ms_and_times_out_when_ui_keeps_changing() {
        let mut seq = 0u64;
        let clock = std::cell::Cell::new(0u64);
        let cfg = SettleConfig {
            max_wait_ms: 5_000, // deliberately above 400 ms cap
            poll_interval_ms: 100,
            required_stable_samples: 2,
            max_tile_delta: 2,
        };
        assert_eq!(cfg.effective_max_wait_ms(), MAX_SETTLE_WAIT_MS);
        let outcome = wait_for_settle(
            cfg,
            || {
                seq += 1;
                UiSnapshot::from_tree_hash(seq)
            },
            |d| clock.set(clock.get() + d),
            || clock.get(),
        );
        assert_eq!(
            outcome,
            SettleOutcome::TimedOut {
                elapsed_ms: 400,
                samples: 5
            }
        );
        assert!(outcome.elapsed_ms() <= MAX_SETTLE_WAIT_MS);
    }

    #[test]
    fn luminance_tiles_tolerate_small_jitter_and_reject_large_shift() {
        let base = [120u8; LUMINANCE_TILES];
        let mut minor = base;
        minor[7] = 123;
        let mut major = base;
        major[7] = 140;

        let s0 = UiSnapshot::with_tiles(42, base);
        let s1 = UiSnapshot::with_tiles(42, minor);
        let s2 = UiSnapshot::with_tiles(42, major);
        assert!(s1.is_stable_against(&s0, 4));
        assert!(!s2.is_stable_against(&s0, 4));
    }
}
