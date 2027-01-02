//! The stored shapes: one line of each kind of the log, and one word of each
//! kind, held against what is written today.

use super::{
    ExarchateInfo, FromWindow, Greeting, NumberedAction, Past, Rejoin, SHAPE, Session, ToWindow,
    send,
};
use crate::agent_directory::{LiveUpdate, TextUpdate, UserAction, Vitals};
use crate::card::{Card, Mark};
use crate::provider::allowance::{Allowance, BudgetKind, BudgetReset, Consumption, Scope};
use crate::provider::listing::ModelsState;
use crate::provider::models::ProviderEndpoint;
use crate::provider::{PickByName, Tuning, UpstreamList};
use crate::record::{
    AgentCommand, AgentId, AgentState, Audience, Authored, BirthKind, Cursor, Decision,
    FolderChange, Forensic, JobId, Line, LocalControl, LocalRow, LocalTranscript, PostId,
    PostingId, Resumed, SideRow, Survivors, Token, ViewEvent, commit_line, sample_lines,
};
use crate::window::{AccountModels, Answer, Page, Posting, Posts, Question};
use jiff::Timestamp;
use ral_core::data::FOValue;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The names of a type's variants, and a value's. A new variant does not
/// compile until it is named here, and then fails until it has a sample.
macro_rules! kinds {
    ($($name:ident: $ty:ident { $($variant:ident),* $(,)? })*) => {$(
        fn $name(value: &$ty) -> (&'static str, &'static [&'static str]) {
            let name = match value {
                $($ty::$variant { .. } => stringify!($variant),)*
            };
            (name, &[$(stringify!($variant)),*])
        }
    )*};
}

kinds! {
    born: BirthKind { Helper, Listener, New, Branch }
    decision: Decision {
        Start, Birth, Post, Pay, Close, Dismiss, Clear, Rebind, Fire, Stage, Open,
    }
    control: LocalControl {
        JobOpened, JobSettled, Stopped, Posted, Taken, Withdrawn, Scheduled, Unscheduled, ModelChanged,
        Pinned, Proposed, Briefed, WindowNarrowed, EngineMade, Sandboxed, Asked,
    }
    transcript: LocalTranscript {
        System, UserPrompt, Steering, Notice, Briefed, AssistantMessage, ToolDispatched, ToolResult,
        Looked, Attached, Gisted, Folded, Rewound,
    }
    display: ViewEvent {
        Thinking, ToolCall, HarnessCall, Skill, Verdict, SubagentDone, Observation, Change,
        Card, Done, Readout,
    }
    forensic: Forensic {
        EngineDisconnected, EngineReplacing, TeardownFailed, TurnStarted, UsageDelta, Cancelled,
        Error, Nudge, ProviderError, Retried, SystemNote, Reap, Prune,
    }
    from_window_kind: FromWindow { Hello, NumberedAction, Sync, Accounts, Ask, Quit }
    question: Question { Models, Upstreams, Limits, Board }
    asking: UserAction { Post, Command, Recall, Stop, Dismiss, Answer }
    command: AgentCommand { New, Branch, Context, Status, Clear, Rewind, Folder, Model }
    to_window_kind: ToWindow {
        Greeting, Refused, LiveUpdate, Certified, Declined, Answer, Trouble, Beat, Ended,
    }
    answer: Answer { Models, Upstreams, Limits, Board }
}

/// The kind of a log line, as its type and variant, with that type's variants.
fn line_kind(line: &Line) -> Kind {
    match line {
        Line::Decision(it) => ("decision", decision(it)),
        Line::Local { rows, .. } => match &rows.first {
            LocalRow::Control(it) => ("control", control(it)),
            LocalRow::Authored(Authored::Transcript(it)) => ("transcript", transcript(it)),
            LocalRow::Authored(Authored::Side(SideRow::Display(it))) => ("display", display(it)),
            LocalRow::Authored(Authored::Side(SideRow::Forensic(it))) => ("forensic", forensic(it)),
        },
    }
}

type Kind = (&'static str, (&'static str, &'static [&'static str]));

/// That every kind of every type among `samples` has one.
fn all_sampled<T>(samples: &[T], kind: impl Fn(&T) -> Kind) {
    let kinds: Vec<_> = samples.iter().map(kind).collect();
    let seen: BTreeSet<_> = kinds.iter().map(|&(ty, (name, _))| (ty, name)).collect();
    for (ty, (_, names)) in kinds {
        for &name in names {
            assert!(seen.contains(&(ty, name)), "no sample of {ty} {name}");
        }
    }
}

/// The kind of a birth, since each has its own shape.
fn birth_kind(line: &Line) -> Option<Kind> {
    match line {
        Line::Decision(Decision::Birth(birth)) => Some(("birth", born(&birth.kind))),
        Line::Decision(_) | Line::Local { .. } => None,
    }
}

/// The first sample of each kind of line, and of each kind of birth.
fn lines() -> Vec<Line> {
    let samples = sample_lines();
    all_sampled(&samples, line_kind);
    let births: Vec<_> = samples.iter().filter_map(birth_kind).collect();
    all_sampled(&births, |&kind| kind);
    let mut seen = BTreeSet::new();
    samples
        .into_iter()
        .filter(|line| {
            let (ty, (name, _)) = line_kind(line);
            seen.insert((ty, name, birth_kind(line).map(|(_, (kind, _))| kind)))
        })
        .collect()
}

fn token() -> Token {
    "c".repeat(Token::LEN).parse().unwrap()
}

fn from_window() -> Vec<FromWindow> {
    let named = PickByName {
        account: "openrouter".into(),
        model: "m".into(),
        via: Some(UpstreamList::parse("upstream").unwrap()),
        tuning: Tuning::initial(),
    };
    // Not from a file, so that no encoder is in the sample.
    let message =
        r#"{"text":"hi","pictures":[{"format":"png","width":32,"height":32,"data":"AA=="}]}"#;
    let actions = [
        UserAction::Post(serde_json::from_str(message).unwrap()),
        UserAction::Command(AgentCommand::New { name: None }),
        UserAction::Command(AgentCommand::Branch {
            name: Some("side".into()),
        }),
        UserAction::Command(AgentCommand::Rewind(3)),
        UserAction::Command(AgentCommand::Model(named)),
        UserAction::Recall,
        UserAction::Stop(Some(JobId::from(2))),
        UserAction::Stop(None),
        UserAction::Dismiss,
        UserAction::Answer { line: 4, yes: true },
    ];
    let reads =
        [AgentCommand::Context, AgentCommand::Status { window: None }].map(UserAction::Command);
    let clear = UserAction::Command(AgentCommand::Clear);
    let changes = [
        FolderChange::Share {
            folder: "/w".into(),
            read_only: true,
        },
        FolderChange::Withdraw {
            folder: 0,
            survivors: Survivors::Stop,
        },
    ]
    .map(|change| UserAction::Command(AgentCommand::Folder(change)));
    let actions = actions.into_iter().chain(reads).chain([clear]);
    let actions: Vec<_> = actions.chain(changes).collect();
    all_sampled(&actions, |action| ("asking", asking(action)));
    let commands: Vec<_> = (actions.iter())
        .filter_map(|action| match action {
            UserAction::Command(sent) => Some(sent),
            _ => None,
        })
        .collect();
    all_sampled(&commands, |sent| ("command", command(sent)));
    let past = [
        Past::Prefix {
            bytes: 2,
            sum: [1; 32],
        },
        Past::Rejoin(Rejoin {
            sent: 1,
            read_to: 2,
            troubles: 1,
        }),
    ];
    let hello = |past| FromWindow::Hello {
        shape: SHAPE,
        window: token(),
        past: Some(past),
    };
    let mut from_window: Vec<_> = past.into_iter().map(hello).collect();
    from_window.extend([
        FromWindow::Sync(4),
        FromWindow::Accounts {
            gone: Some("openai".into()),
        },
        FromWindow::Quit {},
    ]);
    let board = |of, page| Question::Board { of, page };
    let questions = [
        Question::Models,
        Question::Upstreams {
            account: "openrouter".into(),
            model: "m".into(),
        },
        Question::Limits,
        board(Posts::All, Page::Before(None)),
        board(
            Posts::Tag("parser".into()),
            Page::Before(Some(PostingId(2))),
        ),
        board(Posts::By(AgentId::new(0)), Page::After(PostingId(1))),
        board(Posts::Thread(PostingId(1)), Page::Before(None)),
    ];
    all_sampled(&questions, |asked| ("question", question(asked)));
    from_window.extend(questions.map(|question| FromWindow::Ask {
        number: 1,
        question,
    }));
    from_window.extend(actions.into_iter().map(|action| {
        FromWindow::NumberedAction(NumberedAction {
            number: 1,
            agent: AgentId::new(0),
            action,
        })
    }));
    all_sampled(&from_window, |word| ("up", from_window_kind(word)));
    from_window
}

fn to_window() -> Vec<ToWindow> {
    let states = [
        ModelsState::Loading,
        ModelsState::Loaded(vec!["m".into()]),
        ModelsState::Failed("why".into()),
    ];
    let models = states.map(|models| AccountModels {
        id: "openrouter".into(),
        label: "openrouter".into(),
        routes: true,
        models,
    });
    let endpoint = ProviderEndpoint {
        provider_name: "Up".into(),
        tag: "up/fp8".into(),
        context_length: Some(1),
        quantization: Some("fp8".into()),
    };
    let upstreams = |found| Answer::Upstreams {
        model: "m".into(),
        found,
    };
    let allowances = [
        Allowance {
            scope: Scope::Window(Some(Duration::from_hours(5))),
            used: Consumption::Fraction(0.5),
            resets_at: Some(Timestamp::UNIX_EPOCH),
        },
        Allowance {
            scope: Scope::Budget {
                kind: BudgetKind::Other,
                reset: Some(BudgetReset::Daily),
            },
            used: Consumption::Spent {
                cents: 1,
                cap: Some(2),
            },
            resets_at: None,
        },
    ];
    let posting = Posting {
        id: PostingId(2),
        at_ms: 1,
        author: AgentId::new(0),
        name: "a".into(),
        audience: Audience::Private,
        answers: Some((PostId::at(1), Some(PostingId(1)))),
        mentions: BTreeMap::from([("b".into(), AgentId::new(1))]),
        themes: BTreeSet::from(["parser".into()]),
        text: "@b see #parser".into(),
        value: Some(FOValue::Unit),
    };
    let answers = [
        Answer::Models(models.into()),
        upstreams(Ok(vec![endpoint])),
        upstreams(Err("why".into())),
        Answer::Limits(vec![
            ("openrouter".into(), Ok(allowances.into())),
            ("codex".into(), Err("why".into())),
        ]),
        Answer::Board(Ok(vec![posting])),
        Answer::Board(Err("why".into())),
    ];
    all_sampled(&answers, |said| ("answer", answer(said)));
    let mut to_window = vec![
        ToWindow::Greeting(Greeting {
            shape: SHAPE,
            now: 2,
            run_info: ExarchateInfo {
                folder: "/w".into(),
                run: "/r".into(),
                card: Card(vec![Mark::heading("card")]),
                resumed: BTreeMap::from([(AgentId::new(0), Resumed { turn: 1, bytes: 2 })]),
                alone: Some("why".into()),
                told: vec!["why".into()],
            },
            session: Some(Session {
                model: "m".into(),
                state: AgentState::Ready,
                since: 1,
            }),
            written: Cursor { commit: 1, end: 2 },
            certified: 1,
            open: BTreeSet::from([AgentId::new(0)]),
            troubles: 1,
            agreed: true,
        }),
        ToWindow::Refused("why".into()),
        ToWindow::LiveUpdate(LiveUpdate {
            agent: AgentId::new(0),
            answer: TextUpdate {
                keep: 1,
                add: "a".into(),
            },
            thought: TextUpdate {
                keep: 0,
                add: String::new(),
            },
            vitals: Vitals {
                state: AgentState::WaitingOnAgents,
                since: 1,
                streamed: 2,
                silent: Some(3),
                fault: Some("full".into()),
                gone: Some(vec!["why".into()]),
            },
        }),
        ToWindow::Certified(1),
        ToWindow::Declined {
            action: 1,
            why: "over".into(),
        },
        ToWindow::Trouble("trouble".into()),
        ToWindow::Beat {},
        ToWindow::Ended {},
    ];
    to_window.extend(answers.map(|answer| ToWindow::Answer { number: 1, answer }));
    all_sampled(&to_window, |word| ("down", to_window_kind(word)));
    to_window
}

fn today() -> Vec<u8> {
    let mut stored = Vec::new();
    for line in lines() {
        stored.extend(commit_line(&line));
        stored.push(b'\n');
    }
    for word in from_window() {
        send(&mut stored, &word).unwrap();
    }
    for word in to_window() {
        send(&mut stored, &word).unwrap();
    }
    stored
}

#[cfg_attr(windows, ignore = "the log keeps a path as its own system spells it")]
#[test]
fn a_shape_changes_only_with_its_number() {
    let name = format!("src/window/messages/shape-{SHAPE}.jsonl");
    let stored = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&name);
    let today = today();
    let start = format!("\"start_{SHAPE}\"");
    assert!(
        String::from_utf8_lossy(&today).contains(&start),
        "an older log is refused by its first line, so that is to say {start}"
    );
    if std::fs::read(&stored).is_ok_and(|then| then == today) {
        return;
    }
    let fresh = std::env::temp_dir().join(format!("shape-{SHAPE}.jsonl"));
    std::fs::write(&fresh, &today).unwrap();
    panic!(
        "what exarch writes is not what {name} holds. If a line of the log or a word changed \
         shape, raise SHAPE in window/messages.rs and store {} under the new number; if only a \
         sample changed, store it over {name}",
        fresh.display()
    );
}
