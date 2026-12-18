//! The sentence is the product here: one sentence, a start told apart from a
//! death, and both things a debugger needs.

use super::EngineLost;
use ral_core::carrier::Severed;
use ral_core::own::{OwnDir, TestDir};

fn closed() -> Severed {
    Severed::Closed(ral_core::fact::ConnectionClosed::Eof(
        ral_core::fact::ProtocolPeer::Engine,
    ))
}

/// A run directory of this test's own, deleted with the guard.
fn run_dir() -> TestDir {
    OwnDir::for_test("engine-lost").expect("a run directory")
}

/// Starting, replacing, and terminal death must all read distinctly, and
/// replacing must stay neutral rather than declaring the conversation over.
#[test]
fn a_start_failure_a_replacement_and_a_death_read_differently() {
    let dir = run_dir();
    let starting = EngineLost::starting(&closed(), &dir).to_string();
    let replacing = EngineLost::replacing(&closed(), &dir).to_string();
    let running = EngineLost::running(&closed(), &dir).to_string();
    assert_ne!(starting, replacing);
    assert_ne!(replacing, running);
    assert_ne!(starting, running);
    assert!(!replacing.contains("cannot go on"), "{replacing}");
    assert_eq!(replacing.lines().count(), 1, "{replacing}");
}

/// A user's line carries somewhere to go and nothing else: no code and no
/// transport's restatement.
#[test]
fn the_sentence_carries_a_path_and_nothing_else() {
    let root = run_dir();
    let dir = root
        .make_dir("2026-09-16-170235-26184")
        .expect("a run directory");
    let shown = EngineLost::starting(&closed(), &dir).to_string();
    assert!(shown.contains("2026-09-16-170235-26184"), "{shown}");
    assert!(
        !shown.contains("engine-closed"),
        "a code is for the log, not the window: {shown}"
    );
    assert!(
        !shown.contains("the engine closed the connection"),
        "the transport's own restatement is what this replaced: {shown}"
    );
    assert_eq!(
        shown.lines().count(),
        1,
        "what the user is shown is one line: {shown}"
    );
}

/// What goes into a record keeps the engine's own account of itself; what
/// goes into a window does not.  The split is the whole design.
#[test]
fn the_logged_form_keeps_what_the_sentence_drops() {
    let refused = ral_core::error::Error::new(ral_core::fact::Reason::Protocol(Box::new(
        ral_core::fact::ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_hint("upgrade the engine");
    let lost = EngineLost::running(
        &Severed::Refused(ral_core::protocol::WireError::of(&refused)),
        &run_dir(),
    );
    let logged = lost.logged();
    assert!(logged.starts_with(&lost.to_string()), "{logged}");
    assert!(
        logged.contains(refused.describe().as_ref()),
        "the engine's own refusal is worth keeping somewhere: {logged}"
    );
    assert!(logged.contains("hint: upgrade the engine"), "{logged}");
    assert!(
        logged.contains("engine-refused") && !lost.to_string().contains("engine-refused"),
        "the code left the window for the record, not the bin: {logged}"
    );
}
