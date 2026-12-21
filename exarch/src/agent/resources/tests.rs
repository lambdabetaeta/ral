use super::*;
use crate::agent::Agent;
use crate::agent::testkit::*;
use crate::bus::{Command, Read, Rewrite};
use crate::record::Voice;
use ral_core::process::SessionScope;
use ral_core::test_access::cancel_worker_for_cleanup;

fn probe_rows(session: &Agent) -> Vec<ProbeRow> {
    resource_rows(
        &session.body,
        session.engine(),
        &session.fleet,
        session.mailbox.address(),
    )
    .expect("an identity engine never disconnects")
}

fn row<'a>(rows: &'a [ProbeRow], name: &str) -> &'a ProbeRow {
    rows.iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("the fold must emit a `{name}` row"))
}

/// `/context`'s survey records a `Display::Context` commit — what lets a
/// resumed scrollback rebuild the survey card the user saw.
#[test]
fn context_survey_records_a_display_commit() {
    use crate::record::{Control, Display, NonEmpty, Record};

    let mut session = Agent::for_test("system").unwrap();
    {
        let log = &mut session.body.log;
        log.append_user("one".into(), None, Voice::Human, None)
            .unwrap();
        log.append_assistant(genai::chat::ChatMessage::assistant("answer"), None)
            .unwrap();
    }
    let handle = session.address();
    let post = handle.command(Command::Read(Read::Context)).unwrap();
    handle.command(Command::Rewrite(Rewrite::Close)).unwrap();
    let feed = crate::agent::testkit::observe(&session);
    let rx = feed.rx();
    assert_eq!(session.run(), crate::record::Cause::Ended);
    assert_eq!(session.teardown().failures, [] as [std::string::String; 0]);

    let fact = rx
        .drain_pending()
        .into_iter()
        .filter_map(|signal| match signal {
            crate::bus::Signal::Commit(commits) => Some(commits),
            _ => None,
        })
        .flatten()
        .filter(|commit| commit.agent() == session.id())
        .find_map(|commit| {
            let NonEmpty { first, rest } = commit.records();
            let [survey] = rest.as_slice() else {
                return None;
            };
            match (first.value(), survey.value()) {
                (
                    Record::Control(Control::Taken { posts }),
                    Record::Display(Display::Context { rows }),
                ) if *posts == NonEmpty::one(post) => Some(rows.clone()),
                _ => None,
            }
        })
        .expect("the survey and its take-up commit together");
    assert_eq!(
        (fact[0].span, fact[0].role),
        (crate::record::Span::single(1), crate::record::Role::User)
    );
    assert_eq!(
        fact[0].kind,
        crate::record::ItemKind::Turn(crate::record::TurnKind::Own)
    );
}

/// The agent half surveys what this thread owns: the worker registry's
/// running/settled split (counting `Stopping` against the running cap and
/// `Ready` under settled with its retention note), the binding count,
/// the mailbox depths (counted, never drained), and the idle
/// fallback when nothing has forked.
#[test]
fn resource_rows_survey_the_agents_accumulators() {
    let held = HeldWorker::new("test-resources-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        runtime.install_captured_builtins(&builtins);
    });
    let _release = held.release_on_drop();

    session.ral(
        &SessionScope::default().child(),
        "spawn \"blocker\" { test-clear-block-forever }",
        30,
    );
    session.ral(
        &SessionScope::default().child(),
        "let h_stop = spawn \"stopping\" { test-resources-hold }",
        30,
    );
    held.wait_entered();
    session.ral(&SessionScope::default().child(), "cancel $h_stop", 30);
    session.ral(
        &SessionScope::default().child(),
        "spawn \"seven\" { return 7 }",
        30,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !{
        let ws = session
            .engine()
            .read(|t| t.workers())
            .expect("an identity engine never disconnects");
        ws.iter().any(|w| matches!(w.state, WorkerState::Running))
            && ws.iter().any(|w| matches!(w.state, WorkerState::Stopping))
            && ws.iter().any(|w| matches!(w.state, WorkerState::Ready(_)))
    } {
        assert!(
            std::time::Instant::now() < deadline,
            "the instant worker must settle within the budget"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    let before = row(&probe_rows(&session), "bindings.count").current;
    session.ral(&SessionScope::default().child(), "let probe_marker = 1", 30);
    let rows = probe_rows(&session);
    assert_eq!(
        row(&rows, "bindings.count").current,
        before + 1,
        "a `let` adds exactly one binding to the probe figure"
    );

    let running = row(&rows, "workers.running");
    assert_eq!(
        running.current, 2,
        "both Running and Stopping count against LIVE_WORKER_CAP"
    );
    assert_eq!(
        running.cap,
        Some(shell_eval::LIVE_WORKER_CAP as u64),
        "the admission cap is armed"
    );
    let settled = row(&rows, "workers.settled");
    assert_eq!(settled.current, 1);
    assert!(
        settled
            .note
            .as_deref()
            .is_some_and(|n| n.contains("ral calls")),
        "a settled entry carries the retention the engine says it has left"
    );

    assert_eq!(
        row(&rows, "log.events").current,
        0,
        "shell-only work has not entered the model view"
    );
    let record_bytes = session
        .run_dir()
        .open(crate::record::RECORD)
        .expect("the session record exists")
        .metadata()
        .expect("the open record has metadata")
        .len();
    assert_eq!(
        row(&rows, "disk.run_dir").current,
        record_bytes,
        "the disk probe counts committed bytes while the record writer stays open"
    );

    assert_eq!(
        row(&rows, "agents.idle").current,
        crate::agent::fleet::HELPER_IDLE.as_secs(),
        "no resting helpers: the idle row reports the full idle window"
    );

    // The settled spawn's deferred `Surface` batch may also sit queued —
    // a legitimate arrival, not the probe's doing — so stability
    // compares snapshots rather than pinning the whole vector.
    session.address().steer("hold".into(), None).unwrap();
    let peer = test_agent(
        &session.fleet,
        TestAgentSpec::child("peer", session.address(), session.mailbox.home().child()),
    )
    .unwrap();
    peer.message(session.address(), "go on".into(), |_| {
        crate::record::NonEmpty::one(
            crate::record::Forensic::SystemNote {
                text: "fixture message".into(),
            }
            .into(),
        )
    })
    .unwrap();
    let address = session.mailbox.address();
    let depths_before = address.source_depths();
    let rows = probe_rows(&session);
    assert_eq!(row(&rows, "inbox[user]").current, 1);
    assert_eq!(row(&rows, "inbox[message]").current, 1);
    assert_eq!(
        row(&rows, "inbox[agent]").current,
        0,
        "an idle source still emits its zero row: the row set is stable"
    );
    assert_eq!(
        address.source_depths(),
        depths_before,
        "probing drained nothing"
    );

    // End the blocked worker so the test does not leak a live thread.
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

/// The scripted test provider's model has no pricing-catalog entry (the
/// catalog is fetched over the network, never populated in a test
/// process), so its window reads `None` — the fallback arm nearly every
/// other test in this module exercises without knowing it. `log.bytes`
/// alone carries the cap, and no `context.tokens` row appears.
#[test]
fn resource_rows_unknown_window_falls_back_to_capped_log_bytes() {
    let session = Agent::for_test("system").unwrap();
    let rows = probe_rows(&session);
    let bytes = row(&rows, "log.bytes");
    assert_eq!(
        bytes.cap,
        Some(EVICT_THRESHOLD as u64),
        "an unknown window falls back to the byte threshold `evict` itself uses"
    );
    assert_eq!(bytes.policy, Policy::Evict);
    assert!(
        !rows.iter().any(|r| r.name == "context.tokens"),
        "no window means no token-pressure row to show"
    );
}

/// A known window is the pressure `Agent::evict` actually fires on, so
/// that is what the fold must show: `context.tokens` capped at
/// `eviction_trigger(w)`, and `log.bytes` demoted to an uncapped
/// fallback gauge rather than faking a second, unenforced ceiling.
#[test]
fn known_window_reports_context_tokens_not_bytes() {
    let rows = pressure_rows(Some(12_345), 4_096, Some(200_000));
    let tokens = row(&rows, "context.tokens");
    assert_eq!(tokens.current, 12_345, "the live input-token numerator");
    assert_eq!(
        tokens.cap,
        Some(eviction_trigger(200_000)),
        "the same trigger `Agent::evict` forces an eviction on"
    );
    assert_eq!(tokens.policy, Policy::Evict);
    assert!(
        tokens.note.as_deref().is_some_and(|n| n.contains("200000")),
        "the note names the window the trigger was computed from"
    );

    let bytes = row(&rows, "log.bytes");
    assert_eq!(bytes.current, 4_096, "the byte gauge still reports");
    assert_eq!(
        bytes.cap, None,
        "log.bytes is no longer where the eviction pressure lives"
    );
    assert_eq!(
        rows.iter().filter(|r| r.name == "log.bytes").count(),
        1,
        "log.bytes still rides along as an uncapped gauge, exactly once"
    );
}

/// A stale measure must read as unknown, never as a number that could sit
/// at or over the trigger: right after a context edit the token count is
/// stale, so `context.tokens` drops out entirely rather than showing a
/// figure the design forbids ("stale reads unknown, never high").
#[test]
fn stale_measure_omits_context_tokens() {
    let rows = pressure_rows(None, 4_096, Some(200_000));
    assert!(
        !rows.iter().any(|r| r.name == "context.tokens"),
        "a stale token measure must not surface as a number"
    );
    let bytes = row(&rows, "log.bytes");
    assert_eq!(bytes.current, 4_096);
    assert_eq!(
        bytes.cap,
        Some(EVICT_THRESHOLD as u64),
        "falls back to the same byte threshold as an unknown window"
    );
}
