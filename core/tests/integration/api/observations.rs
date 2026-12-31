//! `surface` forwards values unchanged. Redirects and external commands emit
//! observation records. Pipeline and standalone commands must agree on when
//! they emit a record and how it represents argv.

use crate::common::prelude;
#[cfg(unix)]
use crate::common::{Recorder, check_fields, commands, facts, field, run_recorded, under_grant};

#[cfg(unix)]
use ral_core::View;
use ral_core::data::FOValue;
use ral_core::data::datum::untag;
use ral_core::io::terminal::TerminalState;
#[cfg(unix)]
use ral_core::protocol::CapturePolicy;
use ral_core::protocol::Run;
use ral_core::shell::boot::{Builtins, boot_shell};
#[cfg(unix)]
use ral_core::shell::run::RunReport;
use ral_core::shell::run::RunRequest;
use ral_core::shell::runtime::Shell;
#[cfg(unix)]
use ral_core::shell::runtime::{Observation, Settled};
use ral_core::source::SourceOrigin;
#[cfg(unix)]
use ral_core::test_helper::fresh_shell;
use ral_core::{EventSink, SurfaceSink, Surfaced, Value};
use std::sync::{Arc, Mutex};

/// Install the host's `surface` builtin.
fn host_shell() -> Shell {
    boot_shell(
        TerminalState::default(),
        prelude(),
        &Builtins {
            statics: vec![ral_core::shell::builtins::SURFACE_BUILTIN],
            captured: Vec::new(),
        },
        ral_core::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline")
}

/// A sink that records every surfaced value.
struct RawRecorder(Arc<Mutex<Vec<Surfaced>>>);

impl EventSink for RawRecorder {
    fn emit(&self, ev: Surfaced, _: &ral_core::process::Scope) {
        self.0.lock().unwrap().push(ev);
    }
}

/// A fresh recording sink plus the shared buffer the test inspects.
fn recording() -> (Arc<Mutex<Vec<Surfaced>>>, SurfaceSink) {
    let log: Arc<Mutex<Vec<Surfaced>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: SurfaceSink = Arc::new(RawRecorder(Arc::clone(&log)));
    (log, sink)
}

/// The variant the body constructs reaches the installed sink as it is, and
/// `surface` returns unit with a sink or without.
#[test]
fn surface_forwards_the_event_to_the_sink() {
    let mut shell = host_shell();
    let (log, sink) = recording();
    for surface in [None, Some(sink)] {
        let out = shell
            .run(RunRequest {
                surface,
                ..RunRequest::from(Run::foreground(
                    "surface $[`meter [done: 1, label: \"tasks\"]]",
                    SourceOrigin::named("<test>"),
                ))
            })
            .expect_ran()
            .into_settled();
        assert_eq!(out.expect("surface should succeed"), Value::UNIT);
    }
    let events = log.lock().unwrap().clone();
    // Core's own observations share the sink.
    let surfaced: Vec<_> = events
        .iter()
        .filter_map(|ev| match ev {
            Surfaced::Script(value) => Some(value),
            _ => None,
        })
        .collect();
    let [event] = surfaced[..] else {
        panic!("exactly one event surfaced: {surfaced:?}");
    };
    let Some(("meter", Some(payload))) = untag(event) else {
        panic!("expected the meter: {event:?}");
    };
    assert_eq!(payload.field("done").and_then(FOValue::as_int), Some(1));
    let label = payload.field("label").and_then(FOValue::as_str);
    assert_eq!(label, Some("tasks"));
}

/// Extract the fact from the sole observation tagged `kind` in `events`.
#[cfg(unix)]
fn single_observation(events: &[Value], kind: &str) -> Value {
    let mut facts = facts(events, kind);
    assert_eq!(
        facts.len(),
        1,
        "exactly one {kind} observation must fire, got {events:?}"
    );
    facts.remove(0).0
}

/// [`run_recorded`] with the sink always installed: several I/O operations
/// (a failed exec, an aborted write) emit their event *and* report an error.
#[cfg(unix)]
fn run_observed(shell: &mut Shell, source: &str) -> (Settled<Value>, Vec<Value>) {
    run_recorded(shell, source, true)
}

#[cfg(unix)]
fn s(v: &str) -> Value {
    Value::string(v)
}

// ── WRITE ────────────────────────────────────────────────────────────────
//
// A write's images are read through the handles the redirect opened — the
// staging file, the target's own object — so a name replaced while the body
// runs cannot change what is reported.

#[cfg(unix)]
fn some(bytes: &[u8]) -> Value {
    Value::variant("some", Some(Value::bytes(bytes)))
}

/// Run `script` against a fresh directory holding `f` as `old`, `{d}` in the
/// script naming the directory, and return the directory with the one write
/// observation.
#[cfg(unix)]
fn write_over(old: &[u8], script: &str) -> (tempfile::TempDir, Value) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::write(dir.join("f"), old).unwrap();
    let mut shell = fresh_shell();
    let (result, events) = run_observed(
        &mut shell,
        &script.replace("{d}", &dir.display().to_string()),
    );
    result.expect("the write should settle");
    (tmp, single_observation(&events, "write"))
}

/// The after-image of `>` is what ral wrote into the staging file, though
/// another file has taken the staging name by the commit.
#[cfg(unix)]
#[test]
fn an_atomic_writes_after_image_is_read_from_the_staging_handle() {
    let (_tmp, m) = write_over(
        b"old\n",
        "/bin/sh -c 'cd {d}; echo wrote; for s in .ral-write-*; do rm $s; echo substitute > $s; done' > '{d}/f'",
    );
    assert_eq!(field(&m, "new-bytes"), Some(some(b"wrote\n")));
    assert_eq!(field(&m, "old-bytes"), Some(some(b"old\n")));
}

/// Both images of `>>` are read through the handle derived from the held
/// leaf, though another file has taken the leaf's name by the settle.
#[cfg(unix)]
#[test]
fn a_streaming_appends_images_are_read_from_the_derived_reader() {
    let (tmp, m) = write_over(
        b"old\n",
        "/bin/sh -c 'echo new; echo other > {d}/g; mv {d}/g {d}/f' >> '{d}/f'",
    );
    assert_eq!(field(&m, "old-bytes"), Some(some(b"old\n")));
    assert_eq!(field(&m, "new-bytes"), Some(some(b"old\nnew\n")));
    let dir = tmp.path().canonicalize().unwrap();
    assert_eq!(std::fs::read(dir.join("f")).unwrap(), b"other\n");
}

/// A file the user may not read has no before-image, and is written all the
/// same.
#[cfg(target_os = "linux")]
#[test]
fn a_write_to_an_unreadable_file_lands_with_no_before_image() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: running as root");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let target = dir.join("f");
    std::fs::write(&target, b"old\n").unwrap();
    std::fs::set_permissions(&target, PermissionsExt::from_mode(0o200)).unwrap();
    let mut shell = fresh_shell();
    let (result, events) = run_observed(
        &mut shell,
        &format!("/bin/echo new > '{}'", target.display()),
    );
    result.expect("a 0200 file is writable");
    let m = single_observation(&events, "write");
    assert_eq!(field(&m, "old-bytes"), Some(Value::variant("none", None)));
    std::fs::set_permissions(&target, PermissionsExt::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new\n");
}

/// A file the walk cannot hold is stated, and a stated leaf is not staged
/// over: the write is refused and the file is left as it was.
#[cfg(target_os = "macos")]
#[test]
fn a_write_to_a_file_the_walk_cannot_hold_is_refused_and_leaves_it() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: running as root");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let target = dir.join("f");
    std::fs::write(&target, b"old\n").unwrap();
    std::fs::set_permissions(&target, PermissionsExt::from_mode(0o200)).unwrap();
    let mut shell = fresh_shell();
    let (result, _events) = run_observed(
        &mut shell,
        &format!("/bin/echo new > '{}'", target.display()),
    );
    assert!(result.is_err(), "a stated leaf is not staged over");
    std::fs::set_permissions(&target, PermissionsExt::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"old\n");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "nothing staged"
    );
}

#[cfg(unix)]
fn run_fresh(source: &str, sink: bool) -> (Settled<Value>, Vec<Value>) {
    run_recorded(&mut fresh_shell(), source, sink)
}

#[cfg(unix)]
fn command_facts(observations: &[Value]) -> Vec<Value> {
    facts(observations, "command")
        .into_iter()
        .map(|(fact, _)| fact)
        .collect()
}

/// The trail `audit { … }` returns, as the same observation records the sink
/// would have received.
#[cfg(unix)]
fn trail_of(report: &Value) -> Vec<Value> {
    let Some(trail) = field(report, "trail") else {
        panic!("audit returns a record with a trail, got {report:?}");
    };
    match trail.view() {
        View::List(items) => items.iter().cloned().collect(),
        other => panic!("audit's report carries a trail list, got {other:?}"),
    }
}

/// The three fields a reader of a command fact judges it by.
#[cfg(unix)]
fn shape(fact: &Value) -> (Option<Value>, Option<Value>, Option<Value>) {
    (
        field(fact, "argv"),
        field(fact, "origin"),
        field(fact, "status"),
    )
}

/// A pipeline's head reports what the same command reports alone, its full
/// argv included, to the trail always and to a sink when there is one.
#[cfg(unix)]
#[test]
fn a_pipeline_stage_and_a_standalone_run_report_the_same_command() {
    for sink in [false, true] {
        let facts_of = |body: &str, count: usize| {
            let (report, events) = run_fresh(&format!("audit {{ {body} }}"), sink);
            let trail = command_facts(&trail_of(&report.expect("the audited run succeeds")));
            assert_eq!(
                trail.len(),
                count,
                "each command enters the trail once: {body}"
            );
            let surfaced = command_facts(&events).len();
            assert_eq!(
                surfaced,
                if sink { count } else { 0 },
                "sink={sink}: {body}"
            );
            shape(&trail[0])
        };
        let alone = facts_of("/bin/echo hi", 1);
        assert_eq!(facts_of("/bin/echo hi | /bin/cat", 2), alone);
        let want = (
            Some(Value::list(vec![s("/bin/echo"), s("hi")])),
            Some(Value::variant("external", None)),
            Some(Value::int(0)),
        );
        assert_eq!(alone, want);
    }
}

#[cfg(unix)]
#[test]
fn nested_pipelines_publish_each_fact_once_and_keep_the_whole_trail() {
    let (report, events) = run_fresh("audit { /bin/echo hi | !{ /bin/cat | /bin/cat } }", true);
    let report = report.expect("nested pipelines succeed");
    let trail = trail_of(&report);
    assert_eq!(command_facts(&trail).len(), 3);
    assert_eq!(command_facts(&events).len(), 3);
    assert!(trail.iter().all(|fact| events.contains(fact)));
}

/// A worker's fact reaches the sink as it happens and the run's trail when its
/// gather ends, once each, under the run's capture policy.
#[cfg(unix)]
#[test]
fn a_workers_fact_is_surfaced_and_trailed_once_under_the_runs_policy() {
    let log: Arc<Mutex<Vec<Value>>> = Arc::default();
    let report = fresh_shell().run(RunRequest {
        surface: Some(Arc::new(Recorder(Arc::clone(&log)))),
        ..RunRequest::from(Run {
            trail: Some(CapturePolicy::Off),
            ..Run::captured(
                "both { /bin/echo a; return () } { /bin/echo b; return () }",
                SourceOrigin::named("<test>"),
            )
        })
    });
    let RunReport::Ran { trail, .. } = report else {
        panic!("the source compiles");
    };
    let trail: Vec<Value> = trail.into_iter().map(Value::from_datum).collect();
    let kept = commands(&trail);
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|c| c.stdout.as_slice().is_empty()));
    let surfaced = log.lock().unwrap();
    assert_eq!(command_facts(&surfaced).len(), 2);
    assert!(trail.iter().all(|fact| surfaced.contains(fact)));
}

#[cfg(unix)]
#[test]
fn audit_retention_preserves_pipeline_traffic_and_reports_the_cut() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.bin");
    let bytes: Vec<u8> = (0..=255).cycle().take(1024 * 1024 + 4096).collect();
    std::fs::write(&path, &bytes).unwrap();
    let source = format!("audit {{ /bin/cat '{}' | /usr/bin/wc -c }}", path.display());
    let (report, events) = run_fresh(&source, true);
    let trail = trail_of(&report.expect("the pipeline succeeds past the retention limit"));
    let commands = commands(&trail);
    assert_eq!(commands.len(), 2);
    assert_eq!(command_facts(&events).len(), 2);
    assert!(trail.iter().all(|fact| events.contains(fact)));
    let producer = &commands[0];
    assert_eq!(producer.stdout.as_slice(), &bytes[..1024 * 1024]);
    assert_eq!(producer.stdout_total.0, bytes.len() as u64);
    let count = std::str::from_utf8(&commands[1].stdout).unwrap().trim();
    assert_eq!(count.parse::<usize>().unwrap(), bytes.len());
    assert_eq!(commands[1].stdout_total.0, commands[1].stdout.len() as u64);
}

/// A refused external is one check fact, alone or as a direct stage: the
/// same fields at the same site, both on the sink, and no argv among them.
#[cfg(unix)]
#[test]
fn a_refused_stage_reports_the_same_check_as_a_refused_standalone_run() {
    let (alone_result, alone_events) = run_fresh(&under_grant("/bin/echo hi"), true);
    let (staged_result, staged_events) = run_fresh(&under_grant("/bin/echo hi | /bin/cat"), true);
    assert!(alone_result.is_err() && staged_result.is_err());
    let alone = facts(&alone_events, "check");
    let staged = facts(&staged_events, "check");
    assert_eq!(alone.len(), 1, "one refusal, one check: {alone_events:?}");
    assert_eq!(
        staged, alone,
        "a direct stage's refusal must be the standalone's"
    );
    assert!(field(&check_fields(&alone[0].0), "args").is_none());
}

/// A direct stage that `prepare`'s vetting refuses never spawned, and still
/// leaves its one `Command` record, carrying the refusal.
#[cfg(unix)]
#[test]
fn a_direct_stage_refused_by_vetting_leaves_one_command_record() {
    // A decoded list defers argv validation to the run.
    let (result, events) = run_fresh(
        "let xs = /bin/echo '[1, 2, 3]' | from-json; /bin/echo hi | /usr/bin/printf $xs",
        true,
    );
    assert!(result.is_err());
    let commands = commands(&events);
    let printf = |command: &&ral_core::fact::Command| command.argv[0] == "/usr/bin/printf";
    let refused: Vec<_> = commands.iter().filter(printf).collect();
    let [command] = refused.as_slice() else {
        panic!("one record for the refused stage, got {commands:?}");
    };
    assert_ne!(command.status, 0);
    assert!(
        command
            .error
            .as_deref()
            .is_some_and(|e| e.contains("cannot pass a list")),
        "{command:?}"
    );
}

/// `f` in two directories is two files: each write says where its path is read,
/// though the body under the outer redirect has moved on.
#[cfg(unix)]
#[test]
fn an_observation_says_the_directory_it_was_made_in() {
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Observed;
    let tmp = tempfile::tempdir().unwrap();
    let outer = tmp.path().canonicalize().unwrap();
    let inner = outer.join("sub");
    std::fs::create_dir(&inner).unwrap();
    let script = format!(
        "cd '{}'; !{{ cd sub; /bin/echo a > f }} > f",
        outer.display()
    );
    let (result, events) = run_observed(&mut fresh_shell(), &script);
    result.expect("the writes should settle");
    let seen: Vec<_> = events
        .iter()
        .map(|event| Observation::decode(&FOValue::try_from(event).unwrap()).unwrap())
        .map(|seen| match seen.what {
            Observed::Command(_) => ("command", seen.dir),
            Observed::Write(_) => ("write", seen.dir),
            what => panic!("only the command and the writes, got {what:?}"),
        })
        .collect();
    let at = |dir: &std::path::Path| dir.display().to_string();
    assert_eq!(
        seen,
        [
            ("write", at(&inner)),
            ("command", at(&inner)),
            ("write", at(&outer)),
        ]
    );
}

/// A redirect that opened a file is observed, though its name would be the
/// discard device's where its body went; one onto the device is not.
#[cfg(unix)]
#[test]
fn a_write_is_the_file_it_opened_not_where_its_body_went() {
    let tmp = tempfile::tempdir().unwrap();
    let script = format!(
        "cd '{}'; !{{ cd /dev; /bin/echo a }} > null",
        tmp.path().display()
    );
    let (result, events) = run_observed(&mut fresh_shell(), &script);
    result.expect("the write should settle");
    assert_eq!(std::fs::read(tmp.path().join("null")).unwrap(), b"a\n");
    single_observation(&events, "write");
    let (result, events) = run_observed(&mut fresh_shell(), "cd /dev; /bin/echo a > null");
    result.expect("the discard device takes anything");
    assert_eq!(facts(&events, "write").len(), 0, "{events:?}");
}
