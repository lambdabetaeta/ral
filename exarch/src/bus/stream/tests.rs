use super::*;
use crate::bus::{FleetBus, Run};
use crate::provider::{ProviderError, Selected};
use crate::record::{AgentId, Decision, Record, Started};
use ral_core::own::{OwnDir, TestDir};
use ral_core::process::SessionScope;
use ral_core::protocol::RecordedGrants;

/// The emitter over a log in a directory of its own, which comes back with it
/// and must be held: dropping it deletes the log.
fn emitter() -> (TestDir, Emitter, FleetBus) {
    let dir = OwnDir::for_test("stream").expect("a test directory");
    let scope = SessionScope::default();
    let (publisher, feed) = FleetBus::session();
    let (run, _) = Run::found(
        &dir,
        &scope,
        publisher,
        Decision::Found {
            started: Started {
                name: "root".into(),
                selected: Selected::for_test("model"),
                grants: RecordedGrants::default(),
            },
            resumable: false,
            system: String::new(),
        },
    )
    .expect("temp record log");
    let emit = run.emitter(AgentId::new(0));
    emit.attach("root".into(), None, None, &scope.child())
        .unwrap();
    (dir, emit, feed)
}

fn drain_display(feed: &FleetBus) -> Vec<Display> {
    crate::bus::drain_records(feed.rx())
        .into_iter()
        .filter_map(|rec| match rec {
            Record::Display(d) => Some(d),
            Record::Transcript(_) | Record::Control(_) | Record::Forensic(_) => None,
        })
        .collect()
}

/// Reasoning precedes the answer inside a step, so its records precede
/// every one of the answer's: the run flushes at the first prose delta,
/// not at the step's end, which would strand it between the lines the
/// chopper had already recorded and the tail it had not.
#[test]
fn a_reasoning_run_records_ahead_of_all_the_prose_that_follows_it() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    stream.push(&emit, Delta::Think("weighing the cases\n"));
    stream.push(&emit, Delta::Say("First paragraph.\n\n"));
    stream.push(&emit, Delta::Say("Second paragraph.\n\ntail"));
    stream.close(&emit);

    let records = drain_display(&feed);
    match records.as_slice() {
        [Display::Thinking { text }, rest @ ..] => {
            assert_eq!(text, "weighing the cases\n");
            assert!(
                rest.iter().all(|c| matches!(c, Display::Answer { .. })),
                "nothing but prose follows the run: {rest:?}"
            );
        }
        other => panic!("expected the reasoning run first, got {other:?}"),
    }
}

/// A retry seals the failed attempt's reasoning where it stands: the new
/// attempt's reasoning is a separate record, never a continuation of it.
#[test]
fn a_retry_seals_the_failed_attempts_lanes() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    let cause = ProviderError::Transient {
        cause: crate::failure::RetryableProviderCause::Service(crate::failure::ServiceFailure {
            service: "fixture".into(),
            operation: crate::failure::ServiceOperation::Chat,
            context: Vec::new(),
            cause: Box::new(crate::failure::ServiceCause::StreamTimeout(
                crate::failure::StreamTimeoutKind::Read,
            )),
        }),
        attempts: 1,
    };
    stream.push(&emit, Delta::Think("first try"));
    stream.push(
        &emit,
        Delta::Retry {
            cause: &cause,
            lost: None,
        },
    );
    stream.push(&emit, Delta::Think("second try"));
    stream.push(&emit, Delta::Say("answer"));
    stream.close(&emit);

    match drain_display(&feed).as_slice() {
        [
            Display::Thinking { text: first },
            Display::Thinking { text: second },
            Display::Answer { .. },
        ] => {
            assert_eq!(first, "first try");
            assert_eq!(second, "second try");
        }
        other => panic!("expected two thinking records then the answer, got {other:?}"),
    }
}

/// A step that reasons and then calls a tool without a word has no prose
/// seam to flush at, so the boundary flushes it.
#[test]
fn a_wordless_step_seals_its_reasoning_at_the_boundary() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    stream.push(&emit, Delta::Think("straight to the shell\n"));
    stream.close(&emit);

    match drain_display(&feed).as_slice() {
        [Display::Thinking { text }] => assert_eq!(text, "straight to the shell\n"),
        other => panic!("expected the run alone, got {other:?}"),
    }
}

/// The records reassemble the stream exactly: a reader's block is every
/// record of the lane joined, so nothing may be dropped or duplicated
/// between two of them.
#[test]
fn the_records_reassemble_the_whole_stream() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    let deltas = ["first\n\n", "\n\n", "second\n\n", "tail"];
    for delta in deltas {
        stream.push(&emit, Delta::Say(delta));
    }
    stream.close(&emit);

    let recorded: String = drain_display(&feed)
        .into_iter()
        .map(|d| {
            if let Display::Answer { text } = d {
                text
            } else {
                panic!("expected only answer records, got {d:?}")
            }
        })
        .collect();
    assert_eq!(recorded, deltas.concat());
}

/// The cut is the last newline and nothing more: a line records the
/// moment it completes, and the text still short of one waits.  A fence
/// needs no special case, since the block a reader sees joins the records
/// back together.
#[test]
fn a_line_records_where_it_completes_and_the_open_line_waits() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    stream.push(&emit, Delta::Say("```ral\nlet x = 1"));
    match drain_display(&feed).as_slice() {
        [Display::Answer { text }] => assert_eq!(text, "```ral\n"),
        other => panic!("expected the completed line alone, got {other:?}"),
    }

    stream.push(&emit, Delta::Say("\n```\n"));
    stream.close(&emit);
    match drain_display(&feed).as_slice() {
        [Display::Answer { text }] => assert_eq!(text, "let x = 1\n```\n"),
        other => panic!("expected both lines in one record, got {other:?}"),
    }
}

/// Whitespace alone opens no block: it waits for the words after it, so a
/// reader never meets a block holding nothing.
#[test]
fn whitespace_alone_waits_for_the_words_after_it() {
    let (_dir, emit, feed) = emitter();
    let mut stream = Stream::default();
    stream.push(&emit, Delta::Say("\n\n"));
    assert!(
        drain_display(&feed).is_empty(),
        "blank lines alone are not worth a block"
    );

    stream.push(&emit, Delta::Say("a word\n"));
    match drain_display(&feed).as_slice() {
        [Display::Answer { text }] => assert_eq!(text, "\n\na word\n"),
        other => panic!("expected the blank lines to ride along, got {other:?}"),
    }
}
