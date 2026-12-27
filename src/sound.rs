//! Short non-blocking OS sound when an agent waits for the user (`Spec 08 §4e.1`, `Spec 38 A14`).
//! Uses built-in OS tools (`afplay` on macOS, PowerShell `SystemSounds` on Windows) with zero new crates.
//! Off by default (`Settings::wait_sound_on == false`) and debounced so bursts never spam.

use std::collections::HashSet;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::notice::{CREATE_NO_WINDOW, Platform, windows_powershell_path};

/// Minimum interval between two wait sounds so bursts never spam the speaker.
pub const WAIT_SOUND_DEBOUNCE: Duration = Duration::from_secs(2);
/// Built-in macOS chime played by `/usr/bin/afplay`.
pub const MAC_WAIT_SOUND: &str = "/System/Library/Sounds/Tink.aiff";
/// PowerShell snippet playing the built-in Windows Asterisk sound.
pub const WINDOWS_SOUND_SCRIPT: &str = "[System.Media.SystemSounds]::Asterisk.Play()";

/// A platform sound command invoked directly (never through a shell interpreter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundCommand {
    pub program: String,
    pub args: Vec<String>,
    pub no_window: bool,
}

/// Builds the detached OS sound command for `platform`, or `None` when unsupported.
pub fn build_wait_sound_command(platform: Platform) -> Option<SoundCommand> {
    match platform {
        Platform::MacOs => Some(SoundCommand {
            program: "/usr/bin/afplay".to_owned(),
            args: vec![MAC_WAIT_SOUND.to_owned()],
            no_window: false,
        }),
        Platform::Windows => Some(SoundCommand {
            program: windows_powershell_path(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-WindowStyle".to_owned(),
                "Hidden".to_owned(),
                "-Command".to_owned(),
                WINDOWS_SOUND_SCRIPT.to_owned(),
            ],
            no_window: true,
        }),
        Platform::Linux | Platform::Other => None,
    }
}

/// Pure debounce clock so at most one sound plays per `window`.
#[derive(Debug)]
pub struct SoundDebounce {
    window: Duration,
    last_played: Option<Instant>,
}

impl SoundDebounce {
    pub const fn new(window: Duration) -> Self {
        Self { window, last_played: None }
    }

    /// Returns `true` and records `now` when outside the debounce window.
    pub fn allow(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last_played
            && now.checked_duration_since(last).is_some_and(|elapsed| elapsed < self.window)
        {
            return false;
        }
        self.last_played = Some(now);
        true
    }
}

/// Tracks both debounce and already-announced waiting item IDs so polling never repeats a chime.
#[derive(Debug)]
pub struct WaitSoundState {
    debounce: SoundDebounce,
    seen_ids: HashSet<String>,
}

impl Default for WaitSoundState {
    fn default() -> Self {
        Self::new(WAIT_SOUND_DEBOUNCE)
    }
}

impl WaitSoundState {
    pub fn new(window: Duration) -> Self {
        Self { debounce: SoundDebounce::new(window), seen_ids: HashSet::new() }
    }

    /// Prunes resolved IDs and returns `true` if at least one new ID appeared and debounce allows a sound.
    pub fn check_items(&mut self, current_ids: &[&str], enabled: bool, now: Instant) -> bool {
        self.seen_ids.retain(|id| current_ids.iter().any(|cur| cur == id));
        let mut has_new = false;
        for &id in current_ids {
            if self.seen_ids.insert(id.to_owned()) {
                has_new = true;
            }
        }
        if !enabled || !has_new {
            return false;
        }
        self.debounce.allow(now)
    }
}

/// Pure helper combining enable flag, platform command lookup, debounce, and caller-provided spawner.
pub fn try_play_wait_sound_with<F>(
    enabled: bool,
    debounce: &mut SoundDebounce,
    now: Instant,
    platform: Platform,
    spawn: F,
) -> bool
where
    F: FnOnce(&SoundCommand) -> Result<(), String>,
{
    if !enabled {
        return false;
    }
    let Some(cmd) = build_wait_sound_command(platform) else {
        return false;
    };
    if !debounce.allow(now) {
        return false;
    }
    spawn(&cmd).is_ok()
}

static SUPPRESS_SYSTEM_SOUNDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Silences real OS wait sounds (`afplay` / PowerShell) during tests.
pub fn suppress_system_sounds_for_tests() {
    SUPPRESS_SYSTEM_SOUNDS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Spawns `cmd` completely detached (null stdio, hidden console on Windows) and reaps it off-thread.
pub fn spawn_detached(cmd: &SoundCommand) -> Result<(), String> {
    if cfg!(test)
        || SUPPRESS_SYSTEM_SOUNDS.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var_os("KS_CODE_NO_OS_NOTICES").is_some()
    {
        return Ok(());
    }
    let mut proc_cmd = Command::new(&cmd.program);
    proc_cmd
        .args(&cmd.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if cmd.no_window {
        std::os::windows::process::CommandExt::creation_flags(&mut proc_cmd, CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = CREATE_NO_WINDOW;
    let mut child = proc_cmd.spawn().map_err(|err| err.to_string())?;
    let _ = std::thread::Builder::new()
        .name("sound-wait".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

fn global_state() -> &'static Mutex<WaitSoundState> {
    static STATE: OnceLock<Mutex<WaitSoundState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WaitSoundState::default()))
}

/// Plays the wait sound once (non-blocking, debounced to max 1 per 2 s).
/// Returns `true` if the sound process was spawned.
pub fn play_wait_sound() -> bool {
    let Ok(mut state) = global_state().lock() else {
        return false;
    };
    try_play_wait_sound_with(
        true,
        &mut state.debounce,
        Instant::now(),
        Platform::current(),
        spawn_detached,
    )
}

/// Plays the wait sound only when `enabled` is `true` (non-blocking, debounced).
pub fn play_wait_sound_if_enabled(enabled: bool) -> bool {
    if !enabled {
        return false;
    }
    play_wait_sound()
}

/// Plays the wait sound if any waiting item ID is newly observed and `enabled` is `true`.
/// Independent of `notices_off` and window focus, and safe to call on every poll.
pub fn play_wait_sound_for_items(current_ids: &[&str], enabled: bool) -> bool {
    let should_play = {
        let Ok(mut state) = global_state().lock() else {
            return false;
        };
        state.check_items(current_ids, enabled, Instant::now())
    };
    if !should_play {
        return false;
    }
    let Some(cmd) = build_wait_sound_command(Platform::current()) else {
        return false;
    };
    spawn_detached(&cmd).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_and_windows_commands_are_detached_and_safe() {
        let mac = build_wait_sound_command(Platform::MacOs).expect("macos command");
        assert_eq!(mac.program, "/usr/bin/afplay");
        assert_eq!(mac.args, vec![MAC_WAIT_SOUND]);
        assert!(!mac.no_window);

        let win = build_wait_sound_command(Platform::Windows).expect("windows command");
        assert!(win.program.to_ascii_lowercase().ends_with("powershell.exe"), "{}", win.program);
        assert!(win.no_window);
        assert_eq!(
            win.args,
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                WINDOWS_SOUND_SCRIPT,
            ]
        );

        assert!(build_wait_sound_command(Platform::Linux).is_none());
        assert!(build_wait_sound_command(Platform::Other).is_none());
    }

    #[test]
    fn debounce_allows_at_most_one_sound_per_window() {
        let start = Instant::now();
        let mut d = SoundDebounce::new(WAIT_SOUND_DEBOUNCE);
        assert!(d.allow(start));
        assert!(!d.allow(start));
        assert!(!d.allow(start + Duration::from_millis(1_999)));
        assert!(d.allow(start + WAIT_SOUND_DEBOUNCE));
        assert!(!d.allow(start + WAIT_SOUND_DEBOUNCE + Duration::from_millis(500)));
        assert!(d.allow(start + WAIT_SOUND_DEBOUNCE * 2));
    }

    #[test]
    fn disabled_or_unsupported_never_spawns_and_does_not_arm_debounce() {
        let start = Instant::now();
        let mut d = SoundDebounce::new(WAIT_SOUND_DEBOUNCE);
        let mut spawned = 0usize;

        assert!(!try_play_wait_sound_with(false, &mut d, start, Platform::MacOs, |_| {
            spawned += 1;
            Ok(())
        }));
        assert_eq!(spawned, 0);

        assert!(!try_play_wait_sound_with(true, &mut d, start, Platform::Other, |_| {
            spawned += 1;
            Ok(())
        }));
        assert_eq!(spawned, 0);

        // First enabled + supported call right away still plays.
        assert!(try_play_wait_sound_with(true, &mut d, start, Platform::MacOs, |_| {
            spawned += 1;
            Ok(())
        }));
        assert_eq!(spawned, 1);

        // Burst within 2 s is suppressed.
        assert!(!try_play_wait_sound_with(
            true,
            &mut d,
            start + Duration::from_millis(500),
            Platform::MacOs,
            |_| {
                spawned += 1;
                Ok(())
            },
        ));
        assert_eq!(spawned, 1);
    }

    #[test]
    fn wait_sound_state_chimes_once_per_new_item_and_respects_debounce() {
        let start = Instant::now();
        let mut state = WaitSoundState::new(WAIT_SOUND_DEBOUNCE);

        // Empty list never chimes.
        assert!(!state.check_items(&[], true, start));
        // Disabled still records seen IDs so enabling later does not spam old waiting items.
        assert!(!state.check_items(&["a"], false, start));
        assert!(!state.check_items(&["a"], true, start));

        // New item chimes once, repeats of same item stay silent.
        assert!(state.check_items(&["a", "b"], true, start));
        assert!(!state.check_items(&["a", "b"], true, start + Duration::from_secs(10)));

        // Another new item within debounce window is suppressed.
        assert!(!state.check_items(&["a", "b", "c"], true, start + Duration::from_secs(1)));

        // Resolving and re-adding after debounce chimes again.
        assert!(!state.check_items(&["a"], true, start + Duration::from_secs(1)));
        assert!(state.check_items(&["a", "b"], true, start + WAIT_SOUND_DEBOUNCE));
    }
}
