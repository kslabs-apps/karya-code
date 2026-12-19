//! Karya Code's log helper (`specs/logs.md`): puts logs on the right line, lists them for a project, and
//! comments, uncomments, removes and renumbers them. It is a program of its own that reads one request from
//! its input, answers, and ends. It sends nothing anywhere and has no texts: the app has the words.

mod language;
mod place;
mod project;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use language::{Kind, Language};
use place::{Place, visit};

/// Begins the text of every log that the helper writes: `[karya 3] file.js:12 total() `.
const MARK: &str = "[karya ";
/// Larger files are not made by hand.
const LARGEST: u64 = 1 << 20;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    /// All logs of the project.
    List,
    /// The helper's logs in what is about to be committed.
    Check,
    Add { file: String, line: usize, name: String },
    Comment { targets: Vec<Target>, plain: bool },
    Uncomment { targets: Vec<Target> },
    Remove { targets: Vec<Target>, plain: bool },
    Renumber,
    /// Takes the last change back.
    Undo,
}

/// A log, or with the line 0 all of a file. Without any target: all of the project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Target {
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Log {
    pub file: String,
    /// From 1.
    pub line: usize,
    pub text: String,
    /// The helper wrote it.
    pub own: bool,
    /// It is commented out by the helper.
    pub off: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Answer {
    pub logs: Vec<Log>,
    /// How many logs were changed.
    pub changed: usize,
    /// Logs that were left as they are, because taking them out could break the code.
    pub left: Vec<Log>,
    /// Why nothing was done: `no_name`, `no_place`, `language`, `outside`, `changed_since`, `nothing`, `no_git`.
    pub problem: Option<String>,
}

impl Answer {
    fn problem(word: &str) -> Answer {
        Answer { problem: Some(word.into()), ..Default::default() }
    }
}

/// A file before and after the last change.
#[derive(Deserialize, Serialize)]
struct Change {
    file: String,
    before: String,
    after: String,
}

struct Found<'t> {
    node: Node<'t>,
    own: bool,
    off: bool,
}

/// `data`: the folder of the app's data, for what Undo needs.
pub fn run(project: &Path, data: &Path, request: Request) -> io::Result<Answer> {
    Ok(match request {
        Request::List => Answer { logs: list(project), ..Default::default() },
        Request::Check => check(project)?,
        Request::Add { file, line, name } => return add(project, data, &file, line, name.trim()),
        Request::Comment { targets, plain } => change(project, data, &targets, |f| !f.off && (f.own || plain), comment)?,
        Request::Uncomment { targets } => change(project, data, &targets, |f| f.off, uncomment)?,
        Request::Remove { targets, plain } => change(project, data, &targets, |f| f.own || plain, remove)?,
        Request::Renumber => renumber(project, data)?,
        Request::Undo => undo(project, data)?,
    })
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

/// The statement that writes a log, or the comments it was made into.
fn logs<'t>(root: Node<'t>, language: &Language, text: &str) -> Vec<Found<'t>> {
    let (mut out, mut last_off): (Vec<Found>, _) = (Vec::new(), usize::MAX);
    visit(root, &mut |node| {
        let said = &text[node.byte_range()];
        if node.kind() == "comment" {
            if let Some(line) = said.strip_prefix(language.off()) {
                // One log over several lines is several comments; it counts once.
                let row = node.start_position().row;
                if last_off.checked_add(1) != Some(row) || begins_log(language, line) {
                    out.push(Found { node, own: line.contains(MARK), off: true });
                }
                last_off = row;
            }
            return false;
        }
        if node.kind() != "expression_statement" {
            return true;
        }
        let call = node.named_child(0).filter(|c| matches!(c.kind(), "call_expression" | "call" | "function_call_expression"));
        let Some(function) = call.and_then(|c| c.child_by_field_name("function")).filter(|f| language.writes(&text[f.byte_range()])) else { return true };
        let given = text[function.end_byte()..node.end_byte()].trim_start_matches(['(', ' ', '\n', '\r', '\t', '"', '\'', '`']);
        out.push(Found { node, own: given.starts_with(MARK), off: false });
        false
    });
    out
}

fn begins_log(language: &Language, line: &str) -> bool {
    line.split('(').next().is_some_and(|f| language.writes(f.trim()))
}

fn read(path: &Path) -> Option<String> {
    (std::fs::metadata(path).ok()?.len() <= LARGEST).then(|| std::fs::read_to_string(path).ok())?
}

fn logs_of(file: &str, text: &str) -> Vec<Log> {
    let Some(language) = Language::of(Path::new(file)).filter(|l| l.may_have_logs(text)) else { return Vec::new() };
    let Some(tree) = language.parse(text) else { return Vec::new() };
    logs(tree.root_node(), &language, text).iter().map(|f| log(file, text, &language, f)).collect()
}

fn log(file: &str, text: &str, language: &Language, found: &Found) -> Log {
    let said = text[found.node.byte_range()].lines().next().unwrap_or("");
    let said = said.strip_prefix(language.off()).unwrap_or(said);
    Log { file: file.into(), line: line_of(text, found.node.start_byte()), text: said.chars().take(300).collect(), own: found.own, off: found.off }
}

fn list(project: &Path) -> Vec<Log> {
    project::files(project).iter().filter_map(|f| Some(logs_of(f, &read(&project.join(f))?))).flatten().collect()
}

/// What would be committed, not what is in the folder.
fn check(project: &Path) -> io::Result<Answer> {
    let Some(staged) = project::staged(project) else { return Ok(Answer::problem("no_git")) };
    let logs = staged.iter().flat_map(|(file, text)| logs_of(file, text)).filter(|l| l.own).collect();
    Ok(Answer { logs, ..Default::default() })
}

/// The file in the project, also when a link is on the way.
fn inside(project: &Path, file: &str) -> Option<PathBuf> {
    let plain = Path::new(file).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    let (root, path) = (project.canonicalize().ok()?, project.join(file).canonicalize().ok()?);
    (plain && path.starts_with(root)).then_some(path)
}

/// How much of the file the grammar cannot read. A change must not make it more.
fn broken(language: &Language, text: &str) -> usize {
    let mut count = 0;
    if let Some(tree) = language.parse(text) {
        visit(tree.root_node(), &mut |n| {
            count += usize::from(n.is_error() || n.is_missing());
            n.has_error()
        });
    }
    count
}

// ---- Putting one in ----

fn add(project: &Path, data: &Path, file: &str, line: usize, name: &str) -> io::Result<Answer> {
    let Some(path) = inside(project, file) else { return Ok(Answer::problem("outside")) };
    let (Some(language), Some(text)) = (Language::of(&path), read(&path)) else { return Ok(Answer::problem("language")) };
    let Some(after) = with_log(&language, file, &text, line, name) else {
        let there = language.parse(&text).is_some_and(|t| line > 0 && !place::named(t.root_node(), &language, &text, line - 1, name).is_empty());
        return Ok(Answer::problem(if there { "no_place" } else { "no_name" }));
    };
    let new = logs_of(file, &after).into_iter().filter(|l| !logs_of(file, &text).iter().any(|o| o.text == l.text)).collect();
    write(project, data, vec![Change { file: file.into(), before: text, after }])?;
    Ok(Answer { logs: new, changed: 1, ..Default::default() })
}

/// The text of the file with a log for the name; none when there is no place for it.
fn with_log(language: &Language, file: &str, text: &str, line: usize, name: &str) -> Option<String> {
    let tree = language.parse(text)?;
    let root = tree.root_node();
    let (node, place) = place::named(root, language, text, line.checked_sub(1)?, name).into_iter().find_map(|n| Some((n, place::find(language, text, n)?)))?;
    let number = 1 + logs(root, language, text).iter().filter(|f| f.own).filter_map(|f| number(&text[f.node.byte_range()])).max().unwrap_or(0);
    let function = place::function_of(node, text);
    let function = if function.is_empty() { String::new() } else { format!("{function}() ") };
    let short = file.rsplit('/').next().unwrap_or(file);
    let new_line = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let after = |line: usize| -> String {
        let log = language.log(&format!("{MARK}{number}] {short}:{line} {function}{name}:"), name);
        let (at, words) = match &place {
            Place::Before(n) => {
                let start = line_start(text, n.start_byte());
                let indent = &text[start..n.start_byte()];
                if indent.trim().is_empty() { (start, format!("{indent}{log}{new_line}")) } else { (n.start_byte(), format!("{} ", closed(language, &log))) }
            }
            Place::After(n) => {
                let start = line_start(text, n.start_byte());
                let indent = &text[start..n.start_byte()];
                // `line_end` is behind a carriage return no more than behind the line's end itself.
                let end = text[n.end_byte()..].find('\n').map_or(text.len(), |e| n.end_byte() + e);
                let end = if text[..end].ends_with('\r') && end > n.end_byte() { end - 1 } else { end };
                if indent.trim().is_empty() && only_comment(language, &text[n.end_byte()..end]) {
                    (end, format!("{new_line}{indent}{log}"))
                } else {
                    (n.end_byte(), format!("{} {log}", if text[n.byte_range()].ends_with(';') { "" } else { ";" }))
                }
            }
            Place::Inside(at) => (*at, format!(" {log}")),
        };
        format!("{}{words}{}", &text[..at], &text[at..])
    };
    // The line in the text is where the log ends up.
    let first = after(0);
    let real = line_of(&first, first.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count().min(first.len() - 1));
    let place_of = logs_of(file, &first).into_iter().find(|l| l.own && number_is(&l.text, number)).map_or(real, |l| l.line);
    let done = after(place_of);
    (broken(language, &done) <= broken(language, text)).then_some(done)
}

fn closed(language: &Language, log: &str) -> String {
    if language.kind == Kind::Python { format!("{log};") } else { log.into() }
}

fn only_comment(language: &Language, rest: &str) -> bool {
    let rest = rest.trim();
    match language.kind {
        Kind::Python => rest.is_empty() || rest.starts_with('#'),
        _ => rest.is_empty() || rest.starts_with("//") || (rest.starts_with("/*") && rest.find("*/") == Some(rest.len().wrapping_sub(2))),
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |n| n + 1)
}

/// The number in `[karya 3]`.
fn number(text: &str) -> Option<usize> {
    let (_, rest) = text.split_once(MARK)?;
    rest.split(']').next()?.parse().ok()
}

fn number_is(text: &str, wanted: usize) -> bool {
    number(text) == Some(wanted)
}

// ---- Changing what is there ----

/// What stands instead of a log: the bytes from, to, and the new words. None: it cannot go without harm.
type Edit = (usize, usize, String);

fn change(project: &Path, data: &Path, targets: &[Target], wanted: impl Fn(&Found) -> bool, edit: impl Fn(&Language, &str, &Found) -> Option<Edit>) -> io::Result<Answer> {
    let (mut answer, mut changes) = (Answer::default(), Vec::new());
    let named: BTreeSet<&str> = targets.iter().map(|t| t.file.as_str()).collect();
    let files = if targets.is_empty() { project::files(project) } else { named.iter().map(|f| f.to_string()).collect() };
    for file in files {
        let Some(path) = inside(project, &file) else {
            if targets.is_empty() { continue } else { return Ok(Answer::problem("outside")) }
        };
        let (Some(language), Some(text)) = (Language::of(&path), read(&path)) else { continue };
        let Some(tree) = language.parse(&text) else { continue };
        let mut after = text.clone();
        let found = logs(tree.root_node(), &language, &text);
        // From the end, so that what is before keeps its place.
        for f in found.iter().rev().filter(|f| wanted(f)) {
            let here = log(&file, &text, &language, f);
            if !targets.is_empty() && !targets.iter().any(|t| t.file == file && (t.line == 0 || t.line == here.line)) {
                continue;
            }
            let done = edit(&language, &text, f).map(|(from, to, new)| format!("{}{new}{}", &after[..from], &after[to..]));
            match done.filter(|d| broken(&language, d) <= broken(&language, &after)) {
                Some(done) => {
                    after = done;
                    answer.changed += 1;
                }
                None => answer.left.push(here),
            }
        }
        if after != text {
            changes.push(Change { file, before: text, after });
        }
    }
    answer.left.reverse();
    if changes.is_empty() {
        answer.problem = answer.left.is_empty().then(|| "nothing".into());
        return Ok(answer);
    }
    write(project, data, changes)?;
    Ok(answer)
}

/// The whole lines of a statement that shares them with nothing; with the line's end.
fn own_lines(text: &str, node: Node) -> Option<(usize, usize)> {
    let start = line_start(text, node.start_byte());
    let end = text[node.end_byte()..].find('\n').map_or(text.len(), |e| node.end_byte() + e + 1);
    (text[start..node.start_byte()].trim().is_empty() && matches!(text[node.end_byte()..end].trim(), "" | ";")).then_some((start, end))
}

/// Whether the statement is all that a body has, where one is needed.
fn is_needed(language: &Language, node: Node) -> bool {
    let Some(parent) = node.parent() else { return true };
    if !language.is_block(parent.kind()) {
        return true;
    }
    let mut cursor = parent.walk();
    parent.kind() == "block" && parent.named_children(&mut cursor).filter(|c| c.kind() != "comment").count() < 2
}

/// Whether something else would not happen any more without the log.
fn does_more(node: Node) -> bool {
    let mut calls = 0;
    visit(node, &mut |n| {
        calls += usize::from(matches!(
            n.kind(),
            "call_expression" | "call" | "function_call_expression" | "member_call_expression" | "scoped_call_expression" | "nullsafe_member_call_expression" | "new_expression" | "object_creation_expression" | "await_expression" | "await" | "yield_expression" | "yield" | "update_expression" | "assignment_expression" | "augmented_assignment_expression" | "named_expression"
        ));
        true
    });
    calls > 1
}

fn remove(_: &Language, text: &str, found: &Found) -> Option<Edit> {
    if found.off {
        let (start, end) = comment_lines(text, found.node)?;
        return Some((start, end, String::new()));
    }
    let language = if found.node.parent().is_some_and(|p| matches!(p.kind(), "block" | "module")) { Kind::Python } else { Kind::Js };
    if !found.own && does_more(found.node) {
        return None;
    }
    let node = found.node;
    let needed = node.parent().is_none_or(|p| !matches!(p.kind(), "program" | "statement_block" | "switch_case" | "switch_default" | "class_static_block" | "module" | "block" | "compound_statement" | "colon_block" | "case_statement" | "default_statement"));
    if needed {
        return Some((node.start_byte(), node.end_byte(), ";".into()));
    }
    let only = language == Kind::Python && node.parent().is_some_and(|p| p.kind() == "block" && p.named_children(&mut p.walk()).filter(|c| c.kind() != "comment").count() < 2);
    if only {
        return Some((node.start_byte(), node.end_byte(), "pass".into()));
    }
    if let Some((start, end)) = own_lines(text, node) {
        // The last line of a file without a line end: the end before it goes, so the file is as it was.
        let start = if text[start..end].ends_with('\n') { start } else { text[..start].trim_end_matches(['\r', '\n']).len().max(start.saturating_sub(2)) };
        return Some((start, end, String::new()));
    }
    // In a line with others: with the space, and for Python the semicolon, that came with it.
    let rest = &text[node.end_byte()..];
    let gone = rest.len() - rest.trim_start_matches([';', ' ']).len();
    let before = text[..node.start_byte()].trim_end_matches(' ');
    if gone > 0 && !rest[gone..].starts_with(['\n', '\r']) && !rest[gone..].is_empty() {
        return Some((node.start_byte(), node.end_byte() + gone, String::new()));
    }
    Some((before.trim_end_matches(if language == Kind::Python { ';' } else { '\0' }).len(), node.end_byte(), String::new()))
}

fn comment(language: &Language, text: &str, found: &Found) -> Option<Edit> {
    if is_needed(language, found.node) || (!found.own && does_more(found.node)) {
        return None;
    }
    let (start, end) = own_lines(text, found.node)?;
    let first = found.node.start_byte() - start;
    let off = language.off();
    // Every line begins where the first one does, so that nothing of a text over several lines is lost.
    let lines = text[start..end].split_inclusive('\n').enumerate().map(|(n, l)| {
        let indent = &text[start..start + first];
        if n == 0 { format!("{indent}{off}{}", &l[first..]) } else { format!("{indent}{off}{l}") }
    });
    Some((start, end, lines.collect()))
}

/// The lines of a log that was switched off; the next one begins with a log of its own.
fn comment_lines(text: &str, node: Node) -> Option<(usize, usize)> {
    let language = if text[node.byte_range()].starts_with('#') { "#~ " } else { "//~ " };
    let start = line_start(text, node.start_byte());
    if !text[start..node.start_byte()].trim().is_empty() {
        return None;
    }
    let mut end = start;
    for (n, line) in text[start..].split_inclusive('\n').enumerate() {
        let Some(rest) = line.trim_start().strip_prefix(language) else { break };
        let kind = if language == "#~ " { "x.py" } else if text.trim_start().starts_with("<?php") { "x.php" } else { "x.js" };
        if n > 0 && Language::of(Path::new(kind)).is_some_and(|l| begins_log(&l, rest)) {
            break;
        }
        end += line.len();
    }
    Some((start, end))
}

fn uncomment(language: &Language, text: &str, found: &Found) -> Option<Edit> {
    let (start, end) = comment_lines(text, found.node)?;
    let indent = &text[start..found.node.start_byte()];
    let lines = text[start..end].split_inclusive('\n').enumerate().map(|(n, l)| {
        let rest = l.strip_prefix(indent).unwrap_or(l).trim_start_matches(' ');
        let rest = rest.strip_prefix(language.off()).unwrap_or(rest);
        if n == 0 { format!("{indent}{rest}") } else { rest.into() }
    });
    Some((start, end, lines.collect()))
}

/// Numbers the helper's logs of every file from 1 and corrects the lines in their texts.
fn renumber(project: &Path, data: &Path) -> io::Result<Answer> {
    let (mut changes, mut changed) = (Vec::new(), 0);
    for file in project::files(project) {
        let Some(text) = read(&project.join(&file)).filter(|t| t.contains(MARK)) else { continue };
        let Some(language) = Language::of(Path::new(&file)) else { continue };
        let Some(tree) = language.parse(&text) else { continue };
        let (mut after, mut copied) = (String::new(), 0);
        for (n, f) in logs(tree.root_node(), &language, &text).iter().filter(|f| f.own).enumerate() {
            let range = f.node.byte_range();
            let Some(mark) = text[range.clone()].find(MARK).map(|m| range.start + m) else { continue };
            // `[karya 3] name.js:12 `
            let Some((name, rest)) = text[mark..range.end].split_once("] ").and_then(|(_, r)| r.split_once(':')) else { continue };
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let end = range.end - (text[mark..range.end].len() - text[mark..range.end].find(rest).unwrap_or(0)) + digits;
            let new = format!("{MARK}{}] {name}:{}", n + 1, line_of(&text, range.start));
            changed += usize::from(text[mark..end] != new);
            after.push_str(&text[copied..mark]);
            after.push_str(&new);
            copied = end;
        }
        after.push_str(&text[copied..]);
        if after != text && broken(&language, &after) <= broken(&language, &text) {
            changes.push(Change { file, before: text, after });
        }
    }
    if changes.is_empty() {
        return Ok(Answer::problem("nothing"));
    }
    write(project, data, changes)?;
    Ok(Answer { changed, ..Default::default() })
}

// ---- Writing, and taking it back ----

fn undo_file(project: &Path, data: &Path) -> PathBuf {
    // The place only has to differ between projects; what is in the file says which one it is for.
    let name = project.canonicalize().unwrap_or(project.into()).to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    data.join(format!("{name:016x}.json"))
}

/// What Undo needs is on the disk before the first file is touched.
fn write(project: &Path, data: &Path, changes: Vec<Change>) -> io::Result<()> {
    std::fs::create_dir_all(data)?;
    std::fs::write(undo_file(project, data), serde_json::to_vec(&changes)?)?;
    for change in &changes {
        // In place, so that the file keeps its rights and its links.
        std::fs::write(project.join(&change.file), &change.after)?;
    }
    Ok(())
}

fn undo(project: &Path, data: &Path) -> io::Result<Answer> {
    let stored = undo_file(project, data);
    let Some(changes) = std::fs::read(&stored).ok().and_then(|t| serde_json::from_slice::<Vec<Change>>(&t).ok()) else { return Ok(Answer::problem("nothing")) };
    let now: BTreeMap<&str, Option<String>> = changes.iter().map(|c| (c.file.as_str(), inside(project, &c.file).and_then(|p| read(&p)))).collect();
    // A file that the change did not reach, because it was cut off, is as it was before.
    if changes.iter().any(|c| now[c.file.as_str()].as_ref().is_none_or(|t| *t != c.after && *t != c.before)) {
        return Ok(Answer::problem("changed_since"));
    }
    for change in &changes {
        std::fs::write(project.join(&change.file), &change.before)?;
    }
    std::fs::remove_file(stored)?;
    Ok(Answer { changed: changes.len(), ..Default::default() })
}
