use super::*;
use crate::ledger::{CallId, MessageId};

fn entry(seq: i64, body: Body) -> Entry {
    Entry { seq, at_ms: 0, inherited: false, body }
}

fn target() -> ModelRef {
    ModelRef::new("two", "b")
}

fn other() -> ModelRef {
    ModelRef::new("one", "a")
}

fn user(text: &str) -> Body {
    Body::Message { id: MessageId(String::new()), role: Role::User, text: text.into(), model: None }
}

fn says(model: ModelRef, text: &str) -> Body {
    Body::Message { id: MessageId(String::new()), role: Role::Assistant, text: text.into(), model: Some(model) }
}

fn tool(name: &str, result: Option<&str>) -> Body {
    let result = result.map(|r| (ToolStatus::Done, r.to_owned()));
    Body::Tool { id: CallId("provider-own-id".into()), name: name.into(), input: "{\"x\": 1}".into(), result }
}

fn talk(bodies: Vec<Body>) -> Vec<Entry> {
    bodies.into_iter().enumerate().map(|(i, b)| entry(i as i64 + 1, b)).collect()
}

fn model(window: u32, tools: bool) -> Model {
    Model { id: "b".into(), name: "B".into(), context_window: window, max_output: window / 5, tools, sees: false, tier: Default::default() }
}

fn text_of(r: &Request) -> String {
    let part = |p: &Part| match p {
        Part::Text(t) => t.clone(),
        Part::ToolCall { name, input, .. } => format!("<call {name} {input}>"),
        Part::ToolResult { status, output, .. } => format!("<result {} {output}>", status.word()),
        Part::Image { name, media_type, .. } => format!("<image {name} {media_type}>"),
    };
    let message = |m: &Message| format!("{}: {}", m.role.word(), m.parts.iter().map(part).collect::<Vec<_>>().join(" + "));
    r.messages.iter().map(message).collect::<Vec<_>>().join("\n")
}

/// Conversations and exactly what the model is given, when everything fits.
#[test]
fn whole_conversations() {
    let switched = || Body::ModelSwitched { to: target() };
    let ended = |outcome| Body::TurnEnded { outcome, detail: "internal".into() };
    let table: Vec<(&str, Vec<Body>, bool, &str)> = vec![
        ("one question", vec![user("q")], true, "user: q"),
        ("a switch leaves no mark in the messages", vec![user("q"), says(other(), "a"), switched(), user("r")], true, "user: q\nassistant: a\nuser: r"),
        (
            "a call and its result stay together",
            vec![user("q"), says(other(), "look"), tool("read", Some("out")), says(other(), "a"), user("r")],
            true,
            "user: q\nassistant: look + <call read {\"x\": 1}>\nuser: <result done out>\nassistant: a\nuser: r",
        ),
        (
            "a model without tools reads them",
            vec![user("q"), tool("read", Some("out")), says(other(), "a"), user("r")],
            false,
            "user: q\nassistant: (Historical note — earlier action already completed: read; input: {\"x\": 1}. Do not write tool calls as text.)\nuser: (Historical note — recorded outcome of read, status: done)\nout\nassistant: a\nuser: r",
        ),
        ("a result to answer is a question too", vec![user("q"), tool("read", Some("out"))], true, "user: q\nassistant: <call read {\"x\": 1}>\nuser: <result done out>"),
        (
            "a call without a result gets one",
            vec![user("q"), tool("read", None), ended(TurnOutcome::Interrupted), user("r")],
            true,
            "user: q\nassistant: <call read {\"x\": 1}>\nuser: <result not-run No result was written down.> + [The answer was cut off here. It is not complete.] + r",
        ),
        (
            "half an answer is marked as half",
            vec![user("q"), says(other(), "hal"), ended(TurnOutcome::Cancelled), user("r")],
            true,
            "user: q\nassistant: hal\nuser: [I stopped the answer here. It is not complete.] + r",
        ),
        ("no answer at all", vec![user("q"), ended(TurnOutcome::Failed), user("r")], true, "user: q + [The answer was cut off here. It is not complete.] + r"),
        ("an answer first", vec![says(other(), "a"), user("r")], true, "user: [The conversation starts with an answer.]\nassistant: a\nuser: r"),
    ];
    for (name, bodies, tools, expected) in table {
        let c = compile(&talk(bodies), &model(100_000, tools), &target(), "", None).unwrap();
        assert_eq!(text_of(&c.request), expected, "{name}");
        assert_eq!((c.left_out, c.shortened), (0, 0), "{name}");
    }
}

#[test]
fn the_system_text_names_the_other_models_once() {
    let bodies = vec![user("q"), says(other(), "a"), user("q"), says(other(), "b"), user("q"), says(target(), "c"), user("r")];
    let with = compile(&talk(bodies), &model(100_000, true), &target(), "Be kind.", None).unwrap().request;
    assert!(with.system.starts_with("Be kind.\n\n") && with.system.matches("one/a").count() == 1 && !with.system.contains("two/b"), "{}", with.system);
    let without = compile(&talk(vec![user("q"), says(target(), "a"), user("r")]), &model(100_000, true), &target(), "Be kind.", None).unwrap().request;
    assert_eq!(without.system, "Be kind.");
}

#[test]
fn nothing_to_answer_is_an_error() {
    for bodies in [vec![], vec![user("q"), says(other(), "a")], vec![says(other(), "a")], vec![user("q"), Body::TurnEnded { outcome: TurnOutcome::Failed, detail: String::new() }]] {
        assert_eq!(compile(&talk(bodies), &model(100_000, true), &target(), "", None), Err(CompileError::NoQuestion));
    }
}

#[test]
fn what_goes_first_when_it_is_too_much() {
    let long = "line of output\n".repeat(400);
    let mut bodies = vec![user("The task: port the parser."), tool("read", Some(&long)), says(other(), "first")];
    for n in 0..20 {
        bodies.extend([user(&format!("question {n}")), says(other(), &format!("answer {n} {}", "words ".repeat(30)))]);
    }
    bodies.push(user("the last question"));
    let all = talk(bodies);
    let at = |window| compile(&all, &model(window, true), &target(), "", None).unwrap();

    let full = at(100_000);
    assert_eq!((full.left_out, full.shortened), (0, 0));
    let outputs = at(3_200);
    assert_eq!((outputs.left_out, outputs.shortened), (0, 1), "old tool output goes before any message");
    let text = text_of(&outputs.request);
    assert!(text.contains("characters left out") && text.contains("answer 0 "));
    let small = at(1_500);
    let text = text_of(&small.request);
    assert!(small.left_out > 0 && text.starts_with("user: The task: port the parser. + ["), "{text}");
    assert!(text.contains(&format!("[{} earlier messages", small.left_out)));
    assert!(!text.contains("answer 0 ") && text.contains("answer 19 ") && text.ends_with("the last question"));
}

/// A model with the answer that the providers' descriptions have.
fn large(window: u32) -> Model {
    Model { max_output: 32_000, ..model(window, true) }
}

#[test]
fn a_large_model_is_given_a_lean_request_and_never_less_than_a_smaller_one() {
    // About 10,000 tokens each.
    let output = "x".repeat(30_000);
    let at = |outputs: usize, texts: usize, window| {
        let mut bodies = vec![user("the task")];
        for n in 0..outputs.max(texts) {
            bodies.push(user(&format!("question {n}:")));
            if n < outputs {
                bodies.push(tool("read", Some(&output)));
            }
            bodies.push(says(other(), &if n < texts { "y".repeat(30_000) } else { "short".into() }));
        }
        bodies.push(user("the last question"));
        compile(&talk(bodies), &large(window), &target(), "", None).unwrap()
    };
    let fits = at(15, 0, 400_000);
    assert_eq!((fits.shortened, fits.request.estimate() <= LEAN), (0, true), "nothing is shorter than it has to be");
    let lean = at(30, 0, 400_000);
    assert!(lean.left_out == 0 && (15..=16).contains(&lean.shortened) && lean.request.estimate() <= LEAN, "{} {}", lean.left_out, lean.shortened);
    // What people and models wrote stays as long as the model takes it, also above the lean size.
    let words = at(5, 25, 400_000);
    assert!(words.left_out == 0 && words.shortened == 5 && words.request.estimate() > LEAN);
    let before = at(5, 25, 200_000);
    assert!(before.left_out > 0 && before.request.estimate() <= LEAN);
    // More than the largest size is never used.
    let most = at(0, 60, 1_000_000);
    assert!(most.left_out > 0 && most.request.estimate() <= large(400_000).input_budget());
    assert_eq!(most, at(0, 60, 400_000));
}

#[test]
fn the_lean_size_is_what_a_model_of_200000_took_before() {
    assert_eq!(large(200_000).input_budget(), LEAN);
}

#[test]
fn the_question_is_never_cut() {
    let all = talk(vec![user("old"), says(other(), "a"), user(&"क्षत्रिय ".repeat(500))]);
    match compile(&all, &model(2_000, true), &target(), "", None) {
        Err(CompileError::TooLong { needed, budget }) => assert!(needed > budget && budget == 1_500),
        r => panic!("{r:?}"),
    }
    let c = compile(&all, &model(8_000, true), &target(), "", None).unwrap();
    assert!(text_of(&c.request).ends_with(&"क्षत्रिय ".repeat(500)));
}

#[test]
fn compile_with_summary_counts_summary_inside_budget() {
    // 1. Small summary fits and is placed at the start of the request inside the budget.
    let all = talk(vec![user("earlier"), says(other(), "reply"), user("latest question")]);
    let small = compile_with_summary(&all, &model(2_000, true), &target(), "", None, Some("Short aim: ship cleanly.")).unwrap();
    assert!(small.request.estimate() <= 1_500);
    assert!(text_of(&small.request).contains("Short aim: ship cleanly."));

    // 2. Summary pushes the request over budget -> earlier exchange is trimmed so total stays <= budget.
    let medium_summary = "s".repeat(2_400); // ~800 tokens
    let trimmed = compile_with_summary(&all, &model(2_000, true), &target(), "", None, Some(&medium_summary)).unwrap();
    assert!(trimmed.request.estimate() <= 1_500, "compiled request {} exceeded budget 1500", trimmed.request.estimate());
    assert!(text_of(&trimmed.request).contains(&medium_summary));

    // 3. Summary + last question exceeding budget returns TooLong instead of overflowing silently.
    let huge_summary = "x".repeat(4_800); // ~1,600 tokens > 1,500 budget
    match compile_with_summary(&all, &model(2_000, true), &target(), "", None, Some(&huge_summary)) {
        Err(CompileError::TooLong { needed, budget }) => assert!(needed > budget && budget == 1_500),
        r => panic!("expected TooLong when summary exceeds budget, got {r:?}"),
    }
}

#[test]
fn a_shortened_text_has_whole_akshars_and_is_shorter() {
    use unicode_segmentation::UnicodeSegmentation;
    for text in ["क्षत्रिय ".repeat(300), "x".repeat(901), "👩‍👩‍👧".repeat(300), "हि".repeat(451)] {
        let whole: Vec<&str> = text.graphemes(true).collect();
        let short = shorten(&text).unwrap();
        assert!(short.chars().count() < text.chars().count());
        let (head, rest) = short.split_once("\n[… ").unwrap();
        let (gone, tail) = rest.split_once(" characters left out …]\n").unwrap();
        assert_eq!(head.chars().count() + gone.parse::<usize>().unwrap() + tail.chars().count(), text.chars().count());
        assert!(head.graphemes(true).eq(whole.iter().copied().take(head.graphemes(true).count())));
        assert!(tail.graphemes(true).eq(whole[whole.len() - tail.graphemes(true).count()..].iter().copied()));
    }
    assert_eq!(shorten(&"x".repeat(900)), None);
}

/// xorshift64* with a fixed start, so a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }

    fn text(&mut self, mark: &str) -> String {
        let word = ["word ", "शब्द ", "क्षत्रिय ", "x", "👍🏽 ", "\n"][self.roll(6)];
        let size = [1, 5, 40, 400][self.roll(4)];
        format!("{mark} {}", word.repeat(self.roll(size)))
    }
}

/// The rules of `specs/context.md`, for 3000 random conversations and models.
#[test]
fn the_rules_hold_for_any_conversation() {
    let (mut compiled, mut reduced, mut refused) = (0, 0, 0);
    for seed in 1..=3000u64 {
        let mut dice = Dice(seed);
        let mut bodies = Vec::new();
        for n in 0..dice.roll(40) {
            bodies.push(match dice.roll(8) {
                0..=2 => user(&dice.text(&format!("u{n}:"))),
                3..=4 => says([other(), target()][dice.roll(2)].clone(), &dice.text(&format!("a{n}:"))),
                5 => tool("read", Some(dice.text(&format!("o{n}:")).as_str())),
                6 => tool("run", None),
                _ => Body::TurnEnded { outcome: [TurnOutcome::Failed, TurnOutcome::Cancelled, TurnOutcome::Interrupted][dice.roll(3)], detail: "SECRET".into() },
            });
        }
        let question = dice.text("the question:");
        bodies.push(user(&question));
        let steps = dice.roll(6);
        bodies.extend((0..steps).map(|n| tool("step", Some(dice.text(&format!("s{n}:")).as_str()))));
        let all = talk(bodies);
        let m = model([700, 1_500, 6_000, 200_000][dice.roll(4)], dice.roll(2) == 0);
        let result = compile(&all, &m, &target(), "Be kind.", None);
        assert_eq!(result, compile(&all, &m, &target(), "Be kind.", None), "seed {seed}: always the same");
        let c = match result {
            Ok(c) => c,
            Err(CompileError::TooLong { needed, budget }) => {
                assert!(needed > budget, "seed {seed}");
                refused += 1;
                continue;
            }
            Err(e) => panic!("seed {seed}: {e}"),
        };
        compiled += 1;
        reduced += usize::from(c.left_out > 0);
        let r = &c.request;
        assert!(r.estimate() <= m.input_budget(), "seed {seed}: within the budget");
        for (i, message) in r.messages.iter().enumerate() {
            assert_eq!(message.role, [Role::User, Role::Assistant][i % 2], "seed {seed}: they take turns, the person first");
            assert!(!message.parts.is_empty());
        }
        assert_eq!(r.messages.last().unwrap().role, Role::User, "seed {seed}");
        let parts: Vec<&Part> = r.messages.iter().flat_map(|m| &m.parts).collect();
        assert!(parts.iter().any(|p| matches!(p, Part::Text(t) if *t == question)), "seed {seed}: the question word for word");
        for (i, part) in parts.iter().enumerate() {
            match part {
                Part::ToolCall { id, .. } => {
                    assert!(m.tools && matches!(parts.get(i + 1), Some(Part::ToolResult { id: r, .. }) if r == id), "seed {seed}: a call has its result");
                }
                Part::ToolResult { id, .. } => {
                    assert!(matches!(parts[i - 1], Part::ToolCall { id: c, .. } if c == id), "seed {seed}: a result has its call");
                }
                Part::Text(_) | Part::Image { .. } => {}
            }
        }
        let text = text_of(r);
        assert!(!text.contains("SECRET") && !text.contains("provider-own-id"), "seed {seed}");
        assert!(!text.contains("[I called the tool") && !text.contains("[Result of the tool"), "seed {seed}: non-tool text must never be imitable");
        let marks: Vec<i64> = all.iter().filter(|e| mark(e).is_some_and(|m| text.contains(&m))).map(|e| e.seq).collect();
        let places: Vec<usize> = all.iter().filter_map(mark).filter_map(|m| text.find(&m)).collect();
        assert!(places.is_sorted(), "seed {seed}: in the order of the conversation");
        let countable = all.iter().filter(|e| !matches!(e.body, Body::TurnEnded { .. })).count();
        let unmarked = text.matches("No result was written down.").count();
        assert_eq!(marks.len() + unmarked + c.left_out, countable, "seed {seed}: what is missing is counted");
        assert_eq!(c.left_out > 0, text.contains("were left out here"), "seed {seed}: and the model is told");
    }
    assert!(compiled > 1500 && reduced > 300 && refused > 50, "every case is met: {compiled} {reduced} {refused}");
}

#[test]
fn image_part_adds_modest_fixed_token_estimate() {
    let base = Request {
        model: target(),
        max_output: 100,
        system: String::new(),
        messages: vec![Message { role: Role::User, parts: vec![Part::Text("hi".into())] }],
        folder: None,
        may_change: false,
        connectors: false,
        tools: Vec::new(),
        write_policy: None,
    };
    let mut with_img = base.clone();
    with_img.messages[0].parts.push(Part::Image {
        name: "shot.png".into(),
        media_type: "image/png".into(),
        data_base64: "A".repeat(100_000),
    });
    assert_eq!(with_img.estimate() - base.estimate(), FRAME + IMAGE_TOKENS);
}

/// The unique beginning of an entry's text.
fn mark(e: &Entry) -> Option<String> {
    let text = match &e.body {
        Body::Message { text, .. } => text,
        Body::Tool { result: Some((_, output)), .. } => output,
        _ => return None,
    };
    Some(text[..=text.find(':').unwrap()].to_owned())
}
