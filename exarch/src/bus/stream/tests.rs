use super::*;
use crate::bus::seam::tests::founded;
use crate::provider::ProviderError;
use crate::record::{AgentId, Record};

/// What each push of `deltas` records, and then the close, as `lane:text`.
fn recorded(deltas: &[Delta<'_>]) -> Vec<Vec<String>> {
    let (_dir, scope, feed, run) = founded("stream");
    let emit = run.emitter(AgentId::new(0));
    emit.attach("root".into(), None, None, &scope.child())
        .unwrap();
    let drain = || {
        crate::bus::drain_records(feed.rx())
            .into_iter()
            .map(|record| match record {
                Record::Display(Display::Thinking { text }) => format!("think:{text}"),
                Record::Display(Display::Answer { text }) => format!("say:{text}"),
                record => panic!("no part of a stream: {record:?}"),
            })
            .collect()
    };
    let mut stream = Stream::default();
    let mut recorded = Vec::new();
    for delta in deltas {
        stream.push(&emit, *delta);
        recorded.push(drain());
    }
    stream.close(&emit);
    recorded.push(drain());
    recorded
}

/// Reasoning is recorded ahead of all the prose that follows it: its open line
/// waits for the first prose delta, and for the close where no prose comes.
#[test]
fn a_line_is_recorded_where_it_completes_and_a_lane_where_it_ends() {
    use Delta::{Say, Think};
    let cases: [(&[Delta<'_>], &[&[&str]]); 5] = [
        (
            &[Think("weighing\nthe cases"), Say("First.\n\nSecond.\ntail")],
            &[
                &["think:weighing\n"],
                &["think:the cases", "say:First.\n\nSecond.\n"],
                &["say:tail"],
            ],
        ),
        (&[Think("to the shell")], &[&[], &["think:to the shell"]]),
        (
            &[Say("```ral\nlet x = 1"), Say("\n```\n")],
            &[&["say:```ral\n"], &["say:let x = 1\n```\n"], &[]],
        ),
        (
            &[Say("\n\n"), Say("a word\n")],
            &[&[], &["say:\n\na word\n"], &[]],
        ),
        (
            &[Say("first\n\n"), Say("\n\n"), Say("second")],
            &[&["say:first\n\n"], &[], &[], &["say:\n\nsecond"]],
        ),
    ];
    for (deltas, expected) in cases {
        assert_eq!(recorded(deltas), expected);
    }
}

/// A retry seals the failed attempt's reasoning where it stands: the next
/// attempt's is a record of its own.
#[test]
fn a_retry_seals_the_failed_attempts_lanes() {
    let cause = ProviderError::stream_ended_without_end("fixture", "model");
    let deltas = [
        Delta::Think("first try"),
        Delta::Retry {
            cause: &cause,
            lost: None,
        },
        Delta::Think("second try"),
        Delta::Say("answer"),
    ];
    let recorded = recorded(&deltas).concat();
    assert_eq!(
        recorded,
        ["think:first try", "think:second try", "say:answer"]
    );
}
