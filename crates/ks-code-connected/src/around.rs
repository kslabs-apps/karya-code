//! Watches for sleep and own-address changes so reconnections start immediately (C3, page 75).
//! Free of Karya: knows no ledger and no window.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant, SystemTime};

use crate::ways::local_ip_for;

/// How often the watcher checks clocks and own addresses while a computer is paired.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);
/// A jump larger than this resets retry backoff.
pub const SLEEP_GAP: Duration = Duration::from_secs(3);
/// A jump larger than this also ends links that may be silently dead.
pub const LONG_SLEEP_GAP: Duration = Duration::from_secs(15);
/// Minimum interval between emitted signs.
pub const SIGN_EVERY: Duration = Duration::from_secs(2);

/// Clock and own-address queries behind a trait so tests can advance them by hand.
pub trait Around: Send + Sync {
    fn monotonic(&self) -> Instant;
    fn wall(&self) -> SystemTime;
    fn own_address(&self, target: SocketAddr) -> Option<IpAddr>;
}

/// Real OS clocks and non-sending UDP route lookup.
pub struct SystemAround;

impl Around for SystemAround {
    fn monotonic(&self) -> Instant {
        Instant::now()
    }

    fn wall(&self) -> SystemTime {
        SystemTime::now()
    }

    fn own_address(&self, target: SocketAddr) -> Option<IpAddr> {
        local_ip_for(target.ip())
    }
}

/// What changed since the previous check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AroundEvent {
    None,
    /// Short pause (gap > 3 s): reset retry backoff and wake retries.
    WakeShort,
    /// Long pause (gap > 15 s): reset retry backoff and end links that may be silently dead.
    WakeLong,
    /// Own source address toward a target changed: reset retry backoff, abort races and end affected links.
    AddressChanged,
}

impl AroundEvent {
    /// True when existing links should also be dropped (long sleep or address change).
    pub fn ends_links(self) -> bool {
        matches!(self, AroundEvent::WakeLong | AroundEvent::AddressChanged)
    }
}

/// Detects sleep gaps (using both monotonic and wall clocks, since macOS and Windows advance them differently
/// during sleep) and own-address changes, rate-limited to at most one sign per [`SIGN_EVERY`].
pub struct Detector {
    last_mono: Instant,
    last_wall: SystemTime,
    last_sign: Option<Instant>,
    own: HashMap<SocketAddr, IpAddr>,
}

impl Detector {
    pub fn new(around: &dyn Around) -> Detector {
        Detector { last_mono: around.monotonic(), last_wall: around.wall(), last_sign: None, own: HashMap::new() }
    }

    /// Checks clocks and own addresses toward `targets`.
    /// Call roughly every [`WATCH_EVERY`].
    pub fn check(&mut self, around: &dyn Around, targets: &[SocketAddr]) -> AroundEvent {
        let now_mono = around.monotonic();
        let now_wall = around.wall();
        let mono_elapsed = now_mono.saturating_duration_since(self.last_mono);
        // Ignore backward wall-clock jumps (NTP corrections).
        let wall_elapsed = now_wall.duration_since(self.last_wall).unwrap_or(Duration::ZERO);
        self.last_mono = now_mono;
        self.last_wall = now_wall;

        let elapsed = mono_elapsed.max(wall_elapsed);
        let gap = elapsed.saturating_sub(WATCH_EVERY);
        let mut event = if gap > LONG_SLEEP_GAP {
            AroundEvent::WakeLong
        } else if gap > SLEEP_GAP {
            AroundEvent::WakeShort
        } else {
            AroundEvent::None
        };

        let mut addr_changed = false;
        self.own.retain(|target, _| targets.contains(target));
        for &target in targets {
            if let Some(ip) = around.own_address(target)
                && let Some(before) = self.own.insert(target, ip)
                && before != ip
            {
                addr_changed = true;
            }
        }
        if addr_changed && event != AroundEvent::WakeLong {
            event = AroundEvent::AddressChanged;
        }
        if event == AroundEvent::None {
            return AroundEvent::None;
        }
        if let Some(last) = self.last_sign
            && now_mono.saturating_duration_since(last) < SIGN_EVERY
        {
            return AroundEvent::None;
        }
        self.last_sign = Some(now_mono);
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeAround {
        mono: Mutex<Instant>,
        wall: Mutex<SystemTime>,
        addr: Mutex<Option<IpAddr>>,
    }

    impl FakeAround {
        fn new(ip: &str) -> FakeAround {
            FakeAround { mono: Mutex::new(Instant::now()), wall: Mutex::new(SystemTime::now()), addr: Mutex::new(Some(ip.parse().unwrap())) }
        }

        fn advance_mono(&self, d: Duration) {
            *self.mono.lock().unwrap() += d;
        }

        fn advance_wall(&self, d: Duration) {
            *self.wall.lock().unwrap() += d;
        }

        fn set_ip(&self, ip: &str) {
            *self.addr.lock().unwrap() = Some(ip.parse().unwrap());
        }
    }

    impl Around for FakeAround {
        fn monotonic(&self) -> Instant {
            *self.mono.lock().unwrap()
        }

        fn wall(&self) -> SystemTime {
            *self.wall.lock().unwrap()
        }

        fn own_address(&self, _: SocketAddr) -> Option<IpAddr> {
            *self.addr.lock().unwrap()
        }
    }

    #[test]
    fn detects_short_and_long_sleep_on_either_clock_and_rate_limits() {
        let target: SocketAddr = "192.168.1.10:47531".parse().unwrap();
        let fake = FakeAround::new("192.168.1.2");
        let mut detector = Detector::new(&fake);
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::None);

        // Normal 2 s tick.
        fake.advance_mono(Duration::from_secs(2));
        fake.advance_wall(Duration::from_secs(2));
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::None);

        // Wall-only jump (macOS sleep where monotonic pauses): 6 s -> gap 4 s > 3 s.
        fake.advance_mono(Duration::from_secs(2));
        fake.advance_wall(Duration::from_secs(6));
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::WakeShort);

        // Monotonic-only jump within rate-limit window -> suppressed.
        fake.advance_mono(Duration::from_secs(25));
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::WakeLong, "25 s elapsed clears 2 s rate limit");

        // Address change immediately within 2 s is rate-limited.
        fake.advance_mono(Duration::from_millis(500));
        fake.set_ip("10.0.0.5");
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::None);

        // Next change after >= 2 s fires.
        fake.advance_mono(Duration::from_secs(2));
        fake.set_ip("10.0.0.6");
        assert_eq!(detector.check(&fake, &[target]), AroundEvent::AddressChanged);
    }
}
