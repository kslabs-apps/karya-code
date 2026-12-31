//! Pure-Rust Batch 4 utility primitives (`Spec 84 §3.4`, clean-room MIT, zero new deps):
//! 1. **Local dev port-killer probe** — safely parses listening port -> PID without allowing
//!    system/critical/self PIDs to be targeted.
//! 2. **Concealed-safe clipboard filter (Paste Deck -> Markdown)** — skips password-manager and
//!    concealed/transient pasteboard entries before bundling clips into Markdown.
//! 3. **Deterministic Sutra schema + numeric-bounds `check`** — catches both JSON shape drift and
//!    1000× value/unit errors (NaN/Inf, min/max bounds, baseline drift ratios).

use std::collections::BTreeSet;
use std::fmt;
use std::process::Command;

use serde_json::Value;

// ---------------------------------------------------------------------------
// 1. Local dev port-killer probe
// ---------------------------------------------------------------------------

/// Critical process names that must never be killed by a dev port-killer.
const PROTECTED_COMMANDS: &[&str] = &[
    "launchd",
    "kernel_task",
    "windowserver",
    "systemd",
    "init",
    "system",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "smss.exe",
    "winlogon.exe",
    "explorer.exe",
];

/// A process observed listening on a local TCP port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortProcess {
    pub port: u16,
    pub pid: u32,
    pub command: String,
    pub protocol: String,
}

/// Errors produced by port probing or kill-safety checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortSafetyError {
    InvalidPort,
    SystemPid(u32),
    ProtectedProcess { pid: u32, command: String },
    SelfPid(u32),
    CommandFailed(String),
}

impl fmt::Display for PortSafetyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PortSafetyError::InvalidPort => f.write_str("port must be between 1 and 65535"),
            PortSafetyError::SystemPid(pid) => write!(f, "refusing to target system PID {pid}"),
            PortSafetyError::ProtectedProcess { pid, command } => {
                write!(f, "refusing to target protected process '{command}' (PID {pid})")
            }
            PortSafetyError::SelfPid(pid) => write!(f, "refusing to target current process PID {pid}"),
            PortSafetyError::CommandFailed(msg) => write!(f, "port probe failed: {msg}"),
        }
    }
}

impl std::error::Error for PortSafetyError {}

/// Ensures a PID + command pair is safe to kill (never PID 0/1/4, self, or core OS daemons).
pub fn validate_killable_pid(pid: u32, self_pid: u32, command: &str) -> Result<(), PortSafetyError> {
    if matches!(pid, 0 | 1 | 4) {
        return Err(PortSafetyError::SystemPid(pid));
    }
    if pid == self_pid {
        return Err(PortSafetyError::SelfPid(pid));
    }
    let lower = command.trim().to_ascii_lowercase();
    let base = lower.rsplit(['/', '\\']).next().unwrap_or(lower.as_str());
    if PROTECTED_COMMANDS.contains(&base) {
        return Err(PortSafetyError::ProtectedProcess {
            pid,
            command: command.to_owned(),
        });
    }
    Ok(())
}

/// Convenience guard for a probed [`PortProcess`].
pub fn is_safe_to_kill(proc: &PortProcess, self_pid: u32) -> Result<(), PortSafetyError> {
    validate_killable_pid(proc.pid, self_pid, &proc.command)
}

/// Parses `lsof -nP -iTCP:<port> -sTCP:LISTEN -F pcTn` machine-readable output.
pub fn parse_lsof_field_output(output: &str, expected_port: u16) -> Vec<PortProcess> {
    let mut results = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current_pid: Option<u32> = None;
    let mut current_cmd = String::new();
    let mut current_proto = "TCP".to_owned();

    for line in output.lines() {
        let Some((tag, val)) = line.split_at_checked(1) else {
            continue;
        };
        match tag {
            "p" => {
                current_pid = val.trim().parse::<u32>().ok();
                current_cmd.clear();
                current_proto = "TCP".to_owned();
            }
            "c" => current_cmd = val.trim().to_owned(),
            "P" => {
                if !val.trim().is_empty() {
                    current_proto = val.trim().to_ascii_uppercase();
                }
            }
            "n" => {
                if let Some(pid) = current_pid
                    && extract_port_from_addr(val) == Some(expected_port)
                    && seen.insert((pid, expected_port))
                {
                    results.push(PortProcess {
                        port: expected_port,
                        pid,
                        command: if current_cmd.is_empty() {
                            "unknown".to_owned()
                        } else {
                            current_cmd.clone()
                        },
                        protocol: current_proto.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    results.sort_by_key(|p| (p.pid, p.command.clone()));
    results
}

/// Parses standard tabular `lsof -nP -iTCP:<port> -sTCP:LISTEN` output.
pub fn parse_lsof_table_output(output: &str, expected_port: u16) -> Vec<PortProcess> {
    let mut results = Vec::new();
    let mut seen = BTreeSet::new();
    for line in output.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        let Some(pid) = cols[1].parse::<u32>().ok() else {
            continue;
        };
        // Last token may be `(LISTEN)` so check second-to-last if needed.
        let addr_token = if cols.last() == Some(&"(LISTEN)") {
            cols[cols.len() - 2]
        } else {
            cols[cols.len() - 1]
        };
        if extract_port_from_addr(addr_token) == Some(expected_port)
            && seen.insert((pid, expected_port))
        {
            results.push(PortProcess {
                port: expected_port,
                pid,
                command: cols[0].to_owned(),
                protocol: cols[7].to_ascii_uppercase(),
            });
        }
    }
    results.sort_by_key(|p| (p.pid, p.command.clone()));
    results
}

/// Parses Windows `netstat -ano -p TCP` output for listeners on `expected_port`.
pub fn parse_windows_netstat_output(output: &str, expected_port: u16) -> Vec<PortProcess> {
    let mut results = Vec::new();
    let mut seen = BTreeSet::new();
    for line in output.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        if !cols[0].eq_ignore_ascii_case("TCP") || !cols[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        if extract_port_from_addr(cols[1]) != Some(expected_port) {
            continue;
        }
        if let Ok(pid) = cols[4].parse::<u32>()
            && seen.insert((pid, expected_port))
        {
            results.push(PortProcess {
                port: expected_port,
                pid,
                command: String::new(),
                protocol: "TCP".to_owned(),
            });
        }
    }
    results.sort_by_key(|p| p.pid);
    results
}

fn extract_port_from_addr(addr: &str) -> Option<u16> {
    let cleaned = addr.trim().trim_end_matches(" (LISTEN)");
    let (_, port_str) = cleaned.rsplit_once(':')?;
    port_str.trim().parse::<u16>().ok()
}

/// Probes the local machine for processes listening on TCP `port` without killing anything.
pub fn probe_listening_port(port: u16) -> Result<Vec<PortProcess>, PortSafetyError> {
    if port == 0 {
        return Err(PortSafetyError::InvalidPort);
    }
    #[cfg(unix)]
    {
        let out = Command::new("lsof")
            .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-F", "pcPn"])
            .output()
            .map_err(|e| PortSafetyError::CommandFailed(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_lsof_field_output(&text, port))
    }
    #[cfg(windows)]
    {
        let out = Command::new("netstat")
            .args(["-ano", "-p", "TCP"])
            .output()
            .map_err(|e| PortSafetyError::CommandFailed(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_windows_netstat_output(&text, port))
    }
}

// ---------------------------------------------------------------------------
// 2. Concealed-safe clipboard filter (Paste Deck -> Markdown)
// ---------------------------------------------------------------------------

/// Standard macOS, Windows, and Linux pasteboard markers for concealed/sensitive clips.
pub const CONCEALED_FORMAT_TAGS: &[&str] = &[
    "org.nspasteboard.concealedtype",
    "org.nspasteboard.transienttype",
    "org.nspasteboard.autogeneratedtype",
    "com.agilebits.onepassword",
    "com.bitwarden",
    "com.dashlane",
    "com.keepassxc",
    "excludeclipboardcontentfrommonitorprocessing",
    "clipboard viewer ignore",
    "x-kde-passwordmanagerhint",
    "canincludeinclipboardhistory=0",
    "canuploadtocloudclipboard=0",
];

/// Source app names whose clipboard contents must never be bundled into Markdown.
pub const KNOWN_PASSWORD_MANAGERS: &[&str] = &[
    "kavach vault",
    "kavach",
    "1password",
    "bitwarden",
    "keepassxc",
    "keepass",
    "keychain access",
    "dashlane",
    "lastpass",
    "enpass",
    "proton pass",
];

/// One clipboard entry evaluated before adding it to a Paste Deck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardClip {
    pub text: String,
    pub label: Option<String>,
    pub source_app: Option<String>,
    pub format_tags: Vec<String>,
    pub is_concealed_flag: bool,
}

impl ClipboardClip {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            label: None,
            source_app: None,
            format_tags: Vec::new(),
            is_concealed_flag: false,
        }
    }
}

/// Output of filtering and bundling safe clipboard clips into Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteDeckBundle {
    pub markdown: String,
    pub included: usize,
    pub skipped_concealed: usize,
    pub skipped_empty: usize,
}

/// Returns `true` when a clipboard clip carries concealed/transient/password-manager indicators.
pub fn is_concealed_clip(clip: &ClipboardClip) -> bool {
    if clip.is_concealed_flag {
        return true;
    }
    if let Some(app) = &clip.source_app {
        let lower = app.trim().to_ascii_lowercase();
        if KNOWN_PASSWORD_MANAGERS.iter().any(|pm| lower.contains(pm)) {
            return true;
        }
    }
    clip.format_tags.iter().any(|tag| {
        let lower = tag.trim().to_ascii_lowercase().replace(' ', "");
        CONCEALED_FORMAT_TAGS
            .iter()
            .any(|needle| lower.contains(&needle.replace(' ', "")))
    })
}

/// Filters out concealed and empty clips before bundling the remaining ones into Markdown.
pub fn bundle_paste_deck_markdown(clips: &[ClipboardClip]) -> PasteDeckBundle {
    let mut sections = Vec::new();
    let mut skipped_concealed = 0usize;
    let mut skipped_empty = 0usize;

    for clip in clips {
        if is_concealed_clip(clip) {
            skipped_concealed += 1;
            continue;
        }
        let body = clip.text.trim_end();
        if body.trim().is_empty() {
            skipped_empty += 1;
            continue;
        }
        let index = sections.len() + 1;
        let heading = clip
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map_or_else(|| format!("## Clip {index}"), |l| format!("## {l}"));
        let fence = markdown_fence_for(body);
        sections.push(format!("{heading}\n\n{fence}\n{body}\n{fence}"));
    }

    PasteDeckBundle {
        markdown: sections.join("\n\n"),
        included: sections.len(),
        skipped_concealed,
        skipped_empty,
    }
}

/// Picks a backtick fence strictly longer than any backtick run inside `body`.
fn markdown_fence_for(body: &str) -> String {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for b in body.bytes() {
        if b == b'`' {
            cur += 1;
            max_run = max_run.max(cur);
        } else {
            cur = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}

// ---------------------------------------------------------------------------
// 3. Deterministic Sutra schema + numeric-bounds `check` helper
// ---------------------------------------------------------------------------

/// Expected JSON type for a Sutra output field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    String,
    Integer,
    Number,
    Bool,
    Array,
    Object,
    Null,
}

impl FieldType {
    fn matches(self, val: &Value) -> bool {
        match self {
            FieldType::String => val.is_string(),
            FieldType::Integer => val.is_i64() || val.is_u64(),
            FieldType::Number => val.is_number(),
            FieldType::Bool => val.is_boolean(),
            FieldType::Array => val.is_array(),
            FieldType::Object => val.is_object(),
            FieldType::Null => val.is_null(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            FieldType::String => "string",
            FieldType::Integer => "integer",
            FieldType::Number => "number",
            FieldType::Bool => "boolean",
            FieldType::Array => "array",
            FieldType::Object => "object",
            FieldType::Null => "null",
        }
    }
}

/// Value-range and drift constraints preventing silent 1000× unit bugs in deterministic Sutras.
#[derive(Debug, Clone, PartialEq)]
pub struct NumericBounds {
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Optional reference value from a verified run.
    pub baseline: Option<f64>,
    /// Maximum allowed ratio `max(actual/baseline, baseline/actual)` (e.g. `10.0` catches 1000× drift).
    pub max_ratio_drift: Option<f64>,
    pub finite_only: bool,
}

impl Default for NumericBounds {
    fn default() -> Self {
        Self {
            min: None,
            max: None,
            baseline: None,
            max_ratio_drift: None,
            finite_only: true,
        }
    }
}

/// Validation rule for one dot-path field (supports `items[*].amount` array wildcards).
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRule {
    pub path: String,
    pub field_type: FieldType,
    pub required: bool,
    pub non_empty: bool,
    pub bounds: Option<NumericBounds>,
}

/// Schema contract for a deterministic zero-token Sutra output.
#[derive(Debug, Clone, PartialEq)]
pub struct SutraSchema {
    pub name: String,
    pub version: u32,
    pub fields: Vec<FieldRule>,
    pub allow_extra_fields: bool,
}

/// Specific schema or numeric-bound failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SutraViolation {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

/// Deterministic report from [`check_sutra_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SutraCheckReport {
    pub schema_name: String,
    pub version: u32,
    pub passed: bool,
    pub violations: Vec<SutraViolation>,
}

/// Validates `value` against `schema` for both structure and numeric sanity bounds.
pub fn check_sutra_output(schema: &SutraSchema, value: &Value) -> SutraCheckReport {
    let mut violations = Vec::new();
    let mut top_level_allowed = BTreeSet::new();

    for rule in &schema.fields {
        if let Some(first) = rule.path.split('.').next() {
            let key = first.strip_suffix("[*]").unwrap_or(first);
            top_level_allowed.insert(key);
        }
        let segments: Vec<&str> = rule.path.split('.').collect();
        validate_path(value, &segments, &rule.path, rule, &mut violations);
    }

    if !schema.allow_extra_fields
        && let Some(obj) = value.as_object()
    {
        for key in obj.keys() {
            if !top_level_allowed.contains(key.as_str()) {
                violations.push(SutraViolation {
                    path: key.clone(),
                    code: "sutra.extra_field",
                    message: format!("unexpected top-level field '{key}'"),
                });
            }
        }
    }

    violations.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(b.code)));
    SutraCheckReport {
        schema_name: schema.name.clone(),
        version: schema.version,
        passed: violations.is_empty(),
        violations,
    }
}

fn validate_path(
    current: &Value,
    segments: &[&str],
    display_path: &str,
    rule: &FieldRule,
    violations: &mut Vec<SutraViolation>,
) {
    let Some((&seg, rest)) = segments.split_first() else {
        validate_leaf(current, display_path, rule, violations);
        return;
    };

    if let Some(field) = seg.strip_suffix("[*]") {
        let Some(arr) = current.get(field) else {
            if rule.required {
                violations.push(SutraViolation {
                    path: display_path.to_owned(),
                    code: "sutra.missing_field",
                    message: format!("required array '{field}' is missing"),
                });
            }
            return;
        };
        let Some(items) = arr.as_array() else {
            violations.push(SutraViolation {
                path: display_path.to_owned(),
                code: "sutra.type_mismatch",
                message: format!("expected array at '{field}'"),
            });
            return;
        };
        for (idx, item) in items.iter().enumerate() {
            let item_path = display_path.replacen("[*]", &format!("[{idx}]"), 1);
            validate_path(item, rest, &item_path, rule, violations);
        }
        return;
    }

    match current.get(seg) {
        None => {
            if rule.required {
                violations.push(SutraViolation {
                    path: display_path.to_owned(),
                    code: "sutra.missing_field",
                    message: format!("required field '{display_path}' is missing"),
                });
            }
        }
        Some(next) => validate_path(next, rest, display_path, rule, violations),
    }
}

fn validate_leaf(
    value: &Value,
    path: &str,
    rule: &FieldRule,
    violations: &mut Vec<SutraViolation>,
) {
    if !rule.field_type.matches(value) {
        violations.push(SutraViolation {
            path: path.to_owned(),
            code: "sutra.type_mismatch",
            message: format!("expected {}", rule.field_type.label()),
        });
        return;
    }
    if rule.non_empty {
        let empty = match value {
            Value::String(s) => s.trim().is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        if empty {
            violations.push(SutraViolation {
                path: path.to_owned(),
                code: "sutra.empty_value",
                message: "field must not be empty".to_owned(),
            });
        }
    }
    if let (Some(bounds), Some(num)) = (&rule.bounds, value.as_f64()) {
        if bounds.finite_only && !num.is_finite() {
            violations.push(SutraViolation {
                path: path.to_owned(),
                code: "sutra.non_finite",
                message: "number must be finite".to_owned(),
            });
            return;
        }
        if let Some(min) = bounds.min
            && num < min
        {
            violations.push(SutraViolation {
                path: path.to_owned(),
                code: "sutra.below_min",
                message: format!("{num} is below minimum {min}"),
            });
        }
        if let Some(max) = bounds.max
            && num > max
        {
            violations.push(SutraViolation {
                path: path.to_owned(),
                code: "sutra.above_max",
                message: format!("{num} exceeds maximum {max}"),
            });
        }
        if let (Some(baseline), Some(max_ratio)) = (bounds.baseline, bounds.max_ratio_drift)
            && baseline > 0.0
            && num > 0.0
        {
            let ratio = (num / baseline).max(baseline / num);
            if ratio > max_ratio {
                violations.push(SutraViolation {
                    path: path.to_owned(),
                    code: "sutra.drift_ratio_exceeded",
                    message: format!(
                        "{num} drifts {ratio:.2}x from baseline {baseline} (limit {max_ratio}x)"
                    ),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn port_probe_parsers_and_system_pid_safety_guards() {
        let lsof_fields = "\
p41234
cnode
PTCP
n127.0.0.1:3000
p1
claunchd
PTCP
n*:3000
p99999
cpython3
PTCP
n127.0.0.1:5173
";
        let found = parse_lsof_field_output(lsof_fields, 3000);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].pid, 1);
        assert_eq!(found[1].pid, 41234);
        assert_eq!(found[1].command, "node");

        // System / self / protected daemon guards
        assert_eq!(is_safe_to_kill(&found[0], 5555), Err(PortSafetyError::SystemPid(1)));
        assert_eq!(
            validate_killable_pid(0, 5555, "kernel"),
            Err(PortSafetyError::SystemPid(0))
        );
        assert_eq!(
            validate_killable_pid(4, 5555, "System"),
            Err(PortSafetyError::SystemPid(4))
        );
        assert_eq!(
            validate_killable_pid(5555, 5555, "node"),
            Err(PortSafetyError::SelfPid(5555))
        );
        assert!(matches!(
            validate_killable_pid(222, 5555, "/System/Library/WindowServer"),
            Err(PortSafetyError::ProtectedProcess { .. })
        ));
        assert!(matches!(
            validate_killable_pid(333, 5555, "C:\\Windows\\System32\\lsass.exe"),
            Err(PortSafetyError::ProtectedProcess { .. })
        ));
        assert!(is_safe_to_kill(&found[1], 5555).is_ok());

        // Tabular lsof parser
        let table = "\
COMMAND   PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME
vite    18231 dev    24u  IPv6  0xabc      0t0  TCP [::1]:3000 (LISTEN)
";
        let tfound = parse_lsof_table_output(table, 3000);
        assert_eq!(tfound.len(), 1);
        assert_eq!((tfound[0].pid, tfound[0].command.as_str()), (18231, "vite"));

        // Windows netstat parser
        let win = "\
  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:3000           0.0.0.0:0              LISTENING       7812
  TCP    127.0.0.1:8080         0.0.0.0:0              ESTABLISHED     9001
";
        let wfound = parse_windows_netstat_output(win, 3000);
        assert_eq!(wfound.len(), 1);
        assert_eq!(wfound[0].pid, 7812);
    }

    #[test]
    fn concealed_clipboard_filter_skips_vault_and_concealed_clips_and_escapes_fences() {
        let clips = vec![
            ClipboardClip {
                text: "let x = 1;".into(),
                label: Some("Snippet".into()),
                source_app: Some("Karya Code".into()),
                format_tags: vec!["public.utf8-plain-text".into()],
                is_concealed_flag: false,
            },
            ClipboardClip {
                text: "SUPER_SECRET_PASSWORD".into(),
                label: None,
                source_app: Some("Kavach Vault".into()),
                format_tags: vec![],
                is_concealed_flag: false,
            },
            ClipboardClip {
                text: "ONEPASSWORD_TOKEN".into(),
                label: None,
                source_app: Some("Safari".into()),
                format_tags: vec!["org.nspasteboard.ConcealedType".into()],
                is_concealed_flag: false,
            },
            ClipboardClip {
                text: "WIN_SECRET".into(),
                label: None,
                source_app: None,
                format_tags: vec!["ExcludeClipboardContentFromMonitorProcessing".into()],
                is_concealed_flag: false,
            },
            ClipboardClip {
                text: "FLAGGED".into(),
                label: None,
                source_app: None,
                format_tags: vec![],
                is_concealed_flag: true,
            },
            ClipboardClip::plain("   \n  "),
            ClipboardClip::plain("```rust\nfn main() {}\n```"),
        ];

        let bundle = bundle_paste_deck_markdown(&clips);
        assert_eq!(bundle.included, 2);
        assert_eq!(bundle.skipped_concealed, 4);
        assert_eq!(bundle.skipped_empty, 1);
        assert!(bundle.markdown.contains("let x = 1;"));
        assert!(bundle.markdown.contains("````\n```rust"));
        for secret in ["SUPER_SECRET_PASSWORD", "ONEPASSWORD_TOKEN", "WIN_SECRET", "FLAGGED"] {
            assert!(!bundle.markdown.contains(secret), "leaked {secret}");
        }
    }

    #[test]
    fn sutra_check_catches_shape_drift_and_1000x_numeric_errors() {
        let schema = SutraSchema {
            name: "quote".into(),
            version: 1,
            allow_extra_fields: false,
            fields: vec![
                FieldRule {
                    path: "currency".into(),
                    field_type: FieldType::String,
                    required: true,
                    non_empty: true,
                    bounds: None,
                },
                FieldRule {
                    path: "total_inr".into(),
                    field_type: FieldType::Number,
                    required: true,
                    non_empty: false,
                    bounds: Some(NumericBounds {
                        min: Some(1.0),
                        max: Some(100_000.0),
                        baseline: Some(1_250.0),
                        max_ratio_drift: Some(10.0),
                        finite_only: true,
                    }),
                },
                FieldRule {
                    path: "items[*].qty".into(),
                    field_type: FieldType::Integer,
                    required: true,
                    non_empty: false,
                    bounds: Some(NumericBounds {
                        min: Some(1.0),
                        max: Some(500.0),
                        ..NumericBounds::default()
                    }),
                },
            ],
        };

        let ok = json!({
            "currency": "INR",
            "total_inr": 1_299.5,
            "items": [{ "qty": 2 }, { "qty": 10 }]
        });
        assert!(check_sutra_output(&schema, &ok).passed);

        // 1000x unit bug (paise leaked as INR) + extra field + negative qty
        let bad = json!({
            "currency": "INR",
            "total_inr": 1_250_000.0,
            "items": [{ "qty": 2 }, { "qty": 0 }],
            "surprise": true
        });
        let report = check_sutra_output(&schema, &bad);
        assert!(!report.passed);
        assert!(report.violations.iter().any(|v| v.code == "sutra.above_max"));
        assert!(report.violations.iter().any(|v| v.code == "sutra.drift_ratio_exceeded"));
        assert!(report.violations.iter().any(|v| v.code == "sutra.below_min" && v.path == "items[1].qty"));
        assert!(report.violations.iter().any(|v| v.code == "sutra.extra_field" && v.path == "surprise"));

        // Deterministic repeat output
        let report2 = check_sutra_output(&schema, &bad);
        assert_eq!(report, report2);
    }
}
