//! The context compiler: turns a conversation of the ledger into a request that any provider can be
//! given, within what the model can look at. See `specs/context.md` for the rules and why.
//!
//! It is a plain function of its input: the same conversation and model give the same request.

use std::fmt;
use std::path::PathBuf;

use crate::ledger::{Body, Entry, ModelRef, Role, ToolStatus, TurnOutcome};
use crate::provider::Model;
use crate::tools::Tool;

/// What a model is asked, in no provider's own format. Messages take turns, the person first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub model: ModelRef,
    pub max_output: u32,
    pub system: String,
    pub messages: Vec<Message>,
    /// The project's folder, for a provider that works in it with its own program.
    pub folder: Option<PathBuf>,
    /// Whether the model may ask to change files and run commands there. It asks each time.
    pub may_change: bool,
    /// Whether the person's own servers and connectors of the provider's program may be used. Each call asks.
    pub connectors: bool,
    /// The app's own tools, for a provider whose program can call them.
    pub tools: Vec<&'static Tool>,
    /// Optional `"Only read"` write policy derived from project context.
    pub write_policy: Option<Box<crate::files::WritePolicy>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// Always followed by its result, the first part of the next message.
    ToolCall { id: String, name: String, input: String },
    ToolResult { id: String, status: ToolStatus, output: String },
    /// An attached picture encoded as standard base64 (without a `data:` prefix).
    Image { name: String, media_type: String, data_base64: String },
}

/// The request and what had to be left out for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    pub request: Request,
    /// Messages and tool calls of the conversation that are not in the request.
    pub left_out: usize,
    /// Tool outputs and first messages that are there in a shorter form.
    pub shortened: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileError {
    /// There is nothing to answer: no question, or the last word is a model's.
    NoQuestion,
    /// The last question alone is too long for the model. It is never cut.
    TooLong { needed: u32, budget: u32 },
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileError::NoQuestion => f.write_str("there is no question to answer"),
            CompileError::TooLong { needed, budget } => write!(f, "the question needs about {needed} tokens, the model takes {budget}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// A careful guess of the tokens of a text, rather too many than too few: one for three ASCII
/// characters, one for each other character, two for those beyond the basic plane (emoji).
pub fn estimate(text: &str) -> u32 {
    let (mut ascii, mut other) = (0usize, 0usize);
    for c in text.chars() {
        match c as u32 {
            0..=0x7F => ascii += 1,
            0x80..=0xFFFF => other += 1,
            _ => other += 2,
        }
    }
    u32::try_from(ascii.div_ceil(3) + other).unwrap_or(u32::MAX)
}

/// The most that is used of what a model can look at, its answer included.
const LARGEST: u32 = 400_000;
/// What a request is brought down to where shorter old tool outputs are enough for it. It is all that a model of
/// 200,000 tokens takes with an answer of 32,000, so those are given what they were given before.
const LEAN: u32 = 158_000;

/// What a message and a part cost besides their text.
const FRAME: u32 = 8;
/// Modest fixed token estimate per attached picture (providers bill per tile, not per base64 byte).
pub const IMAGE_TOKENS: u32 = 1_000;

impl Request {
    pub fn estimate(&self) -> u32 {
        let part = |p: &Part| match p {
            Part::Text(t) => estimate(t),
            Part::ToolCall { id, name, input } => estimate(id) + estimate(name) + estimate(input),
            Part::ToolResult { id, output, .. } => estimate(id) + estimate(output),
            Part::Image { .. } => IMAGE_TOKENS,
        };
        let parts = self.messages.iter().map(|m| FRAME + m.parts.iter().map(|p| FRAME + part(p)).sum::<u32>());
        estimate(&self.system) + FRAME + parts.sum::<u32>()
    }
}

/// One thing a model did after a question.
enum Step<'a> {
    Text(&'a str),
    Tool { name: &'a str, input: &'a str, result: Option<(ToolStatus, &'a str)> },
    /// The answer did not end well: the next model must not take it for a whole one.
    Cut(TurnOutcome),
}

/// What a person wrote, and everything up to the next time they wrote.
struct Exchange<'a> {
    questions: Vec<&'a str>,
    steps: Vec<Step<'a>>,
}

impl Exchange<'_> {
    /// How many entries of the conversation are in it.
    fn len(&self) -> usize {
        self.questions.len() + self.steps.iter().filter(|s| !matches!(s, Step::Cut(_))).count()
    }
}

/// One way to make the request smaller, in the order they are tried.
#[derive(Clone, Copy)]
enum Saving {
    /// The output of this tool call (exchange, step) is shortened.
    Output(usize, usize),
    /// This exchange is left out; of the first, the question stays.
    Exchange(usize),
    /// Everything of the last answer before this step is left out.
    StepsBefore(usize),
    ShortenTask,
    LeaveOutTask,
}

/// Turns the conversation into a request to `model`. `instructions` is the app's own system text. The
/// locked spec stands before the last question, whole, whatever is left out.
pub fn compile(entries: &[Entry], model: &Model, target: &ModelRef, instructions: &str, spec: Option<&str>) -> Result<Compiled, CompileError> {
    compile_with_summary(entries, model, target, instructions, spec, None)
}

/// Like [`compile`], counting an optional compacted conversation `summary` inside the token budget
/// (so trimming and [`CompileError::TooLong`] account for it accurately).
pub fn compile_with_summary(
    entries: &[Entry],
    model: &Model,
    target: &ModelRef,
    instructions: &str,
    spec: Option<&str>,
    summary: Option<&str>,
) -> Result<Compiled, CompileError> {
    let spec = spec.map(|text| format!("[The spec I locked, to keep to:]\n{text}\n[End of the spec.]"));
    let summary_text = summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Previous conversation summary:\n{s}"));
    let mut exchanges = exchanges(entries);
    if let (Some(spec), Some(last)) = (&spec, exchanges.last_mut().filter(|x| !x.questions.is_empty())) {
        last.questions.insert(0, spec);
    }
    let last = exchanges.last().ok_or(CompileError::NoQuestion)?;
    if last.questions.is_empty() || !matches!(last.steps.last(), None | Some(Step::Tool { .. })) {
        return Err(CompileError::NoQuestion);
    }
    let system = system(entries, target, instructions);
    let savings = savings(&exchanges);
    let build = |count: usize| {
        let mut c = render(&exchanges, &savings[..count], model.tools);
        if let Some(ref text) = summary_text {
            match c.request.messages.first_mut() {
                Some(first) if first.role == Role::User => {
                    first.parts.insert(0, Part::Text(text.clone()));
                }
                _ => {
                    c.request.messages.insert(
                        0,
                        Message {
                            role: Role::User,
                            parts: vec![Part::Text(text.clone())],
                        },
                    );
                }
            }
        }
        c.request.model = target.clone();
        c.request.max_output = model.max_output;
        c.request.system.clone_from(&system);
        c
    };
    // More than this is dear and slow, and a model finds less in it.
    let budget = Model { context_window: model.context_window.min(LARGEST), ..model.clone() }.input_budget();
    let lean = budget.min(LEAN);
    let whole = build(0);
    if whole.request.estimate() <= lean {
        return Ok(whole);
    }
    let fits = |count: usize, limit: u32| build(count).request.estimate() <= limit;
    // The fewest savings that are enough: halving finds the place, a saving that cost more than it
    // gave (a note in place of a tiny message) only makes it look a little further.
    let least = |from: usize, end: usize, limit: u32| {
        let (mut low, mut high) = (from, end);
        while low < high {
            let middle = low + (high - low) / 2;
            if fits(middle, limit) { high = middle } else { low = middle + 1 }
        }
        (low..=end).find(|n| fits(*n, limit))
    };
    // Down to the lean size only old tool outputs get shorter. Anything else goes only when it has to.
    let mut from = 0;
    if lean < budget {
        let old = savings.iter().take_while(|s| matches!(s, Saving::Output(..))).count();
        from = least(0, old, lean).unwrap_or(old);
        if fits(from, budget) {
            return Ok(build(from));
        }
    }
    match least(from, savings.len(), budget) {
        Some(count) => Ok(build(count)),
        None => Err(CompileError::TooLong { needed: build(savings.len()).request.estimate(), budget }),
    }
}

fn exchanges(entries: &[Entry]) -> Vec<Exchange<'_>> {
    let mut out: Vec<Exchange<'_>> = Vec::new();
    for entry in entries {
        let step = match &entry.body {
            Body::Message { role: Role::User, text, .. } => {
                match out.last_mut() {
                    Some(x) if x.steps.is_empty() => x.questions.push(text),
                    _ => out.push(Exchange { questions: vec![text], steps: Vec::new() }),
                }
                continue;
            }
            Body::Message { role: Role::Assistant, text, .. } => Step::Text(text),
            Body::Tool { name, input, result, .. } => {
                Step::Tool { name, input, result: result.as_ref().map(|(status, output)| (*status, output.as_str())) }
            }
            Body::TurnEnded { outcome, .. } => Step::Cut(*outcome),
            // The system text says who wrote what; the locked spec is given by itself.
            Body::ModelSwitched { .. } | Body::Spec { .. } => continue,
        };
        match out.last_mut() {
            Some(x) => x.steps.push(step),
            None => out.push(Exchange { questions: Vec::new(), steps: vec![step] }),
        }
    }
    out
}

/// The app's instructions and, after a switch, who wrote the earlier answers.
fn system(entries: &[Entry], target: &ModelRef, instructions: &str) -> String {
    let mut others: Vec<String> = Vec::new();
    for entry in entries {
        if let Body::Message { model: Some(m), .. } = &entry.body {
            let name = format!("{}/{}", m.provider, m.model);
            if m != target && !others.contains(&name) {
                others.push(name);
            }
        }
    }
    if others.is_empty() {
        return instructions.to_owned();
    }
    let note = format!(
        "Earlier answers in this conversation were written by other models ({}). They are part of the same work: keep to what was decided and go on from where they stopped.",
        others.join(", ")
    );
    if instructions.is_empty() { note } else { format!("{instructions}\n\n{note}") }
}

fn savings(all: &[Exchange<'_>]) -> Vec<Saving> {
    let last = all.len() - 1;
    let outputs = |x: usize| {
        let long = move |(s, step): (usize, &Step<'_>)| match step {
            Step::Tool { result: Some((_, output)), .. } if shorten(output).is_some() => Some(Saving::Output(x, s)),
            _ => None,
        };
        all[x].steps.iter().enumerate().filter_map(long)
    };
    let mut out: Vec<Saving> = (0..last).flat_map(&outputs).collect();
    out.extend((0..last).map(Saving::Exchange));
    out.extend(outputs(last));
    if last > 0 && all[0].questions.iter().any(|q| shorten(q).is_some()) {
        out.push(Saving::ShortenTask);
    }
    if last > 0 {
        out.push(Saving::LeaveOutTask);
    }
    // The newest step stays: it is what the model has to answer.
    out.extend((1..all[last].steps.len()).map(Saving::StepsBefore));
    out
}

fn render(all: &[Exchange<'_>], savings: &[Saving], tools: bool) -> Compiled {
    let last = all.len() - 1;
    let mut short_output = std::collections::HashSet::new();
    let (mut gone, mut first_step, mut short_task, mut no_task) = (0, 0, false, false);
    for saving in savings {
        match *saving {
            Saving::Output(x, s) => drop(short_output.insert((x, s))),
            Saving::Exchange(x) => gone = x + 1,
            Saving::StepsBefore(s) => first_step = s,
            Saving::ShortenTask => short_task = true,
            Saving::LeaveOutTask => no_task = true,
        }
    }

    let mut out = Writer { messages: Vec::new(), tools, calls: 0 };
    let (mut left_out, mut shortened) = (0, 0);
    if gone > 0 {
        left_out = all[..gone].iter().map(Exchange::len).sum();
        if !no_task {
            for q in &all[0].questions {
                let short = if short_task { shorten(q) } else { None };
                shortened += usize::from(short.is_some());
                left_out -= 1;
                out.add(Role::User, Part::Text(short.unwrap_or_else(|| (*q).to_owned())));
            }
        }
        if left_out > 0 {
            out.add(Role::User, Part::Text(left_out_note(left_out)));
        }
    }
    for (x, exchange) in all.iter().enumerate().skip(gone) {
        if exchange.questions.is_empty() {
            out.add(Role::User, Part::Text("[The conversation starts with an answer.]".into()));
        }
        for q in &exchange.questions {
            out.add(Role::User, Part::Text((*q).to_owned()));
        }
        let skip = if x == last { first_step } else { 0 };
        let skipped = exchange.steps[..skip].iter().filter(|s| !matches!(s, Step::Cut(_))).count();
        if skipped > 0 {
            left_out += skipped;
            out.add(Role::User, Part::Text(left_out_note(skipped)));
        }
        for (s, step) in exchange.steps.iter().enumerate().skip(skip) {
            match step {
                Step::Text(text) => out.add(Role::Assistant, Part::Text((*text).to_owned())),
                Step::Tool { name, input, result } => {
                    let (status, output) = match *result {
                        None => (ToolStatus::NotRun, "No result was written down."),
                        // An answer that was stopped leaves its calls like this. "Failed" alone was taken for done.
                        Some((ToolStatus::Failed, "")) => (ToolStatus::Failed, "It was stopped before it ended, or failed without a word. It is not done: look at how things are before you say anything about it."),
                        Some(result) => result,
                    };
                    let short = if short_output.contains(&(x, s)) { shorten(output) } else { None };
                    shortened += usize::from(short.is_some());
                    out.tool(name, input, status, short.unwrap_or_else(|| output.to_owned()));
                }
                Step::Cut(outcome) => out.add(
                    Role::User,
                    Part::Text(
                        match outcome {
                            TurnOutcome::Cancelled => "[I stopped the answer here. It is not complete.]",
                            _ => "[The answer was cut off here. It is not complete.]",
                        }
                        .into(),
                    ),
                ),
            }
        }
    }
    let request = Request { model: ModelRef::new("", ""), max_output: 0, system: String::new(), messages: out.messages, folder: None, may_change: false, connectors: false, tools: Vec::new(), write_policy: None };
    Compiled { request, left_out, shortened }
}

fn left_out_note(count: usize) -> String {
    format!("[{count} earlier messages and tool calls of this conversation were left out here, because this model cannot take in all of it.]")
}

/// Puts parts into messages that take turns.
struct Writer {
    messages: Vec<Message>,
    tools: bool,
    calls: usize,
}

impl Writer {
    fn add(&mut self, role: Role, part: Part) {
        match self.messages.last_mut() {
            Some(m) if m.role == role => m.parts.push(part),
            _ => self.messages.push(Message { role, parts: vec![part] }),
        }
    }

    /// A call and its result, as parts of their own or, for a model without tools, as text.
    fn tool(&mut self, name: &str, input: &str, status: ToolStatus, output: String) {
        self.calls += 1;
        if self.tools {
            // New ids: those of one provider mean nothing to another.
            let id = format!("call-{}", self.calls);
            self.add(Role::Assistant, Part::ToolCall { id: id.clone(), name: name.into(), input: input.into() });
            self.add(Role::User, Part::ToolResult { id, status, output });
        } else {
            self.add(Role::Assistant, Part::Text(format!("(Historical note — earlier action already completed: {name}; input: {input}. Do not write tool calls as text.)")));
            self.add(Role::User, Part::Text(format!("(Historical note — recorded outcome of {name}, status: {})\n{output}", status.word())));
        }
    }
}

/// What is kept of each end of a long text, in characters.
const KEPT: usize = 300;

/// The beginning and the end of a long text with a note between them; none when that is not shorter.
fn shorten(text: &str) -> Option<String> {
    let count = text.chars().count();
    if count <= KEPT * 3 {
        return None;
    }
    let at = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    // Never inside an akshar: the cut moves outwards on both sides, so the two never meet.
    let head = crate::text::snap_to_grapheme_boundary(&text[..at(KEPT + 64)], at(KEPT));
    let from = at(count - KEPT);
    let tail = from + crate::text::next_grapheme_offset(&text[from..], 0);
    let gone = text[head..tail].chars().count();
    Some(format!("{}\n[… {gone} characters left out …]\n{}", &text[..head], &text[tail..]))
}

#[cfg(test)]
mod tests;
