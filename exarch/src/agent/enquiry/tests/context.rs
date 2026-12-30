//! The context family.

use super::later;
use super::*;
use crate::agent::gauge::judge::{Nudge, Reading};
use crate::agent::nudge::ask_for_gists;
use crate::agent::testkit::{close_exchange, human_child, scripted, set_provider};
use crate::agent::{Agent, Prompt};
use crate::enquiry::{ContextRequest, Gists, Grep, GrepScope};
use crate::record::{
    Entry, GrepHits, Hit, LocalTranscript, NodeKind, RecordedGist, Span, TranscriptTurn,
};
use crate::shell_eval::builtins::harness::HARNESS_BUILTINS;
use genai::chat::{ChatMessage, ContentPart};
use regex::Regex;

fn span(from: u64, to: u64) -> Span {
    Span::new(from, to).expect("first turn first")
}

fn gist(list: &[(u64, u64, &str)]) -> Request {
    let list = list.iter().map(|&(from, to, text)| RecordedGist {
        span: span(from, to),
        text: text.into(),
        by: crate::record::Author::Agent,
    });
    let list = NonEmpty::collect(list).expect("a list of gists");
    Request::Context(ContextRequest::Gist(Gists(list)))
}

fn entries(answer: Result<FOValue, Error>) -> Vec<Entry> {
    Vec::decode(&answer.expect("an answer")).expect("rows")
}

fn drawn(rows: &[Entry]) -> Vec<(u64, u64, NodeKind)> {
    let row = |row: &Entry| (row.span.from(), row.span.to(), row.kind);
    rows.iter().map(row).collect()
}

/// `n` closed exchanges: turns `1..=2n`.
fn exchanges(log: &mut AgentLog, n: u64) {
    for k in 1..=n {
        log.append_user(format!("prompt {k}"), Voice::Human)
            .expect("a prompt");
        log.append_assistant(ChatMessage::assistant(format!("reply {k}")), None, None)
            .expect("a reply");
    }
}

#[test]
fn a_refused_list_changes_nothing_and_names_every_fault_with_its_cure() {
    with_enquiries(|enquiries, _| {
        exchanges(&mut enquiries.body.log, 15);
        enquiries.ask(gist(&[(3, 6, "kept")])).expect("a gist");
        enquiries
            .body
            .log
            .append_user("work".into(), Voice::Human)
            .expect("the turn being written");
        let list = Request::Context(ContextRequest::List);
        let before = entries(enquiries.ask(list));
        let dir = enquiries.fleet.launch.run_dir().clone();
        let log = dir.read(crate::record::RECORD).unwrap();

        let error = enquiries
            .ask(gist(&[
                (1, 30, "all"),
                (1, 2, "a"),
                (1, 2, "b"),
                (1, 4, "left"),
                (5, 8, "right"),
                (99, 99, "none"),
                (31, 31, "now"),
            ]))
            .unwrap_err();
        assert_eq!(
            error.describe(),
            "exarch: context: Turn 31 is the one you are writing. End the stretch before it.\n\
             There is no turn 99. Name turns that `list and `open show.\n\
             1–2 is listed twice. List it once.\n\
             1–4 cuts the gist 3–6. Cover it whole (1–6) or stop before it (1–2).\n\
             5–8 cuts the gist 3–6. Cover it whole (3–8) or start after it (7–8).\n\
             1–30 would open into 26 things; the limit is 20. Add gists for its parts to \
             this list, such as [from: 1, to: 17, …], [from: 18, to: 30, …]."
        );
        let line = one_appended_line(&dir, &log);
        assert!(matches!(
            line.as_slice(),
            [Record::Display(ViewEvent::HarnessCall {
                outcome: Err(_),
                ..
            })]
        ));
        let list = Request::Context(ContextRequest::List);
        assert_eq!(entries(enquiries.ask(list)), before);
        let audit = enquiries.audit().expect("the list was given");
        assert!(
            audit.starts_with("audit: this call had already given gists over 'turns 3–6, 2")
                && audit.ends_with(" UTC'; that work stands; do not repeat it.\n"),
            "{audit}"
        );
    });
}

#[test]
fn open_goes_one_level_at_a_time_and_read_gives_the_turns_as_they_were() {
    with_enquiries(|enquiries, _| {
        exchanges(&mut enquiries.body.log, 12);
        let list = [(1, 24, "all"), (1, 12, "first"), (13, 24, "second")];
        enquiries.ask(gist(&list)).expect("a gist");
        let open = |enquiries: &mut Dispatch<'_>, from, to| {
            let of = Request::Context(ContextRequest::Open(span(from, to)));
            drawn(&entries(enquiries.ask(of)))
        };
        let waits = NodeKind::Waits;
        assert_eq!(
            drawn(&entries(
                enquiries.ask(Request::Context(ContextRequest::List))
            )),
            [(1, 24, waits)]
        );
        assert_eq!(open(enquiries, 1, 24), [(1, 12, waits), (13, 24, waits)]);
        let turns = open(enquiries, 1, 12);
        assert_eq!(turns.len(), 12);
        assert_eq!(
            turns[..2],
            [(1, 1, NodeKind::Person), (2, 2, NodeKind::Own)]
        );
        let none = Request::Context(ContextRequest::Open(span(3, 4)));
        assert_eq!(
            enquiries.ask(none).unwrap_err().describe(),
            "exarch: context: there is no gist over turns 3–4"
        );

        let read = |enquiries: &mut Dispatch<'_>, of| {
            enquiries.ask(Request::Context(ContextRequest::Read(of)))
        };
        let before = read(enquiries, span(1, 2)).expect("a read");
        let turns: Vec<TranscriptTurn> = Vec::decode(&before).expect("turns");
        assert_eq!(turns.len(), 2);
        enquiries.body.log.fold(0, None).expect("a fold");
        assert_eq!(read(enquiries, span(1, 2)).expect("a read"), before);
        assert_eq!(
            read(enquiries, span(1, 21)).unwrap_err().describe(),
            "exarch: context: `read gives at most 20 turns, and this stretch holds 21; \
             read a shorter one"
        );
    });
}

#[test]
fn grep_finds_a_word_in_text_program_result_and_gist_newest_first() {
    let mut session = Agent::for_test("system").unwrap();
    exchange(&mut session, "look for zyzzy", &["echo zyzzy"]);
    let owner = session.address().clone().as_owner();
    let fleet = Arc::clone(&session.fleet);
    let exchange = ral_core::process::SessionScope::default();
    let mut enquiries = Dispatch::new(&mut session.body, &owner, &fleet, &exchange, later(), false);
    enquiries
        .ask(gist(&[(1, 3, "zyzzy all"), (1, 2, "zyzzy first")]))
        .expect("a gist");
    let grep = Request::Context(ContextRequest::Grep(Grep {
        pattern: Regex::new("zyz+y").unwrap(),
        scope: GrepScope::All,
    }));
    let found = GrepHits::decode(&enquiries.ask(grep).expect("a search")).expect("hits");
    let at = |hit: &Hit| (hit.span, hit.kind, hit.under);
    let mut hits: Vec<_> = found.hits.iter().map(at).collect();
    // The program and its result are two lines of one turn.
    hits.dedup();
    let waits = NodeKind::Waits;
    assert_eq!(
        hits,
        [
            (span(1, 3), waits, None),
            (span(1, 2), waits, Some(span(1, 3))),
            (span(2, 2), NodeKind::Own, Some(span(1, 2))),
            (span(1, 1), NodeKind::Person, Some(span(1, 2))),
        ]
    );
    assert_eq!(found.total.0, 5, "a line each: {found:?}");
}

/// One exchange whose calls are `programs`, then a closing reply; what they
/// answered.
fn exchange(session: &mut Agent, prompt: &str, programs: &[&str]) -> Vec<String> {
    exchange_in(session, None, prompt, programs)
}

/// [`exchange`] under a window of `window` tokens, where one is given.
fn exchange_in(
    session: &mut Agent,
    window: Option<u64>,
    prompt: &str,
    programs: &[&str],
) -> Vec<String> {
    let script = programs
        .iter()
        .enumerate()
        .fold(Script::new(), |script, (i, p)| {
            script.then(Reply::tool_calls(vec![ral_call(&format!("c{i}"), p)]))
        });
    set_provider(
        session,
        scripted("test-model", script.then(Reply::text("done"))),
    );
    if let Some(window) = window {
        session
            .mailbox
            .narrow_window("test-model", window)
            .expect("a window");
    }
    let scope = session.mailbox.home().child();
    session
        .deliberate_with_prompt(&scope, Prompt::human(prompt.into()))
        .expect("an exchange");
    let messages = session.rendered_messages();
    let answers = messages.iter().flat_map(|message| message.content.iter());
    let answers: Vec<_> = answers
        .filter_map(|part| match part {
            ContentPart::ToolResponse(response) => Some(response.content.clone()),
            _ => None,
        })
        .collect();
    answers[answers.len() - programs.len()..].to_vec()
}

fn sent(session: &Agent) -> Vec<String> {
    let line = |message| serde_json::to_string(&message).expect("a message serialises");
    session.rendered_messages().into_iter().map(line).collect()
}

fn gives_in_passing(session: &mut Agent) {
    let before = sent(session);
    let call = "exarch-context `gist $[[[from: 1, to: 2, text: 'passing']]]";
    exchange(session, "carry on", &[call]);
    assert_eq!(sent(session)[..before.len()], before[..]);
    let [waiting] = &exchange(session, "look", &["exarch-context `list"])[..] else {
        panic!("one call")
    };
    assert!(waiting.contains("`waits"), "{waiting}");
    assert_eq!(sent(session)[..before.len()], before[..]);
    session.body.log.fold(0, None).expect("a fold");
    let [shown] = &exchange(session, "look", &["exarch-context `list"])[..] else {
        panic!("one call")
    };
    assert!(
        shown.contains("`gist") && !shown.contains("`waits"),
        "{shown}"
    );
}

#[test]
fn a_gist_given_in_passing_leaves_the_requests_beginning_as_it_was() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "one", "two");
    let mut child =
        human_child(&mut session, Memory::Mnemon, Some("branch".into())).expect("a child");
    gives_in_passing(&mut session);
    gives_in_passing(&mut child);
}

#[test]
fn the_answer_to_gist_tells_the_tokens_and_what_is_still_whole() {
    for (window, missed) in [(1_000_000, false), (64_000, true)] {
        let mut session = Agent::for_test("system").unwrap();
        close_exchange(&mut session, &"x".repeat(40_000), "read");
        close_exchange(&mut session, &"y".repeat(60_000), "read");
        let call = "exarch-context `gist $[[[from: 1, to: 2, text: 'the x']]]";
        let [answer] = &exchange_in(&mut session, Some(window), "gist it", &[call])[..] else {
            panic!("one call")
        };
        let told = "1 gist taken.\nOnce all your gists are shown, your context goes from 25K to \
                    about 15K tokens.";
        assert!(answer.contains(told), "{answer}");
        let target = "The aim is 12K; the largest stretch still whole is turns 3–5, 15K.";
        assert_eq!(answer.contains(target), missed, "{answer}");
    }
}

#[test]
fn every_gist_exarch_prints_is_taken_once_its_gaps_are_filled() {
    let log = AgentLog::for_test(crate::record::AgentId::new(0), "test").expect("session log");
    let reading = Reading {
        window: 200_000,
        used: 170_000,
        bytes: 0,
        after_fold: 170_000,
        tools: true,
    };
    let nudges = [true, false].map(|first| {
        let nudge = Nudge {
            forced: false,
            first,
        };
        match ask_for_gists(nudge, reading, None, &log).first {
            LocalTranscript::Notice { text } => text,
            other => panic!("not a notice: {other:?}"),
        }
    });
    let help = HARNESS_BUILTINS
        .iter()
        .find(|entry| entry.decl.name == "exarch-context")
        .expect("the context family");
    let context = include_str!("../../../../data/context.md");
    let texts = [&nudges[0], &nudges[1], context, help.decl.doc].join("\n");
    // Indented blocks, and spans between double backticks.
    let printed = r"(?ms)^    exarch-context `gist .*?^    \]+$|`` exarch-context `gist .*? ``";
    let commands: Vec<_> = (Regex::new(printed).unwrap().find_iter(&texts))
        .map(|found| found.as_str().trim_matches(['`', ' ']))
        .collect();
    assert_eq!(commands.len(), 5, "{commands:#?}");
    // The first example's stretch needs parts for what its own leave over.
    let rest: String = [126, 146, 166, 186, 206]
        .map(|from| format!("[from: {from}, to: {}, text: 'x'],\n", (from + 19).min(230)))
        .concat();
    for command in commands {
        let command = command
            .replace("  …\n", &rest)
            .replace("from: …, to: …", "from: 1, to: 2")
            .replace(", …]]", "]]");
        let mut session = Agent::for_test("system").unwrap();
        for _ in 0..125 {
            close_exchange(&mut session, "ask", "answer");
        }
        let [answer] = &exchange(&mut session, "go", &[&command])[..] else {
            panic!("one call")
        };
        assert!(answer.contains(" taken."), "{command}\n{answer}");
    }
}
