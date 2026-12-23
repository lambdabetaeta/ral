//! One sentence a user can act on, apart from what the log keeps.

use super::EngineLost;
use crate::record::{LocalTranscript, Voice};
use ral_core::carrier::Disconnect;
use ral_core::own::OwnDir;

#[test]
fn a_start_a_replacement_and_a_death_read_differently_as_a_place_to_look() {
    use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolPeer};
    let eof = ConnectionClosed::Eof(ProtocolPeer::Engine);
    let closed = Disconnect::Lost(ConnectionFailure::Closed(eof));
    let root = OwnDir::for_test("engine-lost").expect("a run directory");
    let dir = root.make_dir("2026-09-16-170235-26184").unwrap();
    let told = [
        EngineLost::starting(&closed, &dir),
        EngineLost::replacing(&closed, &dir),
        EngineLost::running(&closed, &dir),
    ]
    .map(|lost| lost.to_string());
    assert!(told[0] != told[1] && told[1] != told[2] && told[0] != told[2]);
    for told in told {
        assert!(told.contains("2026-09-16-170235-26184"), "{told}");
        for kept in ["engine-closed", "the engine closed the connection", "\n"] {
            assert!(!told.contains(kept), "{told}");
        }
    }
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
    let dir = OwnDir::for_test("engine-lost").expect("a run directory");
    let lost = EngineLost::running(&Disconnect::Refused(refused.clone().into()), &dir);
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

#[test]
fn the_engines_own_words_are_never_in_the_system_voice() {
    let refused = ral_core::error::Error::new(ral_core::fact::Reason::Protocol(Box::new(
        ral_core::fact::ProtocolFailure::VersionMismatch {
            front: 43,
            engine: 44,
        },
    )))
    .with_hint("words a guest chose");
    let [notice, relayed] = EngineLost::told_at_rest(&Disconnect::Refused(refused.into()));
    let LocalTranscript::Notice { text: notice } = notice else {
        panic!("{notice:?}");
    };
    let LocalTranscript::Steering {
        text: relayed,
        voice: Voice::Relay,
        preface: None,
    } = relayed
    else {
        panic!("{relayed:?}");
    };
    assert!(notice.contains("engine-refused") && !notice.contains("words a guest chose"));
    assert!(relayed.contains("words a guest chose"), "{relayed}");
}
