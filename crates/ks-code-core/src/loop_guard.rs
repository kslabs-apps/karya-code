//! Agent loop safety guards (`Spec 84 §3.2`, clean-room MIT):
//! 1. **6-Edit Per-File Circuit Breaker** ([`EditCircuitBreaker`]) — pauses thrashing and emits a
//!    root-cause escalation prompt on edit #6 to the same file without green tests.
//! 2. **Result-Diff Guard** ([`check_result_diff`]) — verifies modified paths against protected
//!    or locked file rules (catching side-scripts that mutate guarded files).
//! 3. **Prompt-Cache Prefix Byte-Stability** ([`canonical_json_value`], [`serialize_tool_schemas`])
//!    — guarantees deterministic `BTreeMap`-ordered tool-schema JSON across consecutive calls.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::tools::Tool;

/// Number of edits to the same file without green tests before escalating.
pub const MAX_EDITS_WITHOUT_GREEN_TESTS: usize = 6;

/// Result of recording one file edit in [`EditCircuitBreaker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditGuardOutcome {
    /// Under threshold; agent may proceed.
    Continue { path: String, edits: usize },
    /// Hit [`MAX_EDITS_WITHOUT_GREEN_TESTS`] or higher without green tests.
    Escalate {
        path: String,
        edits: usize,
        prompt: String,
    },
}

impl EditGuardOutcome {
    pub fn should_escalate(&self) -> bool {
        matches!(self, EditGuardOutcome::Escalate { .. })
    }
}

/// Tracks per-file edit counts within a single agent task and trips on edit #6 without green tests.
#[derive(Debug, Clone, Default)]
pub struct EditCircuitBreaker {
    counts: BTreeMap<String, usize>,
    threshold: usize,
}

impl EditCircuitBreaker {
    /// Creates a circuit breaker with the default 6-edit threshold.
    pub fn new() -> Self {
        Self::with_threshold(MAX_EDITS_WITHOUT_GREEN_TESTS)
    }

    /// Creates a circuit breaker with a custom threshold (clamped to `>= 1`).
    pub fn with_threshold(threshold: usize) -> Self {
        Self {
            counts: BTreeMap::new(),
            threshold: threshold.max(1),
        }
    }

    /// Records an edit against `path` and returns whether to continue or escalate.
    pub fn record_edit(&mut self, path: &str) -> EditGuardOutcome {
        let key = normalize_guard_path(path);
        let edits = self.counts.entry(key.clone()).or_insert(0);
        *edits += 1;
        let count = *edits;
        if count >= self.threshold {
            let prompt = format!(
                "Circuit breaker triggered: '{key}' has been edited {count} times without green tests. \
                 Stop patching blindly. Summarize the root cause, list what each prior attempt assumed, \
                 and escalate to a higher-reasoning pass before editing '{key}' again."
            );
            EditGuardOutcome::Escalate {
                path: key,
                edits: count,
                prompt,
            }
        } else {
            EditGuardOutcome::Continue {
                path: key,
                edits: count,
            }
        }
    }

    /// Clears all per-file counters after a green test run.
    pub fn record_green_tests(&mut self) {
        self.counts.clear();
    }

    /// Clears the counter for a single file after its targeted tests pass.
    pub fn record_green_tests_for(&mut self, path: &str) {
        self.counts.remove(&normalize_guard_path(path));
    }

    /// Current consecutive edit count without green tests for `path`.
    pub fn count_for(&self, path: &str) -> usize {
        self.counts
            .get(&normalize_guard_path(path))
            .copied()
            .unwrap_or(0)
    }

    /// Sum of tracked edits across all files since the last green test run.
    pub fn total_edits(&self) -> usize {
        self.counts.values().sum()
    }
}

/// A rule naming protected or locked paths that an agent run must not modify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedRule {
    /// Exact relative path (`Cargo.lock`), directory prefix ending in `/` (`tests/locked/`),
    /// or simple glob with `*` (`*.lock`, `specs/frozen-*.md`).
    pub pattern: String,
    pub reason: String,
}

impl ProtectedRule {
    pub fn new(pattern: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            pattern: normalize_guard_path(&pattern.into()),
            reason: reason.into(),
        }
    }

    fn matches(&self, normalized_path: &str) -> bool {
        let pat = self.pattern.as_str();
        if pat.ends_with('/') {
            return normalized_path.starts_with(pat);
        }
        if pat.contains('*') {
            return glob_match(pat, normalized_path);
        }
        normalized_path == pat
    }
}

/// Violation reported when a modified path hits a [`ProtectedRule`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffViolation {
    pub path: String,
    pub matched_rule: String,
    pub reason: String,
}

/// Outcome of inspecting modified paths against protected/locked lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultDiffReport {
    pub checked_paths: usize,
    pub violations: Vec<DiffViolation>,
}

impl ResultDiffReport {
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }
}

/// Parses `git diff --name-only` stdout into trimmed, non-empty relative paths.
pub fn parse_diff_name_only(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(normalize_guard_path)
        .collect()
}

/// Checks every modified path against `protected_rules` and returns deterministic sorted violations.
pub fn check_result_diff<'a>(
    modified_paths: impl IntoIterator<Item = &'a str>,
    protected_rules: &[ProtectedRule],
) -> ResultDiffReport {
    let mut checked_paths = 0usize;
    let mut violations = Vec::new();
    for raw in modified_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        checked_paths += 1;
        let path = normalize_guard_path(trimmed);
        for rule in protected_rules {
            if rule.matches(&path) {
                violations.push(DiffViolation {
                    path: path.clone(),
                    matched_rule: rule.pattern.clone(),
                    reason: rule.reason.clone(),
                });
                break;
            }
        }
    }
    violations.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.matched_rule.cmp(&b.matched_rule)));
    ResultDiffReport {
        checked_paths,
        violations,
    }
}

/// Comparison between paths an agent claimed to edit and paths actually present in `git diff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedDiffReport {
    /// Paths claimed as edited that did not appear in the actual diff.
    pub missing_from_diff: Vec<String>,
    /// Paths modified in the actual diff that the agent never claimed.
    pub unclaimed_in_diff: Vec<String>,
}

impl ClaimedDiffReport {
    pub fn is_exact_match(&self) -> bool {
        self.missing_from_diff.is_empty() && self.unclaimed_in_diff.is_empty()
    }
}

/// Verifies claimed edit outcomes match actual file diffs deterministically.
pub fn verify_claimed_edits<'a>(
    claimed_paths: impl IntoIterator<Item = &'a str>,
    actual_diff_paths: impl IntoIterator<Item = &'a str>,
) -> ClaimedDiffReport {
    let normalize_set = |paths: Box<dyn Iterator<Item = &'a str> + '_>| {
        let mut set = std::collections::BTreeSet::new();
        for raw in paths {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                set.insert(normalize_guard_path(trimmed));
            }
        }
        set
    };
    let claimed = normalize_set(Box::new(claimed_paths.into_iter()));
    let actual = normalize_set(Box::new(actual_diff_paths.into_iter()));
    let missing_from_diff = claimed.difference(&actual).cloned().collect();
    let unclaimed_in_diff = actual.difference(&claimed).cloned().collect();
    ClaimedDiffReport {
        missing_from_diff,
        unclaimed_in_diff,
    }
}

/// Normalizes slashes and leading `./` segments for deterministic comparisons.
fn normalize_guard_path(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
}

/// Minimal linear-time wildcard match supporting `*` (any sequence, including `/`).
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Rebuilds a JSON value with all object keys sorted deterministically via [`BTreeMap`].
pub fn canonical_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonical_json_value(v)))
                .collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json_value).collect()),
        other => other.clone(),
    }
}

/// Serializes any JSON value with deterministically ordered object keys.
pub fn canonical_json_string(value: &Value) -> String {
    serde_json::to_string(&canonical_json_value(value)).expect("canonical JSON serialization")
}

/// Serializes tool schemas into a deterministic, byte-stable JSON prefix sorted by tool name
/// with `BTreeMap`-ordered schema fields so prompt caches stay warm across turns.
pub fn serialize_tool_schemas(tools: &[&Tool]) -> String {
    let mut ordered: Vec<&Tool> = tools.to_vec();
    ordered.sort_by_key(|t| t.name);
    let entries: Vec<Value> = ordered
        .into_iter()
        .map(|t| {
            let schema = serde_json::from_str::<Value>(t.input).unwrap_or(Value::Null);
            let mut obj = BTreeMap::new();
            obj.insert("description", Value::String(t.about.to_owned()));
            obj.insert("inputSchema", canonical_json_value(&schema));
            obj.insert("name", Value::String(t.name.to_owned()));
            let mut map = Map::new();
            for (k, v) in obj {
                map.insert(k.to_owned(), v);
            }
            Value::Object(map)
        })
        .collect();
    canonical_json_string(&Value::Array(entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Kind;
    use serde_json::json;

    #[test]
    fn six_edit_circuit_breaker_escalates_on_sixth_edit_and_resets_on_green_tests() {
        let mut breaker = EditCircuitBreaker::new();
        for expected in 1..=5 {
            let outcome = breaker.record_edit("./src\\foo.rs");
            assert_eq!(
                outcome,
                EditGuardOutcome::Continue {
                    path: "src/foo.rs".to_owned(),
                    edits: expected,
                }
            );
        }
        // Separate file has its own independent counter.
        assert_eq!(
            breaker.record_edit("src/bar.rs"),
            EditGuardOutcome::Continue {
                path: "src/bar.rs".to_owned(),
                edits: 1,
            }
        );
        // Edit #6 on foo.rs triggers escalation.
        let sixth = breaker.record_edit("src/foo.rs");
        assert!(sixth.should_escalate());
        let EditGuardOutcome::Escalate { path, edits, prompt } = sixth else {
            panic!("expected escalation on edit 6");
        };
        assert_eq!(path, "src/foo.rs");
        assert_eq!(edits, 6);
        assert!(prompt.contains("src/foo.rs") && prompt.contains("root cause"));

        // Green tests on foo.rs clear only foo.rs.
        breaker.record_green_tests_for("src/foo.rs");
        assert_eq!(breaker.count_for("src/foo.rs"), 0);
        assert_eq!(breaker.count_for("src/bar.rs"), 1);

        // Full green test run clears everything.
        breaker.record_green_tests();
        assert_eq!(breaker.total_edits(), 0);
    }

    #[test]
    fn result_diff_guard_catches_exact_prefix_and_glob_protected_paths() {
        let rules = vec![
            ProtectedRule::new("Cargo.lock", "lockfile must not change"),
            ProtectedRule::new("tests/locked/", "locked regression tests"),
            ProtectedRule::new("*.keystore", "signing material"),
            ProtectedRule::new("specs/frozen-*.md", "frozen specification"),
        ];
        let diff_out = "\
src/lib.rs
./Cargo.lock
tests\\locked\\regression.rs
release/app.keystore
specs/frozen-84.md
specs/draft-85.md
";
        let paths = parse_diff_name_only(diff_out);
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let report = check_result_diff(refs, &rules);
        assert!(!report.is_clean());
        assert_eq!(report.checked_paths, 6);
        let hit_paths: Vec<&str> = report.violations.iter().map(|v| v.path.as_str()).collect();
        assert_eq!(
            hit_paths,
            vec![
                "Cargo.lock",
                "release/app.keystore",
                "specs/frozen-84.md",
                "tests/locked/regression.rs",
            ]
        );
        assert!(check_result_diff(["src/main.rs", "README.md"], &rules).is_clean());
    }

    #[test]
    fn prompt_cache_prefix_serialization_is_byte_stable_across_calls() {
        const TOOL_B: Tool = Tool {
            name: "zeta",
            about: "Last tool",
            input: r#"{"type":"object","required":["z"],"properties":{"z":{"type":"string"},"a":{"type":"number"}}}"#,
        };
        const TOOL_A: Tool = Tool {
            name: "alpha",
            about: "First tool",
            input: r#"{"properties":{"x":{"type":"boolean"},"b":{"type":"integer"}},"type":"object"}"#,
        };

        let first = serialize_tool_schemas(&[&TOOL_B, &TOOL_A]);
        let second = serialize_tool_schemas(&[&TOOL_A, &TOOL_B]);
        assert_eq!(first.as_bytes(), second.as_bytes());
        assert!(first.find("\"alpha\"").unwrap() < first.find("\"zeta\"").unwrap());
        assert!(first.find("\"a\"").unwrap() < first.find("\"z\"").unwrap());

        // Same key-order stability for `encode_whole_prefix` across consecutive calls.
        let tools_v1: Value = serde_json::from_str(&first).unwrap();
        let tools_v2: Value = serde_json::from_str(&second).unwrap();
        let messages = vec![json!({ "role": "user", "content": "check cache prefix" })];
        let p1 = crate::next_message::encode_whole_prefix(
            Kind::Anthropic,
            "claude-sonnet-4",
            "System prompt",
            Some(&tools_v1),
            &messages,
        );
        let p2 = crate::next_message::encode_whole_prefix(
            Kind::Anthropic,
            "claude-sonnet-4",
            "System prompt",
            Some(&tools_v2),
            &messages,
        );
        assert_eq!(p1.as_bytes(), p2.as_bytes());

        // `tools::hear("tools/list", ...)` stays byte-identical across consecutive calls too.
        let crate::tools::Heard::Answer(r1) =
            crate::tools::hear(&json!({ "id": 1, "method": "tools/list" }), &[&TOOL_A, &TOOL_B])
        else {
            panic!("expected tools/list answer");
        };
        let crate::tools::Heard::Answer(r2) =
            crate::tools::hear(&json!({ "id": 1, "method": "tools/list" }), &[&TOOL_A, &TOOL_B])
        else {
            panic!("expected tools/list answer");
        };
        assert_eq!(canonical_json_string(&r1), canonical_json_string(&r2));
    }

    #[test]
    fn result_diff_guard_catches_claimed_vs_actual_mismatches() {
        let exact = verify_claimed_edits(["./src\\a.rs", "src/b.rs"], ["src/b.rs", "src/a.rs"]);
        assert!(exact.is_exact_match());

        let mismatch = verify_claimed_edits(["src/a.rs", "src/phantom.rs"], ["src/a.rs", "Cargo.lock"]);
        assert!(!mismatch.is_exact_match());
        assert_eq!(mismatch.missing_from_diff, vec!["src/phantom.rs"]);
        assert_eq!(mismatch.unclaimed_in_diff, vec!["Cargo.lock"]);
    }

    #[test]
    fn canonical_json_is_byte_identical_across_shuffled_map_insertions() {
        let mut m1 = std::collections::HashMap::new();
        m1.insert("zeta", json!({ "b": 2, "a": 1 }));
        m1.insert("alpha", json!("ok"));
        m1.insert("mid", json!([1, { "y": true, "x": false }]));

        let mut m2 = std::collections::HashMap::new();
        m2.insert("mid", json!([1, { "x": false, "y": true }]));
        m2.insert("alpha", json!("ok"));
        m2.insert("zeta", json!({ "a": 1, "b": 2 }));

        let v1 = serde_json::to_value(&m1).unwrap();
        let v2 = serde_json::to_value(&m2).unwrap();
        let first = canonical_json_string(&v1);
        for _ in 0..5 {
            assert_eq!(canonical_json_string(&v2).as_bytes(), first.as_bytes());
        }
        assert!(first.find("\"alpha\"").unwrap() < first.find("\"mid\"").unwrap());
        assert!(first.find("\"mid\"").unwrap() < first.find("\"zeta\"").unwrap());
    }
}
