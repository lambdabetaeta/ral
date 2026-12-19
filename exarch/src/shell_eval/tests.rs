//! Documented-semantics tests for exarch's tool-call evaluator.
//!
//! They hold one engine across two `run_shell` calls — the harness shape
//! exarch uses between consecutive tool calls — to pin what routing through
//! `run_phrases` buys: `let` bindings persist, effects before a failing
//! line persist while those after it never ran, and `cd` persists.  The
//! contract itself is covered in `core/tests/integration/api/session.rs`; these
//! pin that `run_shell`'s wrapping does not perturb it.

use super::surface::{Decoded, Surface, decode_surface};
use super::*;
use crate::bus::{Emitter, Input, Next, Rest, Then, Unit, channel};
use crate::card::Change;
use crate::card::Row;
use crate::record::AgentId;
use ral_core::authority::grant::value::{FsTable, Grant};
use ral_core::carrier::IdentityTransport;
use ral_core::data::datum::Datum as _;
use ral_core::fact::Read;
use ral_core::path::shown;
use ral_core::process::SessionScope;
use ral_core::shell::runtime::WriteOutcome;
use ral_core::shell::runtime::{
    CallSite, Done, DoneEvent, Notice, Observation, Observed, Pruned, ReapCause, ReapNotice,
    WorkerId,
};
use ral_core::test_helper::absolute;
#[cfg(target_os = "linux")]
use ral_core::test_helper::confinement::{Confining, denied};
#[cfg(unix)]
use ral_core::test_helper::confinement::{Output, admitted};

#[cfg(unix)]
fn enforcement_output(result: &ToolResult) -> Output {
    Output {
        stdout: String::from_utf8_lossy(&result.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&result.stderr).into_owned(),
        status: i32::from(result.exit),
    }
}

fn fresh() -> IdentityTransport {
    crate::boot::test_transport()
}

#[test]
fn a_booted_exarch_shell_has_a_scheme_for_every_session_binding() {
    let scratch =
        crate::app::Scratch::for_test(crate::app::EXARCH, "session-schemes").expect("test scratch");
    let mut shell = crate::boot::test_shell();
    scratch.install_into(&mut shell);
    assert!(
        shell.scope_lookup("exarch-tasks").is_some(),
        "agent library booted"
    );
    for (name, _) in shell.bindings() {
        assert!(
            ral_core::test_access::binding_scheme(&shell, &name).is_some(),
            "session binding {name} has no scheme"
        );
    }
}

/// One tool run through the **real** production `run_shell`, under the
/// transport's installed session stack, composed via `report::tool_result`
/// exactly as the boundary does — with no audit or worker rows to join,
/// since this bare harness installs no enquiries and probes no registry. Panics
/// on a static failure: every call site below expects a completed run.
fn run_shell_direct(
    transport: &IdentityTransport,
    cmd: &str,
    timeout_secs: u64,
    recorder: &crate::record::Emitter,
) -> ToolResult {
    let applier = Arc::new(super::surface::SurfaceApplier::new(recorder.clone()));
    let outcome = run_shell(
        transport,
        "turn 1",
        cmd,
        timeout_secs,
        applier.clone(),
        Some(&SessionScope::default().child()),
    );
    match outcome {
        Ok(ral_core::protocol::Report::Ran(ran)) => {
            report::tool_result(ran, &applier.births(), None, &[], timeout_secs)
        }
        Ok(ral_core::protocol::Report::Static { rendered, .. }) => {
            panic!("static failure: {rendered}")
        }
        Ok(ral_core::protocol::Report::Faulted { rendered, .. }) => {
            panic!("engine fault: {rendered}")
        }
        Ok(ral_core::protocol::Report::Checked { .. }) => {
            panic!("a source run must evaluate, not only check")
        }
        Err(loss) => panic!(
            "an identity engine never disconnects: {}",
            loss.into_disconnect()
        ),
    }
}

/// One tool run under `Grant::default()` — exarch's least-restricted
/// default, so every source here runs without exercising the OS sandbox,
/// which `core/tests/integration/api/session.rs` covers separately.
fn run_once(engine: &IdentityTransport, cmd: &str) -> ToolResult {
    run_shell_direct(engine, cmd, 30, &crate::record::Emitter::none())
}

/// A restrictive exarch base: the body evaluates locally under an `fs`
/// projection, and every external command it spawns is confined
/// per-command under the OS sandbox.
#[cfg(unix)]
fn projecting_caps() -> Grant {
    Grant {
        fs: Some(FsTable {
            read: vec![absolute("/")],
            write: vec![absolute("/")],
            ..FsTable::default()
        }),
        ..Grant::default()
    }
}

/// Everything readable but `denied`.
fn reading_all_but(denied: impl AsRef<std::path::Path>) -> FsTable {
    FsTable {
        read: vec![absolute("/")],
        deny: vec![absolute(denied)],
        ..FsTable::default()
    }
}

/// The prompt's index lists the agent helpers and tells the model to
/// `explain` any name for its docs, so every helper must answer with one.
/// They are plain locals, which could shadow the library table their own
/// docs live in.
#[test]
fn explain_answers_every_agent_helper_with_its_doc() {
    let engine = fresh();
    for (name, doc) in crate::library::agent_library_docs() {
        let run = run_once(&engine, &format!("explain {name}"));
        // `explain` indents every line it prints; a family's doc spans lines.
        let out = String::from_utf8_lossy(&run.stdout).replace("\n  ", "\n");
        let (usage, prose) = doc
            .split_once("  — ")
            .map_or((None, doc.as_str()), |(usage, prose)| (Some(usage), prose));
        let usage_shown = |usage: &str| {
            out.lines().any(|line| {
                line.strip_prefix("usage")
                    .is_some_and(|rest| rest.trim_start() == usage)
            })
        };
        assert!(
            out.contains(prose) && usage.is_none_or(usage_shown),
            "`explain {name}` must print its indexed doc, got:\n{out}"
        );
    }
}

/// The second call must see the first's binding: exarch's per-call
/// `run_phrases` install survives the tool-call boundary.
#[test]
fn tool_call_let_persists_across_calls() {
    let engine = fresh();
    let _ = run_once(&engine, "let persist_n = 41");
    let second = run_once(&engine, "return $[$persist_n + 1]");
    assert_eq!(
        second.exit,
        0,
        "second tool call must succeed; stderr was: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        second.value.as_deref(),
        Some("42"),
        "expected the second call's returned value to be 42"
    );
}

/// The install-on-Error rule across the tool-call boundary: the middle
/// command fails, so `pre_x` is defined and `post_y` never ran.
#[test]
fn tool_call_partial_effects_persist_on_error() {
    let engine = fresh();
    let failing = run_once(&engine, "let pre_x = 1\ncat /nonexistent\nlet post_y = 2");
    assert_ne!(
        failing.exit, 0,
        "the failing tool call must surface a non-zero exit"
    );

    // Through the probe, not a follow-up tool call: looking up an
    // undefined name from ral elaborates to a type error and surfaces as
    // `Static`, the wrong shape for "simply absent".
    let bound = |name: &str| {
        ral_core::carrier::Transport::completion_names(&engine)
            .expect("an identity transport answers")
            .bindings
            .iter()
            .any(|bound| bound == name)
    };
    assert!(
        bound("pre_x"),
        "pre-failure `let` must persist into the next tool call"
    );
    assert!(
        !bound("post_y"),
        "post-failure `let` never ran, must not be present"
    );
}

/// `logical_cwd` rides the shell across the tool-call boundary: a `cd` in
/// one call is observable to `cwd` in the next.
#[test]
fn tool_call_cd_persists_across_calls() {
    let engine = fresh();
    // Beneath the temp dir the engine boots in, so the `cd` moves it.
    let dir = scratch_dir("cd-persists");
    let tmp = dir.path().to_path_buf();
    let tmp_disp = shown(&tmp);
    let cd = run_once(&engine, &format!("cd '{tmp_disp}'"));
    assert_eq!(
        cd.exit,
        0,
        "cd should succeed; stderr was: {}",
        String::from_utf8_lossy(&cd.stderr)
    );
    let pwd = run_once(&engine, "cwd");
    assert_eq!(pwd.exit, 0, "cwd in the second call should succeed");
    let canon = shown(tmp.canonicalize().unwrap_or_else(|_| tmp.clone()));
    let got = pwd
        .value
        .as_deref()
        .expect("cwd must return a String tool value");
    assert!(
        got == tmp_disp || got == canon,
        "expected the second call's cwd to be {tmp_disp:?} or {canon:?}, got {got:?}"
    );
}

/// A witness is the smallest context that makes its line unique, so two
/// identical lines in different surroundings differ — which a bare line
/// hash could not manage — and a line buried in a run of identical lines
/// grows its window to the run's edge rather than going unaddressable.
#[test]
fn edit_window_hash_addresses_repeated_lines() {
    let engine = fresh();
    let tmp = scratch_dir("window-edit");

    let repeated = tmp.path().join("repeated.txt");
    let original = "\
section one:
target
    delete me

section two:
target
    keep me
";
    std::fs::write(&repeated, original).expect("write repeated fixture");
    let repeated_str = shown(&repeated);
    // `target` is line 2 = index 1; its witness differs from line 6's.
    let edited = run_once(
        &engine,
        &format!(
            "let nlines = line-count '{repeated_str}'\n\
             let rows = view-hash '{repeated_str}' 1 $[$nlines + 1]\n\
             edit-hash '{repeated_str}' [[hash: $rows[1][hash], line: 'FIRST']]"
        ),
    );
    assert_eq!(
        edited.exit,
        0,
        "editing the first `target` by its witness must succeed; stderr was: {}",
        String::from_utf8_lossy(&edited.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&repeated).expect("read repeated fixture"),
        "\
section one:
FIRST
    delete me

section two:
target
    keep me
",
        "only the first `target` changes; the second is untouched"
    );

    let run = tmp.path().join("run.txt");
    let run_original = "head\ndup\ndup\ndup\ndup\ndup\ndup\ndup\ndup\ntail\n";
    std::fs::write(&run, run_original).expect("write run fixture");
    let run_str = shown(&run);
    let buried = run_once(
        &engine,
        &format!(
            "let nlines = line-count '{run_str}'\n\
             let rows = view-hash '{run_str}' 1 $[$nlines + 1]\n\
             edit-hash '{run_str}' [[hash: $rows[5][hash], line: 'Z']]"
        ),
    );
    let after_run = std::fs::read_to_string(&run).expect("read run fixture after edit");
    assert_eq!(
        buried.exit,
        0,
        "a line deep in an identical run is now uniquely addressable; stderr was: {}",
        String::from_utf8_lossy(&buried.stderr)
    );
    assert_eq!(
        after_run, "head\ndup\ndup\ndup\ndup\nZ\ndup\ndup\ndup\ntail\n",
        "exactly the witnessed line in the run changes; the rest stand"
    );
}

/// Every hash resolves against one read before anything is written, so
/// edits cannot interfere — not even adjacent lines, which per-call edits
/// could not touch together without one invalidating the next.  Both
/// halves: one stale hash writes nothing, a clean batch applies in a pass.
#[test]
fn edit_batch_is_atomic_and_non_interfering() {
    let engine = fresh();
    let tmp = scratch_dir("batch-edit");
    let path = tmp.path().join("batch.txt");
    let original = "\
keep-top
replace-me
delete-me
expand-me
keep-bottom
";
    std::fs::write(&path, original).expect("write batch fixture");
    let path_str = shown(&path);

    // `hzzzzzz` is not `h` + six hex, so it can match no witness.
    let poisoned = run_once(
        &engine,
        &format!(
            "let nlines = line-count '{path_str}'\n\
             let rows = view-hash '{path_str}' 1 $[$nlines + 1]\n\
             edit-hash '{path_str}' [[hash: $rows[1][hash], line: 'X'], [hash: 'hzzzzzz', line: 'Y']]"
        ),
    );
    assert_ne!(poisoned.exit, 0, "a batch with a stale hash must fail");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read after poisoned batch"),
        original,
        "a failed batch must leave the file untouched"
    );

    let ok = run_once(
        &engine,
        &format!(
            "let nlines = line-count '{path_str}'\n\
             let rows = view-hash '{path_str}' 1 $[$nlines + 1]\n\
             edit-hash '{path_str}' [[hash: $rows[1][hash], line: 'REPLACED'], [hash: $rows[2][hash], line: ''], [hash: $rows[3][hash], line: 'X\nY']]"
        ),
    );
    let after = std::fs::read_to_string(&path).expect("read after clean batch");

    assert_eq!(
        ok.exit,
        0,
        "a clean adjacent batch must succeed; stderr was: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(
        after,
        "\
keep-top
REPLACED
X
Y
keep-bottom
"
    );
}

/// The other half of the batch law: two records naming one line are caught
/// in the same pre-write scan a stale hash is, so neither rewrite lands and
/// the model is told which line they collided on rather than silently
/// getting one of them.
#[test]
fn edit_batch_rejects_two_edits_naming_one_line() {
    let engine = fresh();
    let (dir, path) = scratch_file("dup-edit", "f.txt", "a\nb\nc\n");

    let clash = run_once(
        &engine,
        &format!(
            "let rows = view-hash '{path}' 1 4\n\
             edit-hash '{path}' [[hash: $rows[1][hash], line: 'FIRST'], [hash: $rows[1][hash], line: 'SECOND']]"
        ),
    );
    assert_ne!(clash.exit, 0, "two edits on one line must fail the batch");
    let stderr = String::from_utf8_lossy(&clash.stderr);
    assert!(
        stderr.contains(&format!("two edits name line 2 in {path:?}")),
        "the diagnostic names the colliding line and the file, got: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("f.txt")).expect("read after clashing batch"),
        "a\nb\nc\n",
        "a rejected batch rebuilds nothing"
    );

    // The control: distinct lines in one batch still apply, so the test
    // cannot pass by refusing every batch.
    let ok = run_once(
        &engine,
        &format!(
            "let rows = view-hash '{path}' 1 4\n\
             edit-hash '{path}' [[hash: $rows[1][hash], line: 'FIRST'], [hash: $rows[2][hash], line: 'SECOND']]"
        ),
    );
    let after = std::fs::read_to_string(dir.path().join("f.txt")).expect("read after clean batch");
    assert_eq!(
        ok.exit,
        0,
        "a batch over distinct lines must succeed; stderr was: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert_eq!(after, "a\nFIRST\nSECOND\n");
}

/// A committed `edit-hash` notes what it changed on stderr for the model,
/// and no warning for a verbatim backslash: `"\n"` in C source is meant.
#[test]
fn edit_notes_changed_lines_on_stderr() {
    let engine = fresh();
    let (_dir, path) = scratch_file("edit-note", "f.txt", "a\nb\nc\n");

    let one = run_once(
        &engine,
        &format!(
            "let rows = view-hash '{path}' 1 4\n\
             edit-hash '{path}' [[hash: $rows[0][hash], line: 'A']]"
        ),
    );
    assert_eq!(one.exit, 0, "single edit must succeed");
    assert_eq!(
        String::from_utf8_lossy(&one.stderr),
        format!("[EXARCH] Replaced line 1 of {path}.\n"),
        "a single-line edit notes the singular form with no warning"
    );

    let batch = run_once(
        &engine,
        &format!(
            "let rows = view-hash '{path}' 1 4\n\
             edit-hash '{path}' [[hash: $rows[1][hash], line: 'B'], [hash: $rows[2][hash], line: 'C\\n']]"
        ),
    );
    assert_eq!(batch.exit, 0, "batch edit must succeed");
    assert_eq!(
        String::from_utf8_lossy(&batch.stderr),
        format!("[EXARCH] Replaced lines 2, 3 of {path}.\n"),
        "a multi-line batch notes the plural form, sorted, with no escape warning"
    );
}

/// The agent types a witness as a *bare* argument, so an all-digit one
/// lexes as an `Int` against the `String` `edit-hash` recomputes, the check
/// rejects a correct hash, and the agent loops forever re-issuing the same
/// edit.  The leading-zero case is sharper: its integer reading drops the
/// zero, so only an un-numeric witness format can recover it.
#[cfg(unix)]
#[test]
fn edit_accepts_numeric_witness_hash() {
    // Mirror the adaptive-context hash to search for an all-digit one.  A
    // file written "{content}\n" has lines [content, ""], shorter than a
    // ±MIN_RADIUS (5) window, so line 1 clamps to the whole file at the
    // floor radius: its witness is lh("5:0:" ++ lh(content) ++ lh("")).
    fn lh(s: &str) -> String {
        format!(
            "h{}",
            &blake3::hash(s.trim_end().as_bytes()).to_hex().as_str()[..6]
        )
    }
    fn view_witness_line1(content: &str) -> String {
        lh(&format!("5:0:{}{}", lh(content), lh("")))
    }
    fn line_with_digit_digest(leading_zero: bool) -> String {
        for n in 0u64..2_000_000 {
            let s = format!("witness fixture line {n}");
            let tag = &view_witness_line1(&s)[1..7];
            if tag.bytes().all(|b| b.is_ascii_digit()) && tag.starts_with('0') == leading_zero {
                return s;
            }
        }
        panic!("no all-digit six-hex witness in search space (leading_zero={leading_zero})");
    }

    fn assert_round_trips(label: &str, content: &str) {
        let engine = fresh();
        let (tmp, path_str) = scratch_file(
            &format!("numeric-witness-{label}"),
            "fixture.txt",
            &format!("{content}\n"),
        );

        // Read the witness as the agent would: from `view-hash`.
        let vr = run_once(
            &engine,
            &format!("let rows = view-hash '{path_str}' 1 2; $rows[0][hash]"),
        );
        assert_eq!(
            vr.exit,
            0,
            "view-hash must read the fixture; stderr was: {}",
            String::from_utf8_lossy(&vr.stderr)
        );
        let witness = vr
            .value
            .as_deref()
            .expect("view-hash must return a hash")
            .trim_matches('"')
            .to_string();

        // Feed it back as a *bare* token, the way the agent copies it.
        let er = run_once(
            &engine,
            &format!("edit-hash '{path_str}' [[hash: {witness}, line: 'REPLACED']]"),
        );
        let after = std::fs::read_to_string(tmp.path().join("fixture.txt")).unwrap_or_default();

        assert_eq!(
            er.exit,
            0,
            "witnessed edit with numeric hash {witness:?} must succeed; stderr was: {}",
            String::from_utf8_lossy(&er.stderr)
        );
        assert_eq!(after.trim_end(), "REPLACED");
    }

    assert_round_trips("plain", &line_with_digit_digest(false));
    assert_round_trips("leading-zero", &line_with_digit_digest(true));
}

/// Every surface class round-trips to its `Surface`, structured payload
/// kept without a rendered card, and junk decodes to `Decoded::Unknown`.
/// One decoder, so what the live sink emits now is what a deferred
/// `deliver` mints later.
#[test]
fn decode_surface_round_trips_each_class() {
    use crate::card::testkit::{card_value, s};
    assert!(matches!(
        decode_surface(
            &Observation::instant(
                CallSite {
                    script: "run.ral".into(),
                    line: 1,
                    col: 1,
                },
                Some("alex".into()),
                Observed::Read(Read {
                    path: "a.rs".into()
                }),
            )
            .to_surface()
        ),
        Decoded::Surface(Surface::Observation(_))
    ));
    let reap = Notice::Reap(ReapNotice {
        id: WorkerId(1),
        title: "sleep 10".into(),
        cause: ReapCause::Retention,
    });
    assert!(matches!(
        decode_surface(&reap.to_surface()),
        Decoded::Surface(Surface::Notice(Notice::Reap(_)))
    ));
    let prune = Notice::Prune(vec![Pruned {
        name: "x".into(),
        idle_calls: 256,
        kind: "Int".into(),
    }]);
    assert!(matches!(
        decode_surface(&prune.to_surface()),
        Decoded::Surface(Surface::Notice(Notice::Prune(pruned)))
            if pruned.len() == 1 && pruned[0].idle_calls == 256
    ));
    assert!(matches!(
        decode_surface(&card_value(vec![])),
        Decoded::Surface(Surface::Card(_))
    ));
    let done = DoneEvent {
        id: ral_core::shell::runtime::WorkerId(7),
        title: "building".into(),
        elapsed_ms: 1_500,
        outcome: Done::Ok(()),
    };
    assert!(matches!(
        decode_surface(&done.clone().to_surface()),
        Decoded::Surface(Surface::Done(event)) if event == done
    ));
    assert!(matches!(
        decode_surface(&s("nope")),
        Decoded::Unknown { .. }
    ));
}

#[test]
fn deferred_batch_leaves_only_its_last_completion_for_take_up() {
    let first = DoneEvent {
        id: WorkerId(1),
        title: "first".into(),
        elapsed_ms: 10,
        outcome: Done::Ok(()),
    };
    let last = DoneEvent {
        id: WorkerId(2),
        title: "last".into(),
        elapsed_ms: 20,
        outcome: Done::Ok(()),
    };
    let (tail, done) = surface::deferred(&[first.to_surface(), last.clone().to_surface()]);
    assert!(tail.is_empty(), "neither completion belongs in delivery");
    assert_eq!(done, Some(last));
}

#[test]
fn worker_delivery_groups_visible_records_without_syncing_and_obeys_the_fence() {
    use crate::card::{Card, Mark, encode_card};
    use crate::record::{Control, Display, Forensic, NonEmpty, Record, Voice};

    let mut agent = crate::agent::Agent::for_test("system").unwrap();
    let address = agent.mailbox.address();
    let recorder = agent.recorder();
    let (tx, rx) = channel();
    let emit = Emitter::new(tx, agent.id());
    agent.couple(&emit);
    assert!(matches!(
        rx.try_recv().unwrap(),
        crate::bus::Signal::Synced { .. }
    ));
    let before = recorder.sync_count();
    let read = Observation::instant(
        ral_core::test_helper::site(),
        None,
        Observed::Read(Read {
            path: "a.rs".into(),
        }),
    );
    let done = DoneEvent {
        id: WorkerId(7),
        title: "build".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    };
    let card = |bytes: &[u8]| {
        encode_card(&Card(vec![Mark::Raw {
            bytes: bytes.to_vec(),
        }]))
    };
    let old = deferred_sink(&address, 0);
    old.deliver(vec![
        card(b"before"),
        read.to_surface(),
        done.clone().to_surface(),
        card(b"after"),
    ]);
    let crate::bus::Signal::Commit(id, line) = rx.try_recv().unwrap() else {
        panic!("the worker must publish one commit without a sync");
    };
    assert_eq!(id, agent.id());
    let records: Vec<_> = line
        .records()
        .iter()
        .map(crate::record::Recorded::value)
        .collect();
    assert!(matches!(records.as_slice(), [
        Record::Control(Control::Posted(post)),
        Record::Display(Display::Card { card: first }),
        Record::Display(Display::Observation { value, deferred: true }),
        Record::Display(Display::Card { card: last }),
    ] if post.voice == Some(Voice::Harness)
        && matches!(first.0.as_slice(), [Mark::Raw { bytes }] if bytes == b"before")
        && Observation::decode(value).is_ok_and(|recorded| recorded == read)
        && matches!(last.0.as_slice(), [Mark::Raw { bytes }] if bytes == b"after")
    ));
    assert!(rx.try_recv().is_err(), "delivery only publishes this line");
    assert_eq!(recorder.sync_count(), before);
    assert!(matches!(
        agent.mailbox.drain().front(),
        Some(Unit::Input(_))
    ));
    let (_, generation) = agent
        .mailbox
        .fence(NonEmpty::one(
            Forensic::SystemNote {
                text: "replace engine".into(),
            }
            .into(),
        ))
        .unwrap()
        .expect("a live owner can fence");
    assert!(matches!(
        rx.try_recv().unwrap(),
        crate::bus::Signal::Commit(..)
    ));
    let before = recorder.sync_count();
    old.deliver(vec![read.to_surface()]);
    assert!(agent.mailbox.drain().front().is_none());
    assert!(rx.try_recv().is_err(), "stale delivery publishes nothing");
    assert_eq!(recorder.sync_count(), before);

    let current = deferred_sink(&address, generation);
    current.deliver(vec![done.clone().to_surface()]);
    {
        let mut hand = agent.mailbox.drain();
        assert!(matches!(
            hand.take(Then::Nothing, vec![]).unwrap(),
            Some((_, Unit::Input(posts)))
                if matches!(&posts.first.1, Input::Surface { done: Some(event) } if *event == done)
        ));
        assert!(hand.front().is_none());
    }
    agent.handle().end();
    current.deliver(vec![read.to_surface()]);
    assert!(agent.mailbox.drain().front().is_none());
    assert!(matches!(
        agent.mailbox.next(Rest { pending: false }),
        Next::Ended
    ));
}

#[test]
fn a_worker_change_during_a_call_is_not_witnessed_in_its_interrupted_answer() {
    use crate::agent::testkit::{
        WORKER_REGISTRY_TEST_BUILTINS, dressed_trunk, open_tool_batch, ral_call,
    };
    use crate::record::{Control, Display, PostId, QuiesceReason, Record, Transcript};
    use ral_core::process::CancelCause;
    use ral_core::test_helper::eventually;

    let mut session =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let dir = scratch_dir("worker-mid-call");
    let write = |name| {
        let path = shown(dir.path().join(name));
        format!(
            "to-string written > {}",
            ral_core::syntax::quote_word(&path)
        )
    };
    let cmd = format!(
        "{}\nlet h = spawn \"writer\" {{ {} }}\ntest-clear-block-forever",
        write("foreground.txt"),
        write("worker.txt"),
    );
    open_tool_batch(&mut session, vec![ral_call("write", &cmd)]);
    session
        .body
        .log
        .begin_tool_call("write".into(), cmd.clone(), "write files".into())
        .unwrap();
    let dispatch = session
        .body
        .log
        .context()
        .in_flight()
        .unwrap()
        .seq()
        .commit();
    let address = session.mailbox.address();
    let exchange = SessionScope::default().child();
    let (emit, _rx) = crate::bus::dummy_emitter();
    let post = std::thread::scope(|threads| {
        let cancel = exchange.clone();
        let completed = threads.spawn(move || {
            let post = eventually(Duration::from_secs(10), || {
                address.queued_posts().first().copied()
            });
            cancel.cancel(CancelCause::Interrupted);
            post.expect("the worker must deliver while the foreground call is blocked")
        });
        let run = session.ral(&exchange, &cmd, 20, &emit);
        assert!(run.failed && run.text.contains("EXIT: 130"), "{}", run.text);
        completed.join().unwrap()
    });

    // Leave the dispatch unanswered so repair must reconstruct it from the record.
    session.body.log.quiesce(QuiesceReason::Cancelled).unwrap();
    let (_, _, commits) = session.recorder().reader().since(None).unwrap();
    let lines: Vec<_> = commits
        .map(Result::unwrap)
        .filter(|line| line.number() > dispatch)
        .collect();
    let (repair, evidence) = lines.split_last().unwrap();
    let delivery = evidence
        .iter()
        .find(|line| PostId::of(line) == post)
        .unwrap();
    assert!(matches!(
        delivery.records().first.value(),
        Record::Control(Control::Posted(_))
    ));
    assert!(delivery.records().rest.iter().any(|record| matches!(record.value(),
        Record::Display(Display::Change { change, deferred: true })
            if change.path.ends_with("/worker.txt") && change.outcome == WriteOutcome::Committed
    )), "missing deferred worker change: {:?}", delivery.records());
    let Record::Transcript(Transcript::ToolResult(answer)) = repair.records().first.value() else {
        panic!(
            "repair must answer the interrupted dispatch: {:?}",
            repair.records()
        );
    };
    assert_eq!(answer.id, "write");
    assert!(answer.content.contains("foreground.txt:"), "{answer:?}");
    assert!(!answer.content.contains("worker.txt"), "{answer:?}");
}

/// A failed worker wakes the model with how it really ended, never `exit 0`,
/// and with the call that gets its result back.
#[test]
fn a_failed_spawn_wakes_the_model_with_its_failure() {
    let mut session = crate::agent::Agent::for_test("system").unwrap();
    let (tx, _rx) = channel();
    let emit = Emitter::new(tx, session.id());
    let _ = session.ral(
        &SessionScope::default().child(),
        "let h = spawn \"boom\" { fail 'boom' }",
        10,
        &emit,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let text = loop {
        {
            let mut hand = session.mailbox.drain();
            if hand.front().is_some() {
                let Some((_, Unit::Input(posts))) = hand.take(Then::Nothing, vec![]).unwrap()
                else {
                    panic!("expected an input from the failed worker");
                };
                let Input::Surface { done } = posts.first.1 else {
                    panic!("expected a surface from the failed worker");
                };
                break crate::bus::surface_notice(done.as_ref());
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the failed worker never surfaced"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    for part in ["(failed): boom", "(boom)", "await $h", "workers"] {
        assert!(text.contains(part), "the notice names {part}: {text:?}");
    }
    assert!(
        !text.contains("!{worker"),
        "the notice must not advertise ID-based handle recovery: {text:?}"
    );
}

/// `boot::seed_no_color`'s suppression reaches spawned commands
/// through the environment, not just the host's own rendering.
#[cfg(unix)]
#[test]
fn spawned_commands_inherit_color_suppression() {
    let engine = fresh();
    let r = run_once(
        &engine,
        "/bin/sh -c 'printf %s \"$NO_COLOR/$CLICOLOR_FORCE\"'",
    );
    assert_eq!(r.exit, 0);
    assert_eq!(String::from_utf8_lossy(&r.stdout), "1/0");
}

/// A timeout is a hard wall-clock bound, and the *whole* spawned tree must
/// be dead after it — including a grandchild the direct child forked off.
///
/// The fixture is the `python runtests.py` shape: `/bin/sh` forks a `sleep`
/// grandchild holding the stdout pipe open, then blocks in `wait`.  A
/// standalone external leads its own process group, so cancel tears the
/// group down by pgid; killing the leader by pid would leave the orphan
/// holding the pipe and the stdout pump's `drain()` join blocked.
#[cfg(unix)]
#[test]
fn timeout_kills_external_subprocess_tree() {
    let engine = fresh();
    // The leader blocks in `wait`, holding the call open unless the
    // timeout tears the group down; the grandchild prints its pid so the
    // test can prove it was reaped.
    let cmd = "/bin/sh -c 'sleep 30 & echo $!; wait'";
    let t0 = std::time::Instant::now();
    let r = run_shell_direct(&engine, cmd, 2, &crate::record::Emitter::none());
    let elapsed = t0.elapsed();

    assert!(
        elapsed.as_secs() < 10,
        "timeout must bound wall-clock: returned after {elapsed:?} (sleep was 30s)"
    );
    assert_eq!(
        r.exit, 124,
        "a timed-out call reports the timeout exit code"
    );

    // `kill(pid, 0)` returns ESRCH once the grandchild is reaped.  Poll to
    // absorb the window between the group SIGKILL and the kernel reaping.
    let gc_pid: i32 = String::from_utf8_lossy(&r.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
        .expect("the grandchild printed its pid on stdout");
    let mut alive = true;
    for _ in 0..50 {
        if rustix::process::test_kill_process(rustix::process::Pid::from_raw(gc_pid).unwrap())
            .is_err()
        {
            alive = false;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !alive,
        "the forked grandchild (pid {gc_pid}) outlived the timeout"
    );
}

/// A cleanup under a wall is shielded for the grace (2 s in exarch), then
/// stopped: the call returns within wall plus grace, status the wall's.
#[cfg(unix)]
#[test]
fn a_timed_out_cleanup_returns_within_wall_plus_grace() {
    let engine = fresh();
    let t0 = std::time::Instant::now();
    let r = run_shell_direct(
        &engine,
        "guard { () } { |_| /bin/sh -c 'sleep 30' } { |_ _| /bin/sleep 30 }",
        1,
        &crate::record::Emitter::none(),
    );
    let elapsed = t0.elapsed();
    assert_eq!(
        r.exit, 124,
        "a timed-out call reports the timeout exit code"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(1 + 2 + 3),
        "the cleanup outlived wall plus grace: {elapsed:?}"
    );
}

/// `timeout_kills_external_subprocess_tree`'s fixture, asserted on the
/// surfaced message rather than the process tree.  The elapsed budget and
/// the `timeout_secs` name are load-bearing for steering the model, so
/// they must stay in the text.
#[cfg(unix)]
#[test]
fn timeout_message_names_budget_and_knob() {
    let engine = fresh();
    let cmd = "/bin/sh -c 'sleep 30 & echo $!; wait'";
    let r = run_shell_direct(&engine, cmd, 2, &crate::record::Emitter::none());
    assert_eq!(
        r.exit, 124,
        "a timed-out call reports the timeout exit code"
    );
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("timed out after 2s"),
        "the timeout message names the elapsed budget; stderr was: {stderr}"
    );
    assert!(
        stderr.contains("timeout_secs"),
        "the timeout message names the `timeout_secs` knob; stderr was: {stderr}"
    );
}

/// A command's own exit code reaches the tool exit uncollapsed: the host
/// must not flatten every non-zero status to 1, since the code is often
/// the tool's signal (grep no-match=1, diff differs=1).
#[cfg(unix)]
#[test]
fn command_exit_is_the_tool_exit() {
    let engine = fresh();
    let r = run_shell_direct(
        &engine,
        "/bin/sh -c 'exit 3'",
        10,
        &crate::record::Emitter::none(),
    );
    assert_eq!(r.exit, 3, "the command's true exit code is the tool exit");
}

/// The same timeout must tear down a sandbox-confined eval child.  The
/// parent is blocked in IPC while the helper runs the body, so cooperative
/// cancel polling cannot reach it: the tree must be killed out of band.
#[cfg(unix)]
#[test]
fn timeout_kills_sandboxed_subprocess_tree() {
    let proof = ral_core::require_confinement!();
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(projecting_caps())]);
    let engine = crate::boot::test_transport_under(grants);
    let control = run_shell_direct(
        &engine,
        "/bin/sh -c 'echo ok'",
        20,
        &crate::record::Emitter::none(),
    );
    admitted(&proof, &enforcement_output(&control), "ok");
    // Found by its argv: under `--unshare-pid` a pid it printed would be
    // the namespace's, not the host's.
    let marker = format!("sleep 30.{}", std::process::id());
    let cmd = format!("/bin/sh -c '{marker} & wait'");
    let t0 = std::time::Instant::now();
    let r = run_shell_direct(&engine, &cmd, 2, &crate::record::Emitter::none());
    let elapsed = t0.elapsed();
    let stderr = String::from_utf8_lossy(&r.stderr);

    assert!(
        elapsed.as_secs() < 10,
        "sandboxed timeout must bound wall-clock: returned after {elapsed:?}"
    );
    assert_eq!(
        r.exit, 124,
        "a timed-out sandboxed call reports the timeout exit code; stderr was: {stderr}"
    );

    let alive = || {
        let ps = std::process::Command::new("ps")
            .args(["-A", "-o", "args="])
            .output()
            .expect("ps lists the host's processes");
        String::from_utf8_lossy(&ps.stdout)
            .lines()
            .any(|args| args.trim() == marker)
    };
    let mut survived = true;
    for _ in 0..50 {
        if !alive() {
            survived = false;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !survived,
        "the sandboxed forked grandchild (`{marker}`) outlived the timeout"
    );
}

/// The eval-layer half of the fleet's cascade: an agent's terminate
/// cancels the session scope, which unwinds an in-flight `run_shell` and
/// tears down its tree.  A 30 s budget, so only the terminate can explain
/// a fast return.
#[cfg(unix)]
#[test]
fn root_cancel_unwinds_inflight_run_shell() {
    let engine = fresh();
    let control = ral_core::carrier::Transport::control(&engine).clone();
    let cmd = "/bin/sh -c 'sleep 30 & echo $!; wait'";
    let t0 = std::time::Instant::now();
    let r = std::thread::scope(|s| {
        let worker =
            s.spawn(|| run_shell_direct(&engine, cmd, 30, &crate::record::Emitter::none()));
        // Let the eval reach the blocking external wait, then cancel from
        // outside — the registry cascade's move.
        std::thread::sleep(std::time::Duration::from_millis(300));
        control.end(ral_core::process::RootCause::Terminated);
        worker.join().expect("run_shell worker")
    });
    let elapsed = t0.elapsed();

    assert!(
        elapsed.as_secs() < 10,
        "a root cancel must unwind the eval promptly: returned after \
         {elapsed:?} (sleep was 30s, budget 30s)"
    );
    // Two shapes, both the unwind under test: blocked in the child wait,
    // teardown SIGTERMs the group and the signal death is the statement
    // error; between statements, `check` raises Terminate as "terminated".
    assert_ne!(r.exit, 0, "a cancelled run must not report success");
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert!(
        stderr.contains("terminated") || stderr.contains("SIGTERM"),
        "the unwind surfaces the cancel or the torn-down child; stderr was: {stderr}"
    );

    let gc_pid: i32 = String::from_utf8_lossy(&r.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
        .expect("the grandchild printed its pid on stdout");
    let mut alive = true;
    for _ in 0..50 {
        if rustix::process::test_kill_process(rustix::process::Pid::from_raw(gc_pid).unwrap())
            .is_err()
        {
            alive = false;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !alive,
        "the forked grandchild (pid {gc_pid}) outlived the root cancel"
    );
}

/// A `Bytes` field renders to the model as lossy UTF-8, not the decimal
/// array `to-json` uses for data round-trips: captured diagnostics — a
/// job's or `audit` node's `stderr` — are byte-typed but text by intent,
/// and the model must read the message, not a wall of codes.
#[test]
fn byte_fields_render_as_lossy_text_not_decimal() {
    let engine = fresh();
    let r = run_once(
        &engine,
        "return [stderr: !{ints-to-bytes [107, 105, 108, 108, 101, 100, 255] | from-bytes}]",
    );
    assert_eq!(
        r.exit,
        0,
        "minting a byte value must succeed; stderr was: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    let value = r.value.as_deref().expect("structured result");
    assert!(
        value.contains("stderr: #'killed"),
        "the readable prefix renders inside a ral string, got {value:?}"
    );
    assert!(
        !value.contains("107") && !value.contains("255"),
        "no byte renders as a decimal code, got {value:?}"
    );
}

/// The bulk-edit pipeline end to end, entirely in ral: `grep-files` finds
/// every `[TODO]`, the hits fold per file, and each file's lines are
/// rewritten in one atomic `edit-hash`.  The hashes come from a whole-file
/// `view-hash`, so they match what `edit-hash` recomputes — no witness is
/// ever read by eye.
#[test]
fn programmatic_todo_sweep_rewrites_every_match() {
    let engine = fresh();
    let tmp = scratch_dir("todo-sweep");
    std::fs::write(
        tmp.path().join("a.txt"),
        "alpha [TODO] one\nplain\nbeta [TODO] two\n",
    )
    .expect("write a");
    std::fs::write(tmp.path().join("b.txt"), "gamma\ndelta [TODO] three\n").expect("write b");
    let tmp_str = shown(tmp.path());

    let src = format!(
        r"cd '{tmp_str}'
let hits = grep-files #'\[TODO\]'# .
let files = nub !{{map {{ |h| $h[file] }} $hits}}
each {{ |f|
    let lc = line-count $f
    let rows = view-hash $f 1 $[$lc + 1]
    let mine = filter {{ |h| $[$h[file] == $f] }} $hits
    edit-hash $f !{{map {{ |h|
        [ hash: !{{nth $[$h[line] - 1] $rows}}[hash], line: !{{re-replace #'\[TODO\]'# '[DONE]' $h[text]}} ]
    }} $mine}}
}} $files
return !{{length $hits}}"
    );
    let r = run_once(&engine, &src);
    assert_eq!(
        r.exit,
        0,
        "the todo sweep must succeed; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        r.value.as_deref(),
        Some("3"),
        "three [TODO] hits across the tree"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("a.txt")).expect("read a"),
        "alpha [DONE] one\nplain\nbeta [DONE] two\n",
        "both TODOs in a.txt rewritten in one atomic edit"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("b.txt")).expect("read b"),
        "gamma\ndelta [DONE] three\n"
    );
}

/// `grep-files` searches one file or one subtree, and names each hit's file
/// so a reader takes it back unchanged; a missing path is an error, not an
/// empty search.
#[test]
fn grep_files_scopes_to_a_file_or_a_subtree() {
    let engine = fresh();
    let scratch = scratch_dir("grep-scope");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    std::fs::create_dir_all(tmp.join("src")).expect("create src");
    std::fs::write(tmp.join("src").join("a.txt"), "x\nNEEDLE one\n").expect("write a");
    std::fs::write(tmp.join("gates.txt"), "NEEDLE two\n").expect("write gates");
    let root = shown(&tmp);

    let r = run_once(
        &engine,
        &format!(
            "cd '{root}'\n\
             let one  = grep-files 'NEEDLE' gates.txt\n\
             let tree = grep-files 'NEEDLE' src\n\
             let h    = $tree[0]\n\
             let back = view-text $h[file] $h[line] $[$h[line] + 1]\n\
             return \"!{{length $one}} $one[0][file]:$one[0][line] !{{length $tree}} $h[file]:$h[line] $back[0][text]\""
        ),
    );
    assert_eq!(
        r.exit,
        0,
        "scoped searches must succeed; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        r.value.as_deref(),
        Some("1 gates.txt:1 1 src/a.txt:2 NEEDLE one")
    );

    let r = run_once(&engine, &format!("cd '{root}'\ngrep-files 'NEEDLE' nope"));
    assert_ne!(r.exit, 0, "a missing path must fail");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("\"nope\" does not exist"),
        "the error names the missing path; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
}

/// A walk skips only what it finds: `grep-files` passes over hidden and
/// ignored entries, `grep-hidden` enters all of them bar `.git`, and a path
/// named outright is searched by either.
#[test]
fn grep_walks_skip_only_what_they_find() {
    let engine = fresh();
    let scratch = scratch_dir("grep-hidden");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    for dir in [".git", ".github", "src", "target"] {
        std::fs::create_dir_all(tmp.join(dir)).expect("create fixture dir");
    }
    for (file, body) in [
        (".gitignore", "target/\n"),
        (".git/config", "NEEDLE\n"),
        (".github/ci.yml", "NEEDLE\n"),
        (".env", "NEEDLE\n"),
        ("src/a.txt", "NEEDLE\n"),
        ("target/out.txt", "NEEDLE\n"),
    ] {
        std::fs::write(tmp.join(file), body).expect("write fixture");
    }
    let root = shown(&tmp);
    let files = |search: &str| -> String {
        let r = run_once(
            &engine,
            &format!("cd '{root}'\nmap {{ |h| $h[file] }} !{{{search}}}"),
        );
        assert_eq!(
            r.exit,
            0,
            "{search}: stderr was {:?}",
            String::from_utf8_lossy(&r.stderr)
        );
        r.value.expect("a search returns its hits")
    };

    let visible = files("grep-files NEEDLE .");
    assert!(visible.contains("src/a.txt"), "{visible}");
    for skipped in [".env", ".github", ".git/", "target"] {
        assert!(!visible.contains(skipped), "{skipped} in {visible}");
    }

    let hidden = files("grep-hidden NEEDLE .");
    for found in ["src/a.txt", ".env", ".github/ci.yml", "target/out.txt"] {
        assert!(hidden.contains(found), "{found} missing from {hidden}");
    }
    assert!(!hidden.contains(".git/"), ".git/ in {hidden}");

    assert!(files("grep-files NEEDLE .env").contains(".env"));
    assert!(files("grep-files NEEDLE target").contains("target/out.txt"));
}

/// `edit-replace` collapses the read/`string-replace`/write idiom into one
/// call: a unique match rewrites the file, and 0 or >1 matches error rather
/// than guess.
#[test]
fn edit_replace_replaces_unique_match_and_rejects_ambiguity() {
    let engine = fresh();
    let (tmp, file_str) = scratch_file(
        "edit-replace",
        "config.txt",
        "USE_OPENCV := 0\nUSE_LEVELDB := 1\n",
    );

    let r = run_once(
        &engine,
        &format!("edit-replace '{file_str}' 'USE_OPENCV := 0' 'USE_OPENCV := 1'"),
    );
    assert_eq!(
        r.exit,
        0,
        "a unique match must rewrite the file; stderr was: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("config.txt")).expect("read after edit"),
        "USE_OPENCV := 1\nUSE_LEVELDB := 1\n"
    );

    let r = run_once(
        &engine,
        &format!("edit-replace '{file_str}' 'USE_MISSING := 0' 'x'"),
    );
    assert_ne!(r.exit, 0, "0 matches must error, not write");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("not found"),
        "stderr should explain the 0-match failure, got {:?}",
        String::from_utf8_lossy(&r.stderr)
    );

    let r = run_once(&engine, &format!("edit-replace '{file_str}' ':=' '='"));
    assert_ne!(
        r.exit, 0,
        "a repeated match must error, not guess which one"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("config.txt")).expect("read after failed edit"),
        "USE_OPENCV := 1\nUSE_LEVELDB := 1\n",
        "a rejected batch must leave the file untouched"
    );
}

/// A miss, a miss carrying a literal backslash escape, and a miss that only
/// indentation separates from a line all fail and leave the file as it was;
/// a unique match beside them rewrites only itself.
#[test]
fn edit_replace_that_finds_nothing_leaves_the_file_untouched() {
    let engine = fresh();
    let body = "fn main() {\n\tlet x = 1;\n}\n";
    let (tmp, path) = scratch_file("edit-replace-miss", "main.rs", body);
    let file = tmp.path().join("main.rs");

    for (case, from) in [
        ("an absent FROM", "let y = 2;"),
        ("a literal backslash-n", "fn main() {\\n\\tlet x = 1;"),
        ("FROM that differs by indentation", "    let x = 1;"),
    ] {
        let r = run_once(
            &engine,
            &format!("edit-replace '{path}' '{from}' 'replaced'"),
        );
        assert_ne!(r.exit, 0, "{case}: a miss must fail");
        assert_eq!(
            std::fs::read(&file).expect("read after failed edit"),
            body.as_bytes(),
            "{case}: a miss must leave the file untouched"
        );
    }

    let r = run_once(&engine, &format!("edit-replace '{path}' 'x = 1' 'x = 2'"));
    assert_eq!(
        r.exit,
        0,
        "a unique match must succeed; stderr was: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("read after edit"),
        "fn main() {\n\tlet x = 2;\n}\n"
    );
}

/// `explore-dir` lists a tree's entries, root excluded, name-ordered and
/// cwd-relative, down to the depth asked.
#[test]
fn explore_dir_lists_the_tree_to_the_depth_asked() {
    let engine = fresh();
    let scratch = scratch_dir("explore-depth");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    std::fs::create_dir_all(tmp.join("sub").join("deep")).expect("create tree");
    for file in ["a.txt", "sub/b.txt", "sub/deep/c.txt"] {
        std::fs::write(tmp.join(file), "").expect("write fixture");
    }
    let root = shown(&tmp);
    let listing = |depth: usize| -> String {
        let r = run_once(
            &engine,
            &format!("cd '{root}'\nintercalate ',' !{{explore-dir {depth} .}}"),
        );
        assert_eq!(
            r.exit,
            0,
            "explore-dir {depth}: stderr was {:?}",
            String::from_utf8_lossy(&r.stderr)
        );
        r.value.expect("a listing is a value")
    };

    assert_eq!(listing(1), "a.txt,sub");
    assert_eq!(listing(2), "a.txt,sub,sub/b.txt,sub/deep");
    assert_eq!(listing(3), "a.txt,sub,sub/b.txt,sub/deep,sub/deep/c.txt");
}

/// Inside a repository the walk skips what `.gitignore` lists, and hidden
/// entries, as `grep-files` does.
#[test]
fn explore_dir_skips_ignored_and_hidden_entries() {
    let engine = fresh();
    let scratch = scratch_dir("explore-ignore");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    for dir in [".git", "src", "target"] {
        std::fs::create_dir_all(tmp.join(dir)).expect("create fixture dir");
    }
    for (file, body) in [
        (".gitignore", "target/\nnotes.txt\n"),
        (".env", ""),
        ("notes.txt", ""),
        ("src/a.rs", ""),
        ("target/out.o", ""),
    ] {
        std::fs::write(tmp.join(file), body).expect("write fixture");
    }
    let r = run_once(
        &engine,
        &format!("cd '{}'\nintercalate ',' !{{explore-dir 3 .}}", shown(&tmp)),
    );
    assert_eq!(
        r.exit,
        0,
        "stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(r.value.as_deref(), Some("src,src/a.rs"));
}

/// A search skips a directory it cannot enter, reports it on stderr, and
/// returns what it could read.
#[cfg(unix)]
#[test]
fn a_search_reports_and_skips_a_directory_it_cannot_enter() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: root enters every directory");
        return;
    }
    let engine = fresh();
    let scratch = scratch_dir("search-locked");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    std::fs::create_dir(tmp.join("locked")).expect("create fixture dir");
    for file in ["locked/a.rs", "b.rs"] {
        std::fs::write(tmp.join(file), "").expect("write fixture");
    }
    let mode = |m| std::fs::set_permissions(tmp.join("locked"), PermissionsExt::from_mode(m));
    mode(0o000).expect("lock the fixture dir");
    let r = run_once(
        &engine,
        &format!("cd '{}'\nintercalate ',' !{{find-files rs .}}", shown(&tmp)),
    );
    mode(0o700).expect("unlock the fixture dir");
    let stderr = String::from_utf8_lossy(&r.stderr);
    assert_eq!(r.exit, 0, "stderr was {stderr:?}");
    assert_eq!(r.value.as_deref(), Some("b.rs"));
    assert!(
        stderr.contains("find-files") && stderr.contains("locked") && stderr.contains("skipped"),
        "{stderr}"
    );
}

/// A negative depth is a runtime refusal; a non-Int one never gets that far,
/// the type check refusing it first.
#[test]
fn explore_dir_rejects_a_depth_that_is_not_a_natural() {
    let engine = fresh();
    let r = run_once(&engine, "explore-dir $[0 - 1] .");
    assert_ne!(r.exit, 0, "a negative depth must fail");

    let applier = Arc::new(super::surface::SurfaceApplier::new(
        crate::record::Emitter::none(),
    ));
    let outcome = run_shell(
        &engine,
        "turn 1",
        "explore-dir 'deep' .",
        30,
        applier,
        Some(&SessionScope::default().child()),
    );
    assert!(
        matches!(outcome, Ok(ral_core::protocol::Report::Static { .. })),
        "a String depth must fail the type check"
    );
}

/// A walk of a root the grant denies is refused, not listed empty.
#[test]
fn explore_dir_refuses_a_denied_root() {
    let scratch = scratch_dir("explore-denied");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    std::fs::write(tmp.join("secret.txt"), "").expect("write fixture");
    let root = shown(&tmp);
    let stack = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        fs: Some(reading_all_but(&root)),
        ..Grant::default()
    })]);
    let engine = crate::boot::test_transport_under(stack);
    let r = run_shell_direct(
        &engine,
        &format!("explore-dir 2 '{root}'"),
        30,
        &crate::record::Emitter::none(),
    );
    assert_ne!(r.exit, 0, "a denied root must be refused");
}

/// A CRLF file reads and edits as `\n` text and keeps its ending: a multi-line
/// FROM matches, `$` anchors before `\r\n`, and a grep hit is the bare row, so
/// a line rebuilt from it gains no stray `\r`.  A mixed file stays as it is.
#[test]
fn a_crlf_file_edits_as_lf_and_keeps_its_ending() {
    let engine = fresh();
    let (tmp, path) = scratch_file("crlf", "win.txt", "one\r\ntwo\r\nthree\r\n");
    let file = tmp.path().join("win.txt");
    let read = || std::fs::read_to_string(&file).expect("read crlf file");

    let r = run_once(
        &engine,
        &format!("edit-replace '{path}' 'one\ntwo' 'ONE\nTWO'"),
    );
    assert_eq!(
        r.exit,
        0,
        "stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(read(), "ONE\r\nTWO\r\nthree\r\n");

    let r = run_once(
        &engine,
        &format!(
            "let hits = grep-files 'three$' '{path}'\n\
             let hit = $hits[0]\n\
             let row = view-hash '{path}' $hit[line] $[$hit[line] + 1]\n\
             edit-hash '{path}' [[hash: $row[0][hash], line: \"$hit[text]\nfour\"]]"
        ),
    );
    assert_eq!(
        r.exit,
        0,
        "stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(read(), "ONE\r\nTWO\r\nthree\r\nfour\r\n");

    std::fs::write(&file, "a\r\nb\n").expect("write mixed file");
    let r = run_once(&engine, &format!("edit-replace '{path}' 'b' 'B'"));
    assert_eq!(
        r.exit,
        0,
        "stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(read(), "a\r\nB\n");
}

/// An edit holds both texts, so it reads as its change however large the
/// file around it, and as nothing but that change.
#[test]
fn an_edit_reads_as_its_change_whatever_the_file_size() {
    let engine = fresh();
    let tail = "x".repeat(70_000);
    let (_dir, path) = scratch_file("edit", "big.txt", &format!("HEAD\n{tail}"));

    let (r, records) = run_capturing(&engine, &format!("edit-replace '{path}' 'HEAD' 'TAIL'"));
    assert_eq!(
        r.exit,
        0,
        "stderr: {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert!(
        observations(&records).is_empty(),
        "no write beside the change"
    );
    let [change] = changes(&records).try_into().expect("one edit, one change");
    assert_eq!(change.path, path);
    assert_eq!(unified(&change)[..2], ["-HEAD", "+TAIL"]);
}

/// An edit that rebuilds the file byte-for-byte changed nothing to show.
#[test]
fn edit_changing_nothing_surfaces_nothing() {
    let engine = fresh();
    let (_dir, path) = scratch_file("edit-noop", "same.txt", "one\ntwo\n");

    let (r, records) = run_capturing(&engine, &format!("edit-replace '{path}' 'two' 'two'"));
    assert_eq!(r.exit, 0, "a no-op edit still succeeds");
    assert!(changes(&records).is_empty() && observations(&records).is_empty());
}

/// Editing an executable leaves its `0o755` intact: a plain
/// temp-file-then-rename would narrow it to the temp file's own `0o600`,
/// stripping the exec bit off a script.
#[cfg(unix)]
#[test]
fn edit_replace_preserves_the_target_file_mode() {
    use std::os::unix::fs::PermissionsExt;
    let engine = fresh();
    let (dir, path) = scratch_file("edit-replace-mode", "run.sh", "#!/bin/sh\necho old\n");
    std::fs::set_permissions(
        dir.path().join("run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod the fixture executable");

    let r = run_once(&engine, &format!("edit-replace '{path}' 'old' 'new'"));
    let mode = std::fs::metadata(dir.path().join("run.sh")).map(|m| m.permissions().mode() & 0o777);

    assert_eq!(
        r.exit,
        0,
        "edit-replace must succeed; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        mode.ok(),
        Some(0o755),
        "the executable mode must survive the edit, not narrow to 0o600"
    );
}

/// `skill NAME`'s charset check *is* its path-traversal guard: the name is
/// joined straight onto a skills root, so anything that could climb out of
/// one must be refused at the check, unread.
#[test]
fn skill_name_validation_confines_the_join_to_the_skills_root() {
    let engine = fresh();
    let tmp = scratch_dir("skill-root");
    let skills = tmp.path().join(".exarch").join("skills");
    std::fs::create_dir_all(skills.join("demo")).expect("create skill dir");
    std::fs::write(
        skills.join("demo").join("SKILL.md"),
        "---\nname: demo\ndescription: d\n---\n# Demo\nbody line\n",
    )
    .expect("write skill fixture");
    // A sibling of the skills root, reachable by `..` and nothing else.
    std::fs::create_dir_all(tmp.path().join(".exarch").join("secret")).expect("create secret dir");
    std::fs::write(
        tmp.path().join(".exarch").join("secret").join("SKILL.md"),
        "TOPSECRET\n",
    )
    .expect("write secret fixture");
    let root = shown(tmp.path());

    let loaded = run_once(&engine, &format!("cd '{root}'; skill 'demo'"));
    let body = loaded.value.as_deref().expect("skill returns its body");
    assert!(
        body.contains("// skill root:") && body.contains("body line"),
        "a valid name loads the body under its root banner, got: {body}"
    );

    for name in ["../secret", "demo/../../secret", ".", "../../etc/passwd"] {
        let r = run_once(&engine, &format!("skill '{name}'"));
        let err = String::from_utf8_lossy(&r.stderr);
        assert!(
            r.exit != 0 && err.contains("is not a skill name"),
            "a name that could climb out of the root is refused unread, got: {err}"
        );
    }
}

#[test]
fn shared_project_skills_are_listed_and_loaded_from_a_subdirectory() {
    let engine = fresh();
    let tmp = scratch_dir("shared-skills");
    let cwd = tmp.path().join("src");
    let skill = tmp
        .path()
        .join(".agents")
        .join("skills")
        .join("shared-demo");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(tmp.path().join(".git"), "gitdir: elsewhere\n").unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: shared-demo\ndescription: shared instructions\n---\nshared body\n",
    )
    .unwrap();
    let listed = run_once(&engine, &format!("cd '{}'; skill-list", shown(&cwd)));
    assert_eq!(listed.exit, 0);
    assert!(
        listed
            .value
            .as_deref()
            .unwrap()
            .contains("shared-demo: shared instructions")
    );
    let loaded = run_once(&engine, "skill shared-demo");
    assert_eq!(loaded.exit, 0);
    let body = loaded.value.as_deref().unwrap();
    let place = shown(ral_core::test_helper::real(&skill).as_path());
    assert!(
        body.starts_with(&format!("// skill root: {place}\n\n")),
        "expected skill root {place}, got: {body}"
    );
    assert!(body.contains("shared body"), "{body}");

    std::fs::write(skill.join("SKILL.md"), "updated body\n").unwrap();
    let refreshed = run_once(&engine, "skill shared-demo");
    assert_eq!(refreshed.exit, 0);
    assert!(refreshed.value.as_deref().unwrap().contains("updated body"));
}

/// A root that simply lacks the skill finds nothing, which is no failure. The
/// loop must keep walking to later roots rather than reporting the first
/// `ENOENT` as "could not read": otherwise a skill living only in the config
/// root is shadowed by the empty local root.
#[test]
fn absent_skill_is_not_found_not_unreadable() {
    let engine = fresh();
    let tmp = scratch_dir("skill-absent");
    let root = shown(tmp.path());
    // `root` has no `.exarch/skills`, so the local root lacks `nowhere`;
    // the config root must still be consulted before declaring it missing.
    let r = run_once(&engine, &format!("cd '{root}'; skill 'nowhere'"));
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        r.exit != 0 && err.contains("no skill named 'nowhere'"),
        "a skill missing from every root is not-found, never could-not-read, got: {err}"
    );
}

/// A built-in no root shadows is listed and loads from exarch itself.
#[test]
fn a_builtin_skill_is_listed_and_loaded() {
    let engine = fresh();
    let tmp = scratch_dir("skill-builtin");
    let root = shown(tmp.path());
    let listed = run_once(&engine, &format!("cd '{root}'; skill-list"));
    assert!(
        listed
            .value
            .as_deref()
            .unwrap()
            .contains("exarch-sandbox: ")
    );
    let loaded = run_once(&engine, "skill exarch-sandbox");
    assert_eq!(loaded.exit, 0);
    let body = loaded.value.as_deref().unwrap();
    assert!(body.starts_with("// skill root: built into exarch") && body.contains("--extend"));
}

/// A walk's root that is absent is an error, not an empty walk, said by the
/// judgment's `NotFound`; where the stack refuses its name, the refusal is
/// what is said, so a denied path that does not exist reads as denied.
#[test]
fn an_absent_walk_root_is_not_found_unless_its_name_is_denied() {
    let engine = fresh();
    let tmp = scratch_dir("walk-root-absent");
    let missing = format!("{}/absent", shown(tmp.path()));
    let find = format!("find-files 'q' '{missing}'");

    let r = run_once(&engine, &find);
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        r.exit != 0 && err.contains("does not exist"),
        "an absent root is not-found, got: {err}"
    );

    let stack = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        fs: Some(reading_all_but(&missing)),
        ..Grant::default()
    })]);
    let engine = crate::boot::test_transport_under(stack);
    let r = run_shell_direct(&engine, &find, 30, &crate::record::Emitter::none());
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        r.exit != 0 && !err.contains("does not exist"),
        "a denied absent root reads as denied, not absent, got: {err}"
    );
}

/// One tool call through `run_shell`, over a real record-seam channel,
/// returning the result and every [`crate::record::Record`] the run
/// witnessed — the whole `core surface → decode_surface → Surface →
/// Display` path the surface tests assert on.
fn run_capturing(
    engine: &IdentityTransport,
    cmd: &str,
) -> (ToolResult, Vec<crate::record::Record>) {
    let (tx, rx) = channel();
    let recorder = crate::record::Emitter::none();
    recorder.attach(Box::new(crate::bus::FleetSink {
        id: AgentId::new(0),
        tx: tx.downgrade(),
        meter: crate::bus::UsageMeter::default(),
    }));
    let result = run_shell_direct(engine, cmd, 30, &recorder);
    (result, crate::bus::drain_records(&rx))
}

/// The [`Observed`] facts carried by a foreground run, in order.
fn observations(records: &[crate::record::Record]) -> Vec<Observed> {
    records
        .iter()
        .filter_map(|r| match r {
            crate::record::Record::Display(crate::record::Display::Observation {
                value,
                deferred,
            }) => {
                assert!(!deferred, "foreground observation marked deferred");
                Observation::decode(value).ok().map(|o| o.what)
            }
            _ => None,
        })
        .collect()
}

/// The [`Change`] facts carried by a foreground run, in order.
fn changes(records: &[crate::record::Record]) -> Vec<Change> {
    records
        .iter()
        .filter_map(|r| match r {
            crate::record::Record::Display(crate::record::Display::Change { change, deferred }) => {
                assert!(!deferred, "foreground change marked deferred");
                Some(change.clone())
            }
            _ => None,
        })
        .collect()
}

/// A change's rows as a unified diff spells them.
fn unified(change: &Change) -> Vec<String> {
    let diff = change.diff.as_ref().expect("a change with a diff");
    diff.hunks
        .iter()
        .flat_map(|h| &h.rows)
        .map(|r| match r {
            Row::Context(_) => format!(" {}", r.text()),
            Row::Del(_) => format!("-{}", r.text()),
            Row::Add(_) => format!("+{}", r.text()),
        })
        .collect()
}

/// A directory for one test, deleted when the returned guard falls.  Hold
/// the guard: binding only its path deletes the directory on the spot.
fn scratch_dir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("exarch-{tag}-"))
        .tempdir()
        .expect("create scratch dir")
}

/// Write `body` into a directory of this test's own, returning the guard
/// and the display path of the file inside it.
fn scratch_file(tag: &str, name: &str, body: &str) -> (tempfile::TempDir, String) {
    let dir = scratch_dir(tag);
    let path = dir.path().join(name);
    std::fs::write(&path, body).expect("write scratch fixture");
    let disp = shown(&path);
    (dir, disp)
}

/// The READ path end to end: one `<` redirect raises exactly one `Read`
/// event, and no exec card — `from-string` is a builtin, not an image.
#[test]
fn bare_read_redirect_surfaces_one_read_card() {
    let engine = fresh();
    let (_dir, path) = scratch_file("cov-read", "a", "hello\n");

    let (r, records) = run_capturing(&engine, &format!("from-string < '{path}'"));
    assert_eq!(
        r.exit,
        0,
        "the read redirect must succeed; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );

    let obs = observations(&records);
    assert_eq!(
        obs.len(),
        1,
        "a bare `from-string < a` raises exactly one observation, got {obs:?}"
    );
    assert_eq!(
        obs[0],
        Observed::Read(Read { path }),
        "the one observation is a read of the redirect path"
    );
}

/// A `>` over a file reads as the change it made against what stood
/// there, never as a creation.
#[test]
fn a_write_reads_as_the_change_it_made() {
    let engine = fresh();
    let (_dir, path) = scratch_file("write", "b", "hello\nworld\n");

    let (r, records) = run_capturing(
        &engine,
        &format!("to-string \"hello\\nfriend\\n\" > '{path}'"),
    );
    assert_eq!(
        r.exit,
        0,
        "stderr: {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    let [change] = changes(&records).try_into().expect("one write, one change");
    assert_eq!(
        (change.path.as_str(), change.outcome),
        (path.as_str(), WriteOutcome::Committed)
    );
    assert_eq!(unified(&change), [" hello", "-world", "+friend"]);
}

/// An append reads as the lines it added to what stood there.
#[test]
fn an_append_reads_as_the_lines_it_added() {
    let engine = fresh();
    let (_dir, path) = scratch_file("append", "b", "one\n");

    let (r, records) = run_capturing(&engine, &format!("to-string \"two\\n\" >> '{path}'"));
    assert_eq!(
        r.exit,
        0,
        "stderr: {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    let [change] = changes(&records)
        .try_into()
        .expect("one append, one change");
    assert_eq!(unified(&change), [" one", "+two"]);
}

/// A file too large to read whole has no before-image, so a write over it
/// shows no diff rather than pass for a creation.
#[test]
fn a_write_over_a_file_too_large_to_read_shows_no_diff() {
    let engine = fresh();
    let (_dir, path) = scratch_file("write-big", "b", &"x".repeat(70_000));

    let (r, records) = run_capturing(&engine, &format!("to-string 'short' > '{path}'"));
    assert_eq!(
        r.exit,
        0,
        "stderr: {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    let [change] = changes(&records).try_into().expect("one write, one change");
    assert_eq!(change.outcome, WriteOutcome::Committed);
    assert!(change.diff.is_none());
}

/// The EXEC path end to end: a bare external raises exactly one `Command`
/// observation, carrying the resolved argv and exit status.
#[cfg(unix)]
#[test]
fn bare_external_surfaces_one_exec_card() {
    use ral_core::{
        fact::{AuditIo, Command},
        shell::runtime::CommandOrigin,
    };
    let engine = fresh();

    let (r, records) = run_capturing(&engine, "/usr/bin/true");
    assert_eq!(
        r.exit,
        0,
        "/usr/bin/true must exit zero; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );

    let obs = observations(&records);
    assert_eq!(
        obs.len(),
        1,
        "a bare external raises exactly one observation, got {obs:?}"
    );
    assert_eq!(
        obs[0],
        Observed::Command(Command::new(
            "/usr/bin/true",
            [],
            0,
            CommandOrigin::External,
            AuditIo::default(),
            None
        )),
        "the one observation is a successful exec of the image"
    );
}

/// `view-text` reads its path in Rust, below the ral line, so like
/// `grep-files` and `edit-hash` it surfaces its own single READ card and no
/// exec card at all.
#[cfg(unix)]
#[test]
fn view_is_a_helper_not_an_exec_image() {
    let engine = fresh();
    let (_dir, path) = scratch_file("cov-view", "a", "alpha\nbeta\ngamma\n");

    let (r, records) = run_capturing(&engine, &format!("view-text '{path}' 1 2"));
    assert_eq!(
        r.exit,
        0,
        "view-text must read the fixture; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );

    let obs = observations(&records);
    let reads = obs
        .iter()
        .filter(|e| matches!(e, Observed::Read(_)))
        .count();
    let execs = obs
        .iter()
        .filter(|e| matches!(e, Observed::Command(_)))
        .count();
    assert_eq!(reads, 1, "view-text surfaces one read card for its file");
    assert_eq!(
        execs, 0,
        "view-text is a host builtin, not an external image: no exec card, got {obs:?}"
    );
}

/// `cat < a` is two operations: the redirect's READ, then the EXEC over
/// that stdin.  The read comes first because the redirect announces eagerly on
/// install, before the body it feeds runs.
#[cfg(unix)]
#[test]
fn cat_redirect_surfaces_read_then_exec_in_order() {
    use ral_core::{
        fact::{AuditIo, Command},
        shell::runtime::CommandOrigin,
    };
    let engine = fresh();
    let (_dir, path) = scratch_file("cov-cat", "a", "one\ntwo\n");

    let (r, records) = run_capturing(&engine, &format!("/bin/cat < '{path}'"));
    assert_eq!(
        r.exit,
        0,
        "cat must read the fixture; stderr was {:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r.stdout),
        "one\ntwo\n",
        "cat echoes the redirected stdin"
    );

    let obs = observations(&records);
    assert_eq!(
        obs.len(),
        2,
        "cat < a is two logical operations (one read, one exec); got {obs:?}"
    );
    assert_eq!(
        obs[0],
        Observed::Read(Read { path }),
        "the read installs first, before the body runs"
    );
    assert_eq!(
        obs[1],
        Observed::Command(Command::new(
            "/bin/cat",
            [],
            0,
            CommandOrigin::External,
            AuditIo::default(),
            None
        )),
        "then cat execs over that stdin"
    );
}

/// Successful check-time code loading raises no read card. Only the module's
/// own evaluation effects surface, and this one is pure bindings.
#[test]
fn using_a_ral_file_raises_no_io_card() {
    let engine = fresh();
    let (_dir, path) = scratch_file("cov-use", "lib.ral", "let answer = 42\n");

    let (ur, use_records) = run_capturing(&engine, &format!("use '{path}'"));
    assert_eq!(
        ur.exit,
        0,
        "use must load the file; stderr was {:?}",
        String::from_utf8_lossy(&ur.stderr)
    );
    assert!(
        observations(&use_records).is_empty(),
        "use is code loading too: no io card, got {:?}",
        observations(&use_records)
    );
}

#[test]
fn a_static_module_refusal_reaches_the_record_at_its_use_site() {
    let dir = scratch_dir("static-use-denied");
    let root = dir.path().canonicalize().expect("canonical fixture root");
    let path = shown(root.join("lib.ral"));
    std::fs::write(root.join("lib.ral"), "let answer = 42\n").expect("module fixture");
    let stack = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        fs: Some(reading_all_but(&root)),
        ..Grant::default()
    })]);
    let engine = crate::boot::test_transport_under(stack);
    let (tx, rx) = channel();
    let recorder = crate::record::Emitter::none();
    recorder.attach(Box::new(crate::bus::FleetSink {
        id: AgentId::new(0),
        tx: tx.downgrade(),
        meter: crate::bus::UsageMeter::default(),
    }));
    let applier = Arc::new(super::surface::SurfaceApplier::new(recorder));
    let outcome = run_shell(
        &engine,
        "turn 1",
        &format!("let never_bound = 1\nuse '{path}'"),
        30,
        applier.clone(),
        Some(&SessionScope::default().child()),
    )
    .expect("an identity engine never disconnects");
    let ral_core::protocol::Report::Static {
        rendered, trail, ..
    } = outcome
    else {
        panic!("a denied module read must reject the source before evaluation")
    };
    assert_eq!(trail.len(), 1, "the check records its one refused read");
    let event = Observation::decode(&trail[0]).expect("an encoded observation");
    assert_eq!(event.site.script.as_ref(), "turn 1");
    assert_eq!(event.site.line, 2);
    let Observed::Check(check) = &event.what else {
        panic!("a refused read records a capability check")
    };
    assert_eq!(check.resource, ral_core::fact::Resource::Fs);
    assert_eq!(check.fields.get("op").map(String::as_str), Some("read"));
    assert_eq!(check.fields.get("path"), Some(&path));
    report::record_trail(&trail, applier.as_ref());
    assert_eq!(observations(&crate::bus::drain_records(&rx)), [event.what]);
    assert!(report::rejection(&rendered).contains("no command ran"));
    assert!(
        !ral_core::carrier::Transport::completion_names(&engine)
            .expect("an identity engine answers")
            .bindings
            .iter()
            .any(|bound| bound == "never_bound")
    );
}

// ── `user_json` ──────────────────────────────────────────────────────
//
// The reply projection's policy table, one case per `FOValue` variant.

#[test]
fn user_json_bytes_become_a_base64_string() {
    let bytes = FOValue::Bytes {
        value: b"hi".to_vec(),
    };
    assert_eq!(super::user_json(&bytes), r#""aGk=""#);
}

#[test]
fn user_json_variant_with_payload_becomes_a_label_keyed_object() {
    let v = FOValue::Variant {
        label: "some".into(),
        payload: Some(FOValue::Int { value: 3 }.into()),
    };
    assert_eq!(super::user_json(&v), r#"{"some":3}"#);
}

#[test]
fn user_json_payload_less_variant_becomes_the_bare_label_string() {
    let v = FOValue::Variant {
        label: "none".into(),
        payload: None,
    };
    assert_eq!(super::user_json(&v), r#""none""#);
}

#[test]
fn user_json_renders_a_deep_reply_on_a_small_stack() {
    use ral_core::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};
    on_a_small_stack(|| {
        let json = super::user_json(&deep_mixed(DEPTH));
        assert!(json.starts_with(r#"{"duplicate":1,"duplicate":[{"nested":"#));
    });
}

/// The self layer in the kernel, on Linux: exarch's own binary (the test
/// binary, supplied explicitly) is refused directly, by a name resolving to it and
/// through `sh -c`, while a bundled tool still runs.  The binary's directory is
/// admitted by an extension, so only the self layer can refuse it.
#[cfg(target_os = "linux")]
mod self_layer {
    use super::*;
    use ral_core::authority::grant::value::{ExecTable, Target};
    use ral_core::authority::policy::GrantStack;
    use ral_core::environ::EnvVars;

    struct Fixture {
        dir: tempfile::TempDir,
        exe: String,
        link: String,
        cwd: std::path::PathBuf,
        extend: std::path::PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = scratch_dir("self-layer");
        let exe = std::fs::canonicalize(std::env::current_exe().expect("test binary"))
            .expect("the test binary exists");
        let link = dir.path().join("elsewhere");
        std::os::unix::fs::symlink(&exe, &link).expect("symlink to exarch");
        let root = dir.path().to_string_lossy().into_owned();
        let extend = dir.path().join("extend.ral");
        std::fs::write(
            &extend,
            format!(
                "return [exec: [allow: [`dir `absolute {}]], fs: [read: [`absolute {root}], write: [`absolute {root}]]]\n",
                ral_core::path::shown(exe.parent().expect("a directory"))
            ),
        )
        .expect("extension file");
        Fixture {
            exe: exe.to_string_lossy().into_owned(),
            link: link.to_string_lossy().into_owned(),
            cwd: dir.path().to_path_buf(),
            extend,
            dir,
        }
    }

    fn run(stack: &GrantStack, cmd: &str) -> ToolResult {
        run_shell_direct(
            &crate::boot::test_transport_under(stack.clone()),
            cmd,
            20,
            &crate::record::Emitter::none(),
        )
    }

    fn refuses_exarch(proof: &Confining, f: &Fixture, stack: &GrantStack) {
        let control = enforcement_output(&run(stack, "/bin/sh -c 'echo Usage'"));
        for cmd in [
            format!("{} --help", f.exe),
            format!("{} --help", f.link),
            format!("/bin/sh -c '{} --help'", f.exe),
        ] {
            let out = enforcement_output(&run(stack, &cmd));
            denied(proof, &control, &out, "Usage");
        }
    }

    fn bundled_tool_runs(proof: &Confining, f: &Fixture, stack: &GrantStack) {
        let (from, to) = (f.dir.path().join("from"), f.dir.path().join("to"));
        std::fs::write(&from, "x").expect("source file");
        let r = run(
            stack,
            &format!(
                "mv {} {}; echo ok",
                ral_core::path::shown(&from),
                ral_core::path::shown(&to)
            ),
        );
        admitted(proof, &enforcement_output(&r), "ok");
        assert!(to.exists(), "mv moved the file");
    }

    fn reasonable(f: &Fixture) -> GrantStack {
        let scratch = f.cwd.join("scratch");
        let crate::policy::Invocation { stack, .. } = crate::policy::for_invocation(
            &ral_core::path::CwdPath::new(f.cwd.clone()).expect("fixture cwd"),
            &scratch.to_string_lossy(),
            "reasonable",
            Some(&f.extend),
            &[],
            Some(std::path::Path::new(&f.exe)),
        )
        .expect("reasonable composes");
        stack
    }

    /// The extension admits exarch's own directory, so only the self layer
    /// refuses it.
    #[test]
    fn exarch_is_refused_in_a_reasonable_session() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        refuses_exarch(&proof, &f, &reasonable(&f));
    }

    #[test]
    #[cfg_attr(
        ctor_without_argv,
        ignore = "bundled tools need std's argv, absent in musl constructors"
    )]
    fn a_bundled_tool_runs_in_a_reasonable_session() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        bundled_tool_runs(&proof, &f, &reasonable(&f));
    }

    /// A spawned child's `Base` or `Restrict` layer is pushed without passing
    /// through `for_invocation`, and still sits above the self layer.
    #[test]
    fn a_spawned_child_inherits_the_self_layer() {
        ral_core::require_landlock!(1);
        let proof = ral_core::require_confinement!();
        let f = fixture();
        let parent = reasonable(&f);
        let scratch = f.cwd.join("scratch");
        let resolver = ral_core::authority::grant::freeze::GrantResolver::at(
            EnvVars::new(),
            ral_core::path::CwdPath::new(f.cwd.clone()).expect("the fixture cwd is absolute"),
        )
        .with_scratch(Some(scratch.to_string_lossy()));
        let dir = |path: &str| Target::Dir(ral_core::test_helper::absolute(path));
        let exe_dir = std::path::Path::new(&f.exe).parent().expect("a directory");
        // `/bin` for the control's shell: only the self layer refuses exarch.
        let restriction = Grant {
            exec: Some(ExecTable {
                allow: vec![dir(&exe_dir.to_string_lossy()), dir("/bin")],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        for grant in [
            ral_core::SpawnGrant::Profile("reasonable".into()),
            ral_core::SpawnGrant::Restrict(restriction),
        ] {
            let layer = grant
                .resolve(crate::policy::resolve_profile, &resolver)
                .expect("the grant resolves");
            let mut child = parent.clone();
            child.push(layer);
            refuses_exarch(&proof, &f, &child);
        }
    }
}

/// The indented code block in prompt text `md` that opens with `first`,
/// dedented: so a test runs the snippet the model is shown, not a copy.
fn prompt_snippet(md: &str, first: &str) -> String {
    let block: Vec<&str> = md
        .lines()
        .skip_while(|l| l.trim_start() != first)
        .take_while(|l| l.starts_with("    "))
        .map(|l| &l[4..])
        .collect();
    assert!(!block.is_empty(), "no code block opening with {first:?}");
    block.join("\n")
}

/// Each edit scheme's grep idiom runs as printed: one search, then its
/// mode's reader around every hit, in one turn.
#[test]
fn the_prompt_grep_idioms_run() {
    let engine = fresh();
    let scratch = scratch_dir("grep-idioms");
    let tmp = scratch
        .path()
        .canonicalize()
        .expect("canonical scratch dir");
    std::fs::create_dir_all(tmp.join("src")).expect("create src");
    std::fs::write(tmp.join("src").join("a.rs"), "x\nfn parse_a() {}\ny\n").expect("write a");
    let root = shown(&tmp);
    let first = "let hits = grep-files #'fn parse_'# src";
    for (md, witnessed) in [
        (include_str!("../../data/edit-hash.md"), true),
        (include_str!("../../data/edit-replace.md"), false),
    ] {
        let r = run_once(
            &engine,
            &format!("cd '{root}'\n{}", prompt_snippet(md, first)),
        );
        assert_eq!(
            r.exit,
            0,
            "the idiom must run; stderr was {:?}",
            String::from_utf8_lossy(&r.stderr)
        );
        let value = r.value.expect("the idiom answers with a record");
        assert!(
            value.contains("total: 1") && value.contains("fn parse_a() {}"),
            "one hit, read back in context: {value}"
        );
        assert_eq!(
            value.contains("hash: "),
            witnessed,
            "only the hash scheme's reader carries witnesses: {value}"
        );
    }
}
