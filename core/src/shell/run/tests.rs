use super::*;
use crate::authority::grant::value::{Grant, Item, Side, Target, listed};
use crate::fact::Observed;
use crate::fact::Reason;
use crate::process::cancel::TestClock;
use crate::process::{CancelCause, RootCause};
use crate::protocol::{Report, RunResult};
use crate::shell::runtime::{
    BindingLease, Break, CapturePolicy, DefaultPolicy, HookName, HookSignature,
};
use crate::source::{FileId, SourceOrigin};
use crate::test_helper::{
    SLEEP, absolute, core_runtime, core_shell, eventually, fresh_shell, layer, process_cwd, real,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn captured(program: impl Into<Program>) -> Run {
    Run::captured(program, SourceOrigin::named("<test>"))
}

fn shell_on(runtime: crate::Runtime) -> Shell {
    Shell::fresh(runtime.into(), process_cwd(), true)
}

/// Install `name`, a builtin running `act` inside whichever run calls it.
pub(crate) fn install_act(
    runtime: &mut crate::Runtime,
    name: &'static str,
    act: impl Fn(&Mooring, &mut Shell) + Send + Sync + 'static,
) {
    install_body(runtime, name, move |mooring, shell| {
        act(mooring, shell);
        Ok(Value::UNIT)
    });
}

fn install_halting_act(
    runtime: &mut crate::Runtime,
    name: &'static str,
    halt: impl Fn(&Mooring) -> Break + Send + Sync + 'static,
) {
    install_body(runtime, name, move |mooring, _| Err(halt(mooring)));
}

fn install_body(
    runtime: &mut crate::Runtime,
    name: &'static str,
    body: impl Fn(&Mooring, &mut Shell) -> Settled<Value> + Send + Sync + 'static,
) {
    use crate::typecheck::builtins::{pure, thunk};
    let entry = crate::builtin::BuiltinEntry::new(
        name.into(),
        |_| thunk(pure(crate::ty::Ty::unit())),
        "test-only: act from inside the run.",
        crate::builtin::BuiltinBody::Captured(Arc::new(move |_, mooring, shell| {
            body(mooring, shell)
        })),
    );
    runtime.install_captured_builtins(&vec![entry].into());
}

/// How a run ended, in words.
pub(crate) fn verdict(ending: &End) -> String {
    match ending {
        End::Ok(value) => value.to_string(),
        End::Err(error) => error.describe(),
        End::Exited(code) => format!("exit {code}"),
        End::Stopped(stop) => format!("{:?}", stop.cause),
        End::Panic(text) => format!("panic: {text}"),
    }
}

/// The [`verdict`] on `run` and what it wrote to each stream.
fn played(shell: &mut Shell, run: Run) -> (String, Streams<String>) {
    let RunReport::Ran {
        ending, captured, ..
    } = shell.run(run)
    else {
        panic!("valid source must reach evaluation")
    };
    let written = captured.map_or_else(Streams::default, |captured| {
        captured.map(|kept| String::from_utf8(kept.bytes).expect("text"))
    });
    (verdict(&ending), written)
}

/// [`played`] on a new shell over `runtime`, with stdout alone.
fn ran(runtime: crate::Runtime, run: Run) -> (String, String) {
    let (verdict, written) = played(&mut shell_on(runtime), run);
    (verdict, written.stdout)
}

// ── A last run's workers ────────────────────────────────────────────────────

/// A shell whose workers can also stop and panic.
fn faulting_shell() -> Shell {
    let mut runtime = stopping_runtime();
    install_act(&mut runtime, "panic-now", |_, _| panic!("worker panic"));
    shell_on(runtime)
}

/// The last run of `src`: its verdict and streams.
fn lasted(shell: &mut Shell, src: &str) -> (String, Streams<String>) {
    let run = Run {
        last: true,
        ..captured(src)
    };
    played(shell, run)
}

#[test]
fn a_last_run_ends_as_the_worker_nothing_awaited_did() {
    for (body, ends) in [
        ("return ()", "()"),
        ("fail [status: 1, message: 'boom']", "boom"),
        ("exit 7", "exit 7"),
        ("stop", "Interrupted"),
        ("panic-now", "panic: worker panic"),
    ] {
        let src = format!("let h = spawn {{ echo late; {body} }}; echo end");
        let (verdict, written) = lasted(&mut faulting_shell(), &src);
        assert_eq!(verdict, ends, "{body}");
        // A panicked run keeps no capture.
        let kept = if body == "panic-now" {
            ""
        } else {
            "end\nlate\n"
        };
        assert_eq!(written.stdout, kept, "{body}");
        assert_eq!(written.stderr, "", "{body}");
    }
}

#[test]
fn a_last_run_takes_the_first_born_failure_and_stops_the_rest() {
    let src = "let a = spawn { fail [status: 1, message: 'first'] }; \
               let b = spawn { echo never; fail [status: 1, message: 'second'] }; echo end";
    let (verdict, written) = lasted(&mut core_shell(), src);
    assert_eq!(verdict, "first");
    assert_eq!(written.stdout, "end\n");
}

#[test]
fn a_halting_last_run_ends_as_it_halted_whatever_its_workers_did() {
    for (halt, ending) in [
        ("exit 3", "exit 3"),
        ("fail [status: 1, message: 'own']", "own"),
        ("stop", "Interrupted"),
    ] {
        let src = format!(
            "let h = spawn {{ echo late; fail [status: 1, message: 'boom'] }}; let _i = first-settled [$h]; {halt}"
        );
        let (verdict, written) = lasted(&mut faulting_shell(), &src);
        assert_eq!(verdict, ending);
        assert_eq!(written.stdout, "", "{halt}");
        assert_eq!(written.stderr, "", "{halt}");
    }
}

#[test]
fn a_last_run_leaves_a_claimed_worker_alone() {
    for claim in [
        "try { await $h } { |_| return () }",
        "try { race [$h] } { |_| return () }",
        "cancel $h",
    ] {
        let src =
            format!("let h = spawn {{ fail [status: 1, message: 'boom'] }}; {claim}; echo end");
        let (verdict, written) = lasted(&mut core_shell(), &src);
        assert_eq!((&*verdict, &*written.stderr), ("()", ""), "{claim}");
    }
}

#[cfg(unix)]
#[test]
fn a_halting_last_run_does_not_wait() {
    let started = Instant::now();
    let run = Run {
        last: true,
        ..captured(format!("let h = spawn {{ {SLEEP} 30 }}; exit 3"))
    };
    assert_eq!(played(&mut core_shell(), run).0, "exit 3");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// The wait for a server is the script's own, so its wall ends it.
#[cfg(unix)]
#[test]
fn a_wall_ends_a_last_runs_wait() {
    let run = Run {
        last: true,
        wall: Some(Duration::from_secs(1)),
        ..captured(format!("let a = spawn {{ {SLEEP} 30 }}; echo end"))
    };
    let (verdict, written) = played(&mut core_shell(), run);
    assert_eq!(verdict, "TimedOut");
    assert_eq!(written.stdout, "end\n");
}

/// A run's worker parent is a loan: a panic inside a gather gives it back.
#[test]
fn a_panic_gives_back_the_worker_parent() {
    for (last, src) in [(true, "panic-now"), (false, "gather { panic-now }")] {
        let mut shell = faulting_shell();
        let run = Run {
            last,
            ..captured(src)
        };
        assert_eq!(played(&mut shell, run).0, "panic: worker panic", "{src}");
        let next = captured("let h = spawn { return 1 }; await $h");
        assert_eq!(played(&mut shell, next).0, "1", "{src}");
    }
}

#[test]
fn a_run_that_is_not_last_does_not_wait() {
    let src = "let h = spawn 't' { echo late }; echo end";
    let (verdict, written) = played(&mut core_shell(), captured(src));
    assert_eq!(verdict, "()");
    assert_eq!(written.stdout, "end\n");
    assert_eq!(written.stderr, "");
}

// ── Checks ───────────────────────────────────────────────────────────

fn check(shell: &mut Shell, src: &str) -> RunReport {
    shell.run(captured(Program::Check(src.into())))
}

/// A stop outranks the answer of a source that never reached evaluation.
#[test]
fn a_struck_check_or_refusal_is_a_stop() {
    let under = crate::process::SessionScope::default().child();
    under.cancel(CancelCause::TimedOut);
    for program in [
        Program::Check("return 1".into()),
        Program::Check("$[1 + true]".into()),
        Program::Source("$[1 + true]".into()),
    ] {
        let run = captured(program.clone());
        let ending = core_shell().run_under(&under, run.into()).expect_ran();
        assert_eq!(verdict(&ending), "TimedOut", "{program:?}");
    }
}

#[test]
fn a_check_registers_its_source_and_binds_nothing() {
    let mut shell = core_shell();
    let before = shell.sources().next_id().0;
    let site = shell.dynamic.control.site.clone();
    let report = check(&mut shell, "let checked_only = 1");
    assert!(matches!(report, RunReport::Checked { .. }));
    assert!(shell.scope_lookup("checked_only").is_none());
    assert_eq!(shell.sources().next_id().0, before + 1);
    assert_eq!(shell.dynamic.control.site, site);
    assert_eq!(report.into_report(&shell).code(), 0);
}

#[test]
fn checks_neither_age_nor_renew_binding_leases() {
    let mut shell = core_shell();
    shell.arm_binding_lease(BindingLease {
        idle_calls: 2,
        large_binding_bytes: u64::MAX,
    });
    shell.run(captured("let aging = 1")).expect_ran();
    shell.run(captured("return 1")).expect_ran();
    for src in ["return $aging", "return $aging", "let = "] {
        check(&mut shell, src);
    }
    assert_eq!(shell.session.bindings.prune(&mut shell.env), []);
    shell.run(captured("return 1")).expect_ran();
    let pruned = shell.session.bindings.prune(&mut shell.env);
    assert!(
        matches!(pruned.as_slice(), [idle] if idle.name == "aging" && idle.idle_calls == 2),
        "{pruned:?}"
    );
    assert!(shell.env.get("aging").is_none());
}

/// Run a worker to its end, unclaimed.
fn settle_a_worker(shell: &mut Shell) {
    shell.run(captured("spawn { return 1 }")).expect_ran();
    eventually(Duration::from_secs(5), || {
        let ended = |entry: &crate::shell::runtime::WorkerEntry| entry.handle.sample().has_ended();
        shell.workers().iter().all(ended).then_some(())
    })
    .expect("the worker settles");
}

#[test]
fn checks_do_not_age_or_prune_ready_workers() {
    let mut shell = core_shell();
    shell.arm_worker_retention(2);
    settle_a_worker(&mut shell);
    shell.session.workers.sweep_retention();
    let stamped = shell.workers()[0].settled_epoch;
    assert!(stamped.is_some());
    shell.run(captured("return 1")).expect_ran();
    assert_eq!(shell.session.workers.retention_left(stamped), Some(1));
    for src in ["return 1", "let = "] {
        check(&mut shell, src);
        shell.session.workers.sweep_retention();
        assert_eq!(shell.session.workers.retention_left(stamped), Some(1));
        assert_eq!(shell.workers().len(), 1);
    }
    assert_eq!(shell.take_worker_reap_notices(), []);
    shell.run(captured("return 1")).expect_ran();
    assert!(shell.workers().is_empty());
}

/// How many texts the session keeps.
fn texts(shell: &Shell) -> usize {
    (0..shell.sources().next_id().0)
        .filter(|id| shell.sources().get(FileId(*id)).is_some())
        .count()
}

/// The report of `src`, which must fail.
fn failing(shell: &mut Shell, src: &str) -> String {
    let RunReport::Ran {
        ending, compact, ..
    } = shell.run(captured(src))
    else {
        panic!("{src} must run")
    };
    assert!(matches!(ending, End::Err(_)), "{src}: {}", verdict(&ending));
    crate::io::ansi::strip(&ending.render(compact.as_ref(), shell.exit_hints()))
}

/// Whatever still has code of a text keeps it, and a caret in it, through
/// runs that share nothing with it: a block, a member of a group, one inside
/// a value, a module's own phrase, a worker, and an error nobody has read.
#[test]
fn a_text_lives_as_long_as_its_code_or_an_error_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let module = dir.path().join("module.ral");
    std::fs::write(&module, "let kept = 1\nfail [status: 1, message: 'boom']").unwrap();
    let boom = "fail [status: 1, message: 'boom']";
    for (bind, call, line) in [
        (
            format!("let f = {{ {boom} }}"),
            "!$f",
            &*format!("let f = {{ {boom} }}"),
        ),
        (
            format!("let f = {{ |n| if $[$n == 0] {{ {boom} }} else {{ f $[$n - 1] }} }}"),
            "f $[2]",
            "if $[$n == 0]",
        ),
        (
            format!("let r = [a: [{{ {boom} }}]]"),
            "!$r[a][0]",
            "let r = [a:",
        ),
        (
            format!("let f = {{ use '{}' }}", module.display()),
            "!$f",
            boom,
        ),
        (
            format!("let w = spawn {{ {boom} }}"),
            "await $w",
            "let w = spawn",
        ),
    ] {
        let mut shell = core_shell();
        assert!(matches!(
            shell.run(captured(&*bind)).expect_ran(),
            End::Ok(_)
        ));
        for _ in 0..3 {
            shell.run(captured("let other = $[1 + 1]")).expect_ran();
        }
        let report = failing(&mut shell, call);
        assert!(
            report.contains("here") && report.contains(line),
            "{call}: {report}"
        );
    }
}

#[test]
fn a_text_goes_once_its_last_block_does() {
    let mut shell = core_shell();
    for source in ["return $[1 + 1]", "echo one command", "let n = 1"] {
        shell.run(captured(source)).expect_ran();
        assert_eq!(texts(&shell), 0, "{source}");
    }
    shell.run(captured("let f = { return 1 }")).expect_ran();
    shell.run(captured("let g = $f")).expect_ran();
    shell.run(captured("let f = 2")).expect_ran();
    assert_eq!(texts(&shell), 1, "g is f's block");
    shell.run(captured("let g = 3")).expect_ran();
    assert_eq!(texts(&shell), 0);
}

/// Workers that always overlap keep no dead text between them.
#[test]
fn a_running_worker_pins_no_text_for_the_session() {
    let mut shell = core_shell();
    for n in 0..6 {
        let worker = format!("let w{} = spawn {{ {SLEEP} 30 }}", n % 2);
        shell.run(captured(worker)).expect_ran();
        shell.run(captured("return 1")).expect_ran();
        assert!(texts(&shell) <= 2, "round {n}: {}", texts(&shell));
    }
    shell.session.workers.cancel_all();
}

/// A run within a run sweeps nothing: the outer one names its text by id.
#[test]
fn a_nested_run_leaves_the_outer_its_text() {
    let mut runtime = core_runtime();
    install_act(&mut runtime, "nest", |_, shell| {
        shell.run(captured("return 1")).expect_ran();
    });
    let report = failing(
        &mut shell_on(runtime),
        "let x = 1\nnest\nfail [status: 1, message: 'boom']",
    );
    assert!(report.contains("here"), "{report}");
}

#[test]
fn a_root_is_registered_before_its_modules_and_never_registered_twice() {
    let dir = tempfile::tempdir().unwrap();
    let module = dir.path().join("module.ral");
    std::fs::write(&module, "let answer = 7").unwrap();
    let src = format!("let m = use '{}'; return $m[answer]", module.display());
    for program in [Program::Source(src.clone()), Program::Check(src.clone())] {
        let mut shell = core_shell();
        let root = shell.sources().next_id();
        let report = shell.run(captured(program));
        assert!(!matches!(report, RunReport::Static { .. }));
        assert_eq!(shell.sources().next_id().0, root.0 + 2);
        assert_eq!(texts(&shell), 0, "no block was bound");
    }
    // A run sweeps what it registered, so the order shows in a compile alone.
    let mut shell = core_shell();
    let root = shell.sources().next_id();
    let scope = shell.scope().clone();
    let origin = SourceOrigin::named("<test>");
    assert!(compile_run(&mut shell, &src, &origin, &scope).is_ok());
    let text = |id| shell.sources().get(id).unwrap().as_str();
    assert_eq!(text(root), src);
    assert_eq!(text(FileId(root.0 + 1)), "let answer = 7");
}

#[test]
fn compile_time_refusals_keep_their_site_and_trail_on_both_programs() {
    let dir = tempfile::tempdir().unwrap();
    let path = real(dir.path()).as_path().join("denied.ral");
    std::fs::write(&path, "let secret = 1").unwrap();
    let src = format!("\nuse '{}'", path.display());
    let trailed = |program| Run {
        trail: Some(CapturePolicy::Off),
        ..captured(program)
    };
    for program in [Program::Source(src.clone()), Program::Check(src)] {
        let mut shell = core_shell();
        shell.push_session_capabilities(layer(Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(&path)]),
                ..Side::default()
            },
        }));
        let report = shell.run(trailed(program));
        let RunReport::Static { trail, .. } = &report else {
            panic!("a denied module must fail before evaluation")
        };
        assert!(
            trail.iter().any(|observation| {
                matches!(observation.what, Observed::Check(_))
                    && observation.site.script.as_ref() == "<test>"
                    && observation.site.line == 2
            }),
            "the refusal must be stamped at `use`: {trail:?}"
        );
        let recorded = trail.len();
        assert!(matches!(
            report.into_report(&shell),
            Report::Static { trail, .. } if trail.len() == recorded
        ));
        assert!(matches!(
            shell.run(trailed(Program::Check("return 1".into()))),
            RunReport::Checked { trail } if trail.is_empty()
        ));
    }
}

// ── Hooks ────────────────────────────────────────────────────────────

/// Bind the block `src` and register it as hook `name` under `policy`.
fn register(shell: &mut Shell, name: &HookName, src: &str, policy: DefaultPolicy) {
    shell
        .run(captured(format!("let hook_body = {src}")))
        .expect_ran();
    let body = shell.scope_lookup("hook_body").cloned().expect("bound");
    shell
        .register_hook(name.clone(), body, HookSignature::Block, policy)
        .expect("register the hook");
}

fn hook_run(name: &HookName) -> Run {
    Run {
        program: Program::Hook {
            name: name.clone(),
            args: vec![],
        },
        ..captured("")
    }
}

/// The registry only grows, so an entry per hook run would leak one per
/// prompt draw.
#[test]
fn a_hook_run_registers_no_source() {
    let mut shell = core_shell();
    let name = HookName::session("test_hook");
    register(&mut shell, &name, "{ $[1] }", DefaultPolicy::denied());
    let before = shell.sources().next_id();
    shell.run(hook_run(&name)).expect_ran();
    assert_eq!(shell.sources().next_id(), before);
}

#[test]
fn a_hook_fault_names_its_hook_at_its_origins_base() {
    let mut runtime = core_runtime();
    install_halting_act(&mut runtime, "refuse", |_| {
        Error::new(Reason::raised(std::num::NonZeroU8::MIN, "hook refused")).into()
    });
    let mut shell = shell_on(runtime);
    for (name, label) in [
        (HookName::session("prompt"), "prompt"),
        (HookName::plugin("p", "h", 0), "plugin 'p' hook 'h'"),
    ] {
        let refuse = shell.scope_lookup("refuse").expect("a native").clone();
        shell
            .register_hook(
                name.clone(),
                refuse,
                HookSignature::Block,
                DefaultPolicy::denied(),
            )
            .expect("register the hook");
        let run = Run {
            origin: SourceOrigin::named("<hook-origin>"),
            ..hook_run(&name)
        };
        let End::Err(error) = shell.run(run).expect_ran() else {
            panic!("the hook must fail")
        };
        assert_eq!(error.context(), Some(label));
        let record = error.fact(&shell);
        assert_eq!(record.frame, label);
        assert_eq!(record.site.script.as_ref(), "<hook-origin>");
        assert_eq!((record.site.line, record.site.col), (1, 1));
    }
}

#[test]
fn an_aside_hook_leaves_the_session_where_it_was() {
    let dir = tempfile::tempdir().expect("a tempdir");
    for (policy, moved) in [
        (DefaultPolicy::denied(), true),
        (DefaultPolicy::denied().aside(), false),
    ] {
        let mut shell = core_shell();
        shell.seed_cwd(crate::path::CwdPath::new(dir.path().to_path_buf()).unwrap());
        let start = shell.cwd().to_path_buf();
        let name = HookName::session("buffer-change");
        register(&mut shell, &name, "{ cd .. }", policy);
        assert_eq!(verdict(&shell.run(hook_run(&name)).expect_ran()), "()");
        assert_eq!(shell.cwd() != start, moved);
    }
}

#[test]
fn a_missing_hook_is_refused_before_evaluation() {
    let name = HookName::plugin("editor", "change", 0);
    let RunReport::Static {
        diagnostics: StaticDiagnostics::Host(error),
        ..
    } = core_shell().run(hook_run(&name))
    else {
        panic!("a missing hook must be refused")
    };
    assert_eq!(
        error.reason,
        Reason::State(Box::new(StateFailure::MissingHook(name)))
    );
}

// ── Notices at the ready boundary ────────────────────────────────────

/// Run `src` under a capturing surface sink, answering the notices it pushed.
fn surfaced_notices(shell: &mut Shell, src: &str) -> Vec<Notice> {
    #[derive(Default)]
    struct CapturingSink(Mutex<Vec<Surfaced>>);
    impl crate::shell::runtime::EventSink for CapturingSink {
        fn emit(&self, ev: Surfaced, _: &crate::process::Scope) {
            self.0.lock().unwrap().push(ev);
        }
    }
    let sink = Arc::new(CapturingSink::default());
    shell.run(RunRequest {
        surface: Some(sink.clone()),
        ..captured(src).into()
    });
    let events = sink.0.lock().unwrap();
    events
        .iter()
        .filter_map(|event| match event {
            Surfaced::Notice(notice) => Some(notice.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_ready_boundary_surfaces_a_pending_retention_reap() {
    let mut shell = core_shell();
    shell.arm_worker_retention(1);
    settle_a_worker(&mut shell);
    shell.run(captured("return 1")).expect_ran();
    let notices = surfaced_notices(&mut shell, "return 1");
    assert!(
        matches!(
            notices.as_slice(),
            [Notice::Reap(reap)] if reap.cause == crate::shell::runtime::ReapCause::Retention
        ),
        "{notices:?}"
    );
}

#[test]
fn a_ready_boundary_announces_an_idle_prune_once() {
    let mut shell = core_shell();
    shell.arm_binding_lease(BindingLease {
        idle_calls: 2,
        large_binding_bytes: u64::MAX,
    });
    let notices = ["let idle_x = 1", "return 0", "return 0", "return 0"]
        .map(|src| surfaced_notices(&mut shell, src));
    let [bound, idle, pruned, after] = &notices;
    assert!([bound, idle, after].iter().all(|n| n.is_empty()));
    assert!(
        matches!(pruned.as_slice(), [Notice::Prune(names)]
            if matches!(names.as_slice(), [name] if name.name == "idle_x")),
        "{pruned:?}"
    );
}

// ── Cancellation, asides and the wall ────────────────────────────────

/// A runtime whose `strike` and `strike-aborted` cancel the run they are in.
fn striking_runtime() -> crate::Runtime {
    let mut runtime = core_runtime();
    for (name, cause) in [
        ("strike", CancelCause::Interrupted),
        ("strike-aborted", CancelCause::Aborted),
    ] {
        install_act(&mut runtime, name, move |mooring, _| {
            mooring.home.cancel(cause);
        });
    }
    runtime
}

/// An aside's frames are siblings of the struck run's frame, off its chain.
#[test]
fn an_aside_cannot_absorb_its_callers_interrupt() {
    let mut runtime = core_runtime();
    let aside: Arc<Mutex<Option<Shell>>> = Arc::default();
    let beside = Arc::new(Mutex::new(String::new()));
    let (slot, seen) = (aside.clone(), beside.clone());
    install_act(&mut runtime, "interrupt-then-aside", move |mooring, _| {
        mooring.home.cancel(CancelCause::Interrupted);
        let taken = slot.lock().unwrap().take();
        let mut aside = taken.expect("joined before the run");
        let (verdict, _) = played(&mut aside, captured("let y = 1\nreturn $y"));
        *seen.lock().unwrap() = verdict;
    });
    let mut shell = shell_on(runtime);
    *aside.lock().unwrap() = Some(shell.join_session());
    let (verdict, _) = played(&mut shell, captured("interrupt-then-aside\nreturn $[42]"));
    assert_eq!(verdict, "Interrupted");
    assert_eq!(*beside.lock().unwrap(), "1");
}

#[test]
fn an_aside_is_stopped_by_its_own_interrupt_and_by_its_sessions_cancel() {
    let shell = shell_on(striking_runtime());
    let mut aside = shell.join_session();
    let (own, _) = played(&mut aside, captured("strike\nreturn $[1]"));
    assert_eq!(own, "Interrupted");
    shell.cancel_handle().cancel(RootCause::Cancelled);
    let (sessions, _) = played(&mut aside, captured("let y = 1\nreturn $y"));
    assert_eq!(sessions, "Cancelled");
}

/// A signal reaches only a scope that reads them, and a fresh session has none.
#[test]
fn a_session_is_deaf_to_the_ambient_causes() {
    let _serial = crate::process::cancel::REQUEST_SERIAL.lock();
    let mut runtime = core_runtime();
    install_act(&mut runtime, "raise-ambient-causes", |_, _| {
        crate::process::Ambient::Interrupt.raise();
        crate::process::Ambient::Root(RootCause::Aborted).raise();
    });
    let (verdict, _) = ran(runtime, captured("raise-ambient-causes\nreturn $[42]"));
    crate::process::cancel::clear_root_request();
    assert_eq!(verdict, "42");
}

#[test]
fn mid_script_wall_keeps_the_bindings_that_landed() {
    let mut shell = core_shell();
    let run = Run {
        wall: Some(Duration::from_millis(200)),
        ..captured(format!("let pre_wall = 1\n{SLEEP} 30\nlet post_wall = 2"))
    };
    assert_eq!(played(&mut shell, run).0, "TimedOut");
    assert!(shell.scope_lookup("pre_wall").is_some());
    assert!(shell.scope_lookup("post_wall").is_none());
}

#[test]
fn an_inheriting_run_writes_to_the_sessions_stdout_and_gives_it_back() {
    let mut shell = core_shell();
    let (sink, buffer) = new_buffer();
    shell.control_mut().io_mut().stdout = sink;
    shell.run(Run {
        io: RunIo::Inherit,
        ..captured("echo hi")
    });
    assert!(matches!(&shell.io().stdout, Sink::Buffer(b) if Arc::ptr_eq(b, &buffer)));
    assert_eq!(buffer.peek().bytes, b"hi\n");
}

// ── Panics ───────────────────────────────────────────────────────────

fn panicking_shell() -> Shell {
    let mut runtime = core_runtime();
    install_act(&mut runtime, "panic-now", |_, _| panic!("deliberate"));
    let mut shell = shell_on(runtime);
    shell.arm_binding_lease(BindingLease {
        idle_calls: 64,
        large_binding_bytes: 8,
    });
    shell
}

/// Rollback is to the run's entry, not to session birth, and spares the clock.
#[test]
fn panicking_run_reports_panic_and_rolls_back() {
    let mut shell = panicking_shell();
    shell.run(captured("let pre_panic = 1")).expect_ran();
    let before = shell.session.bindings.epoch();
    let RunReport::Ran {
        ending,
        captured: None,
        compact: None,
        ..
    } = shell.run(captured("let mid_panic = 2\npanic-now"))
    else {
        panic!("a panicking run keeps no output")
    };
    assert_eq!(verdict(&ending), "panic: deliberate");
    assert!(shell.scope_lookup("mid_panic").is_none());
    assert_eq!(shell.session.bindings.epoch(), before + 1);
    assert_eq!(played(&mut shell, captured("return $pre_panic")).0, "1");
}

#[test]
fn a_panicked_run_leaves_no_large_binding_notice() {
    let mut shell = panicking_shell();
    let src = "let big = 'a string well over eight bytes long'\npanic-now";
    assert_eq!(played(&mut shell, captured(src)).0, "panic: deliberate");
    let (_, written) = played(&mut shell, captured("return 1"));
    assert_eq!(written.stderr, "");
    assert_eq!(shell.session.bindings.leased_count(), 0);
}

#[test]
fn a_panicked_dispatch_reports_panic_and_leaves_the_next_trail_empty() {
    let mut shell = panicking_shell();
    for (src, expected) in [("panic-now", "panic: deliberate"), ("return 2", "2")] {
        let RunReport::Ran { ending, trail, .. } = shell.run(Run {
            trail: Some(CapturePolicy::Off),
            ..captured(src)
        }) else {
            panic!("{src} must reach evaluation")
        };
        assert_eq!(verdict(&ending), expected);
        assert_eq!(trail, [], "{src}");
    }
}

#[test]
fn a_stage_panic_stops_its_siblings_and_is_reraised() {
    let mut runtime = core_runtime();
    crate::shell::boot::BakedPrelude::runtime().seat(&mut runtime);
    install_act(&mut runtime, "boom", |_, _| panic!("stage panic"));
    let started = Instant::now();
    let src = "!{ each { |i| echo $i } !{range $[1] $[1000000]} } | !{ boom }";
    assert_eq!(ran(runtime, captured(src)).0, "panic: stage panic");
    assert!(started.elapsed() < Duration::from_secs(3));
}

// ── Where a runtime error says it happened ───────────────────────────

/// The report of a run that must fault, its rendering without styles.
fn fault(shell: &mut Shell, src: &str) -> (bool, String) {
    let report = shell.run(captured(src)).into_report(shell);
    let Report::Ran(RunResult {
        ending: crate::protocol::Ending::Err(_),
        rendered,
        single_command,
        ..
    }) = report
    else {
        panic!("{src:?} must fault: {report:?}")
    };
    (single_command, crate::io::ansi::strip(&rendered))
}

#[test]
fn a_lambda_faults_against_the_run_that_compiled_it() {
    let mut shell = core_shell();
    shell
        .run(captured(
            "let boom = { |x| fail [status: 1, message: 'nope'] }",
        ))
        .expect_ran();
    let (_, rendered) = fault(&mut shell, "boom 1");
    assert!(
        rendered.contains("fail [status: 1, message: 'nope'] }")
            && rendered.contains("<test>:1:18"),
        "{rendered}"
    );
}

/// A fault in a lone command is about text the user can already see.
#[test]
fn only_a_single_commands_fault_renders_without_a_caret() {
    for (src, single) in [
        ("no-such-command-xyz", true),
        ("no-such-command-xyz; true", false),
    ] {
        let (single_command, rendered) = fault(&mut core_shell(), src);
        assert_eq!(single_command, single, "{src:?}");
        assert_eq!(rendered.contains('╭'), !single, "{rendered}");
    }
}

/// Definitions compiled outside any run, so invisible to provenance.
const LIBRARY: &str = "let hidden-zero = { last [] }
let hidden-arg = { |x| last [] }
let hidden-after = { visible; last [] }
let hidden-pipe = { ^sh -c 'exit 7' | ^cat }";

#[test]
fn a_caught_error_names_and_sites_its_innermost_visible_call() {
    let mut shell = fresh_shell();
    shell
        .run(captured("let visible = { echo nested; return () }"))
        .expect_ran();
    crate::shell::evaluator::run_source(LIBRARY, &mut shell).expect("the library compiles");
    let before = shell.dynamic.control.site.clone();
    for (setup, body, frame, at) in [
        ("", "last []", "last", (2, 7)),
        ("let _last = $last", "_last []", "_last", (2, 7)),
        ("let f = { |x| return $x }", "f 1; last []", "last", (2, 12)),
        (
            "let _boom = { |x| fail [status: 1, message: 'nope'] }",
            "_boom 1",
            "fail",
            (1, 19),
        ),
        (
            "let xs = $[[1]]",
            "let _ = return $xs[3]; fail [status: 1, message: no]",
            "index",
            (2, 22),
        ),
        (
            "let f = { |xs| return $xs[3] }",
            "let _ = f $[[1]]; fail [status: 1, message: no]",
            "index",
            (1, 23),
        ),
        ("", "hidden-zero", "hidden-zero", (2, 7)),
        ("", "hidden-arg 0", "hidden-arg", (2, 7)),
        ("", "hidden-after", "hidden-after", (2, 7)),
        ("let alias = $hidden-zero", "alias", "alias", (2, 7)),
        ("let alias = $hidden-arg", "alias 0", "alias", (2, 7)),
        // A function ending in a call that still wants an argument places it there.
        ("let h = { |x| echo once; last }", "h 1 []", "last", (1, 26)),
        #[cfg(unix)]
        (
            "",
            "let _ = !{ ^sh -c 'exit 7' | ^cat }; fail [status: 1, message: no]",
            "sh",
            (2, 18),
        ),
        #[cfg(unix)]
        (
            "",
            "let _ = hidden-pipe; fail [status: 1, message: no]",
            "hidden-pipe",
            (2, 15),
        ),
    ] {
        let src = format!("{setup}\ntry {{ {body} }} {{ |e| return $e }}");
        let End::Ok(value) = shell.run(captured(src)).expect_ran() else {
            panic!("the handler returns the record of `{body}`")
        };
        let data = crate::data::FOValue::try_from(&value).expect("a record is plain data");
        let record = <crate::fact::ErrorRecord as crate::data::datum::Datum>::decode(&data)
            .expect("an error record");
        assert_eq!(record.frame, frame, "{body}");
        assert_eq!(record.site.script.as_ref(), "<test>", "{body}");
        assert_eq!((record.site.line, record.site.col), at, "{body}");
        assert_eq!(shell.dynamic.control.site, before, "{body}");
    }
}

/// `body` recurs to 0 from `n` on a stack of `limit` frames.
fn recurse(limit: usize, body: &str, n: u32) -> String {
    let mut shell = core_shell();
    shell.set_stack_limit(limit);
    let before = shell.dynamic.control.site.clone();
    let src = format!(
        "let loop = {{ |n| if $[$n == 0] {{ return $[0] }} else {{ {body} }} }}\nloop $[{n}]"
    );
    let (verdict, _) = played(&mut shell, captured(src));
    assert_eq!(shell.dynamic.control.site, before, "{body}");
    verdict
}

#[test]
fn visible_tail_calls_keep_a_bounded_stack_and_restore_the_register() {
    for step in [
        "loop $[$n - 1]",
        "fail [status: 1, message: x] ? loop $[$n - 1]",
        "case `go $[$n - 1] [`go: { |m| loop $m }]",
        "let m = $[$n - 1]; loop $m",
    ] {
        assert_eq!(recurse(8, step, 1000), "0", "{step}");
    }
}

#[test]
fn visible_non_tail_recursion_uses_the_computational_stack_budget() {
    let sum = "let prev = loop $[$n - 1]; return $[$n + $prev]";
    assert_eq!(recurse(6_100, sum, 2000), "2001000");
}

#[test]
fn retry_exhaustion_preserves_non_raised_reason_and_live_provenance() {
    use crate::fact::{ArithmeticFailure, DivOrMod, EvalFailure};
    for (attempts, expected_runs) in [(2, 2), (0, 1)] {
        let runs = Arc::new(AtomicUsize::new(0));
        let ticks = runs.clone();
        let mut runtime = core_runtime();
        crate::shell::boot::BakedPrelude::runtime().seat(&mut runtime);
        install_act(&mut runtime, "tick", move |_, _| {
            ticks.fetch_add(1, Ordering::Relaxed);
        });
        let mut shell = shell_on(runtime);
        let file = shell.sources().next_id();
        let src = format!("retry $[{attempts}] {{\n    tick\n    return $[1 / 0]\n}}");
        let End::Err(error) = shell.run(captured(src)).expect_ran() else {
            panic!("retry {attempts} must fail")
        };
        assert_eq!(runs.load(Ordering::Relaxed), expected_runs);
        assert_eq!(
            error.reason,
            Reason::Evaluation(Box::new(EvalFailure::Arithmetic(
                ArithmeticFailure::ZeroDivisor(DivOrMod::Div),
            )))
        );
        let provenance = error.provenance.as_ref().expect("provenance is kept");
        assert_eq!(provenance.name(), "/");
        let at = provenance.at().expect("a live place, not coordinates");
        assert_eq!((at.span.file, at.site().line), (file, 3));
    }
}

// ── The session's grants and the dispatch's trail ────────────────────

/// A grant of everything but the network.
fn offline() -> Grant {
    Grant {
        deny: Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        },
        ..Grant::default()
    }
}

/// A native hook runs on no machine, so it edits the session.
#[test]
fn a_native_hooks_edits_of_the_session_hold_for_the_next_run() {
    let mut runtime = core_runtime();
    install_act(&mut runtime, "edit", |_, shell| {
        shell.set_env_var("RAL_EDITED", "yes").expect("a binding");
        let arm = shell.scope_lookup("arm").cloned().expect("bound");
        shell.install_handler("laid".into(), arm);
        shell.push_session_capabilities(layer(offline()));
    });
    let mut shell = shell_on(runtime);
    shell
        .run(captured("let arm = { |_| echo handled }"))
        .expect_ran();
    let name = HookName::session("boot");
    let edit = shell.scope_lookup("edit").cloned().expect("a native");
    shell
        .register_hook(
            name.clone(),
            edit,
            HookSignature::Block,
            DefaultPolicy::denied(),
        )
        .expect("register the hook");
    assert_eq!(verdict(&shell.run(hook_run(&name)).expect_ran()), "()");
    let (said, written) = played(&mut shell, captured("laid\necho !{env}[RAL_EDITED]"));
    assert_eq!((&*said, &*written.stdout), ("()", "handled\nyes\n"));
    assert!(shell.dynamic.ambient.grants.offline());
}

/// A machine would undo a session edit as it ended, so none is made while one runs.
#[test]
fn a_session_edit_inside_a_grant_block_panics_and_leaves_the_session_as_it_was() {
    let mut runtime = core_runtime();
    install_act(&mut runtime, "narrow", move |_, shell| {
        shell.push_session_capabilities(layer(offline()));
    });
    let mut shell = shell_on(runtime);
    let before = shell.dynamic.ambient.grants.len();
    let (verdict, _) = played(
        &mut shell,
        captured("grant [deny: [net: [`any]]] { narrow }"),
    );
    assert_eq!(
        verdict,
        "panic: a session is not edited while a machine runs on it"
    );
    assert_eq!(shell.dynamic.ambient.grants.len(), before);
    assert!(!shell.dynamic.ambient.grants.offline());
}

#[test]
fn a_trailed_run_reports_the_deputy_prefixes_of_its_session_stack() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = real(tmp.path());
    let prefix = absolute(dir.as_path());
    let mut shell = core_shell();
    shell.push_session_capabilities(layer(Grant {
        allow: Side {
            write: listed([prefix.clone()]),
            run: listed([Target::Dir(prefix)]),
            ..Side::default()
        },
        ..Grant::default()
    }));
    let RunReport::Ran { trail, .. } = shell.run(Run {
        trail: Some(CapturePolicy::Off),
        ..captured("return 1")
    }) else {
        panic!("valid source must reach evaluation");
    };
    assert!(
        trail.iter().any(|obs| matches!(
            &obs.what,
            Observed::Check(check)
                if check.resource == crate::fact::Resource::Deputy
                    && check.fields.get("prefix") == Some(&crate::path::shown(dir.as_path()))
        )),
        "{trail:?}"
    );
}

// ── Delimiters are handlers for `poll` ───────────────────────────────

/// A runtime whose `stop` halts as a stop no scope stands behind, so a frame
/// that caught it would run on unobstructed.
fn stopping_runtime() -> crate::Runtime {
    let mut runtime = core_runtime();
    install_halting_act(&mut runtime, "stop", |_| {
        Break::stopped(CancelCause::Interrupted, None)
    });
    runtime
}

#[test]
fn no_delimiter_sees_a_stop() {
    for src in [
        "try { stop\necho after } { |e| echo handled }",
        "audit { stop\necho after }",
        "!{ stop\nfail [status: 1, message: 'x'] } ? echo fallback",
    ] {
        let (verdict, out) = ran(stopping_runtime(), captured(src));
        assert_eq!((&*verdict, &*out), ("Interrupted", ""), "{src}");
    }
}

#[test]
fn a_struck_run_ends_stopped_whatever_it_would_have_ended_in() {
    let mut runtime = striking_runtime();
    install_halting_act(&mut runtime, "strike-then-fail", |mooring| {
        mooring.home.cancel(CancelCause::Interrupted);
        Error::new(Reason::raised(std::num::NonZeroU8::MIN, "x")).into()
    });
    let mut shell = shell_on(runtime);
    for src in ["strike-then-fail", "strike\nexit 3"] {
        assert_eq!(played(&mut shell, captured(src)).0, "Interrupted", "{src}");
    }
}

// ── `guard` ──────────────────────────────────────────────────────────

#[test]
fn a_guard_binds_its_acquire_as_a_let_and_shows_release_each_ending() {
    for (body, ending, released) in [
        ("return \"$r!\"", "held!", "held ok"),
        ("fail [status: 1, message: body]", "body", "held err body"),
        ("exit 3", "exit 3", "held exited 3"),
        ("stop", "Interrupted", "held interrupted"),
    ] {
        let src = format!(
            "guard {{ echo held }} {{ |r| {body} }} {{ |r end|\n\
             case $end [\n\
             `ok: {{ |_| echo \"$r ok\" }},\n\
             `err: {{ |e| echo \"$r err $e[message]\" }},\n\
             `exited: {{ |n| echo \"$r exited $n\" }},\n\
             `stopped: {{ |cause| case $cause [\n\
                 `interrupted: {{ |_| echo \"$r interrupted\" }},\n\
                 `reader-gone: {{ |_| () }}, `cancelled: {{ |_| () }},\n\
                 `timed-out: {{ |_| () }}, `terminated: {{ |_| () }},\n\
                 `aborted: {{ |_| () }}] }}]\n\
             return 99 }}"
        );
        let (verdict, out) = ran(stopping_runtime(), captured(src));
        assert_eq!(verdict, ending, "{body}");
        assert_eq!(out, format!("{released}\n"), "{body}");
    }
}

/// Halts a guard's part can end in, and the verdict each gives the run.
const HALTS: [(&str, &str); 3] = [
    ("fail [status: 1, message: halted]", "halted"),
    ("exit 7", "exit 7"),
    ("stop", "Interrupted"),
];

#[test]
fn a_release_halt_pre_empts_the_bodys_ending() {
    for body in [
        "return 42",
        "fail [status: 1, message: body]",
        "exit 3",
        "stop",
    ] {
        for (release, expected) in HALTS {
            let src = format!("guard {{ () }} {{ |_| {body} }} {{ |_ _| {release} }}");
            let (verdict, _) = ran(stopping_runtime(), captured(src));
            assert_eq!(verdict, expected, "{body}, then {release}");
        }
    }
}

#[test]
fn a_halting_acquire_runs_neither_body_nor_release() {
    for (acquire, expected) in HALTS {
        let src = format!("guard {{ {acquire} }} {{ |_| echo body }} {{ |_ _| echo release }}");
        let (verdict, out) = ran(stopping_runtime(), captured(src));
        assert_eq!((&*verdict, &*out), (expected, ""), "{acquire}");
    }
}

#[test]
fn a_release_raising_the_body_record_raises_it_as_stated() {
    let mut runtime = core_runtime();
    let reason = Reason::process("false", crate::fact::Failure::Exited(1));
    let mut error = Error::new(reason);
    error.provenance = Some(Provenance::resolved(
        "original-command",
        crate::test_helper::site(),
    ));
    let expected = error.clone();
    install_halting_act(&mut runtime, "body-fails", move |_| error.clone().into());
    let mut shell = shell_on(runtime);
    let ending = shell
        .run(captured(
            "guard { () } { |_| body-fails } { |_ end| case $end [\n\
             `err: { |e| raise $e }, `ok: { |_| () },\n\
             `exited: { |_| () }, `stopped: { |_| () } ] }",
        ))
        .expect_ran();
    let End::Err(actual) = ending else {
        panic!("the release must re-raise the body's error: {ending:?}");
    };
    assert_eq!(actual.fact(&shell), expected.fact(&shell).record().raised());
}

/// [`striking_runtime`] with `mark`, and the flag `mark` sets.
fn marking_runtime() -> (crate::Runtime, Arc<AtomicBool>) {
    let mut runtime = striking_runtime();
    let marked = Arc::new(AtomicBool::new(false));
    let flag = marked.clone();
    install_act(&mut runtime, "mark", move |_, _| {
        flag.store(true, Ordering::Relaxed);
    });
    (runtime, marked)
}

/// [`ran`] on a runtime the marks of which are `marked`, answering the
/// verdict, stdout, and whether `mark` ran.
fn marks(
    (runtime, marked): (crate::Runtime, Arc<AtomicBool>),
    grace: Duration,
    src: &str,
) -> (String, String, bool) {
    let run = Run {
        cleanup_grace: grace,
        ..captured(src)
    };
    let (verdict, out) = ran(runtime, run);
    (verdict, out, marked.load(Ordering::Relaxed))
}

/// The grace under which [`TestClock`] tests run.
const GRACE: Duration = Duration::from_secs(1);

fn install_advance(runtime: &mut crate::Runtime, name: &'static str, ms: u64) {
    install_act(runtime, name, move |_, _| {
        TestClock::advance(Duration::from_millis(ms));
    });
}

#[test]
fn a_stop_pending_at_guard_entry_runs_no_acquire() {
    let src = "strike; guard { mark } { |_| echo body } { |_ _| echo release }";
    let (verdict, out, acquired) = marks(marking_runtime(), GRACE, src);
    assert_eq!((&*verdict, &*out, acquired), ("Interrupted", "", false));
}

#[test]
fn an_acquire_struck_within_grace_installs_release_before_the_body_polls() {
    for body in ["{ |_| echo body }", "$first"] {
        let _clock = TestClock::enter(Instant::now());
        let (mut runtime, marked) = marking_runtime();
        install_act(&mut runtime, "finish-acquire", |_, shell| {
            TestClock::advance(Duration::from_millis(900));
            assert_eq!(shell.scope().poll(), Ok(()));
        });
        let src = format!(
            "let first = nth $[0]\n\
             guard {{ strike; finish-acquire; return $[[1]] }} {body} {{ |_ end|\n\
             case $end [`stopped: {{ |_| mark }}, `ok: {{ |_| fail [status: 1, message: unexpected] }},\n\
             `err: {{ |_| fail [status: 1, message: unexpected] }}, `exited: {{ |_| fail [status: 1, message: unexpected] }}] }}"
        );
        let (verdict, out, released) = marks((runtime, marked), GRACE, &src);
        assert_eq!((&*verdict, &*out, released), ("Interrupted", "", true));
    }
}

#[test]
fn a_cleanup_is_shielded_and_the_stop_follows_it() {
    for (body, cleanup) in [("strike", ""), ("return 1", "strike\n")] {
        let src =
            format!("guard {{ () }} {{ |_| {body} }} {{ |_ _| {cleanup}{SLEEP} 0.05\nmark }}");
        let (verdict, _, finished) = marks(marking_runtime(), Duration::from_secs(5), &src);
        assert_eq!((&*verdict, finished), ("Interrupted", true), "{body}");
    }
}

/// 0.7 s from the strike is within the grace; 1.2 s from the cleanup's
/// start would not be.
#[test]
fn a_cleanup_struck_late_gets_the_grace() {
    let _clock = TestClock::enter(Instant::now());
    let (mut runtime, marked) = marking_runtime();
    install_advance(&mut runtime, "advance-before", 500);
    install_advance(&mut runtime, "advance-after", 700);
    let src = "guard { () } { |_| return 1 } { |_ _| advance-before\nstrike\nadvance-after\nmark }";
    let (verdict, _, finished) = marks((runtime, marked), GRACE, src);
    assert_eq!((&*verdict, finished), ("Interrupted", true));
}

#[test]
fn a_cleanup_that_outlives_its_grace_is_stopped() {
    let started = Instant::now();
    let src = format!("guard {{ () }} {{ |_| strike }} {{ |_ _| {SLEEP} 5\nmark }}");
    let (verdict, _, finished) = marks(marking_runtime(), Duration::from_millis(50), &src);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!((&*verdict, finished), ("Interrupted", false));
}

#[test]
fn an_abort_passes_a_cleanup() {
    let src = format!("guard {{ () }} {{ |_| strike-aborted }} {{ |_ _| {SLEEP} 0.1\nmark }}");
    let (verdict, _, finished) = marks(marking_runtime(), Duration::from_mins(1), &src);
    assert_eq!((&*verdict, finished), ("Aborted", false));
}

/// The shield is cooperative (wiki: `invariants/a-strike-buys-one-grace`): a
/// signalled child is a failure `try` catches, no cause being in force.
#[cfg(unix)]
#[test]
fn a_signalled_child_under_a_shield_is_a_failure() {
    let src =
        "guard { () } { |_| strike } { |_ _| try { /bin/sh -c 'kill -INT $$' } { |e| mark } }";
    let (verdict, _, caught) = marks(marking_runtime(), Duration::from_secs(5), src);
    assert_eq!((&*verdict, caught), ("Interrupted", true));
}

#[test]
fn the_scope_comes_back_after_a_cleanup() {
    for src in [
        "guard { () } { |_| return 1 } { |_ _| echo in }\nstrike\necho after",
        "try { guard { () } { |_| fail [status: 1, message: 'x'] } { |_ _| echo in } } { |e|\nstrike\necho after }",
    ] {
        let (verdict, out) = ran(striking_runtime(), captured(src));
        assert_eq!((&*verdict, &*out), ("Interrupted", "in\n"), "{src}");
    }
}

/// The grace ends 1 s after the strike; renewed at a later shield, it would
/// outlast `cross-deadline`.
#[test]
fn a_strike_buys_one_grace_shared_by_every_shield() {
    for src in [
        "guard { () } { |_| strike } \
         { |_ _| guard { () } { |_| spend-600 } { |_ _| cross-deadline\nmark } }",
        "guard { () } { |_| guard { () } { |_| strike } { |_ _| spend-600 } } \
         { |_ _| cross-deadline\nmark }",
        "guard { strike; spend-600; cross-deadline; echo acquired } \
         { |_| echo body } { |_ _| mark }",
        "guard { strike; spend-600; spend-300 } { |_| echo body } { |_ _| cross-deadline; mark }",
    ] {
        let _clock = TestClock::enter(Instant::now());
        let (mut runtime, marked) = marking_runtime();
        install_advance(&mut runtime, "spend-600", 600);
        install_advance(&mut runtime, "spend-300", 300);
        let crossed = Arc::new(AtomicBool::new(false));
        let flag = crossed.clone();
        install_act(&mut runtime, "cross-deadline", move |_, shell| {
            assert_eq!(shell.scope().poll(), Ok(()));
            TestClock::advance(Duration::from_millis(500));
            let stop = shell.scope().poll().expect_err("grace expired");
            assert_eq!(stop.cause, CancelCause::Interrupted);
            flag.store(true, Ordering::Relaxed);
        });
        let (verdict, out, finished) = marks((runtime, marked), GRACE, src);
        assert!(crossed.load(Ordering::Relaxed), "{src}: {verdict}");
        assert_eq!(
            (&*verdict, &*out, finished),
            ("Interrupted", "", false),
            "{src}"
        );
    }
}

#[test]
fn an_acquire_shields_a_worker_only_when_its_gather_is_opened_inside() {
    use std::sync::mpsc;
    const PATIENCE: Duration = Duration::from_secs(5);
    const LATE: Duration = Duration::from_secs(59);

    for owns_worker in [false, true] {
        let started = Instant::now();
        let _clock = TestClock::enter(started);
        let (mut runtime, released) = marking_runtime();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel::<Instant>();
        let (ready_rx, resume_rx) = (Mutex::new(ready_rx), Mutex::new(resume_rx));
        install_body(&mut runtime, "worker-window", move |_, shell| {
            ready_tx.send(()).unwrap();
            let now = resume_rx.lock().unwrap().recv_timeout(PATIENCE);
            let _clock = TestClock::enter(now.expect("resumed after the strike"));
            shell.poll()?;
            Ok(Value::UNIT)
        });
        install_act(&mut runtime, "wait-worker", move |_, _| {
            let ready = ready_rx.lock().unwrap().recv_timeout(PATIENCE);
            ready.expect("the worker enters before the strike");
        });
        install_act(&mut runtime, "resume-worker", move |_, shell| {
            TestClock::advance(LATE);
            assert_eq!(shell.scope().poll(), Ok(()), "the acquisition is shielded");
            resume_tx.send(started + LATE).unwrap();
        });

        let acquire = "let h = spawn { worker-window; return 41 }; \
                       wait-worker; strike; resume-worker; await $h";
        let acquire = if owns_worker {
            format!("gather {{ {acquire} }}")
        } else {
            acquire.to_owned()
        };
        let src = format!(
            "gather {{ guard {{ {acquire} }} {{ |_| echo body }} {{ |r end| echo $r; mark }} }}"
        );
        let (verdict, out, released) = marks((runtime, released), Duration::from_mins(1), &src);
        assert_eq!(verdict, "Interrupted", "owns_worker={owns_worker}");
        assert_eq!(released, owns_worker, "only an owned worker delivers");
        assert_eq!(out, if owns_worker { "41\n" } else { "" });
    }
}

#[test]
fn temp_acquires_refuse_rm_denial_before_creation_or_body() {
    crate::isolated!(
        temp_acquires_refuse_rm_denial_before_creation_or_body,
        || {
            let temp = tempfile::tempdir().expect("an isolated temp parent");
            let parent = real(temp.path());
            let parent = parent.as_path();
            let variable = if cfg!(windows) { "TMP" } else { "TMPDIR" };
            crate::host::test_support::with_var(variable, parent.to_str(), || {
                assert_eq!(crate::host::temp_dir(), parent);
                let path = crate::syntax::quote_word(parent.to_str().unwrap());
                let mut shell = fresh_shell();
                let mut refused = |body: &str| {
                    let src = format!(
                        "grant [allow: [read: [`absolute {path}], write: [`absolute {path}], run: []]] {{ {body} }}"
                    );
                    match shell.run(captured(src)) {
                        RunReport::Ran {
                            ending: End::Err(error),
                            captured: Some(captured),
                            ..
                        } if captured.stdout.bytes.is_empty() => error,
                        _ => panic!("{body} must refuse at acquisition"),
                    }
                };
                let rm = refused("rm");
                assert!(matches!(rm.reason, Reason::Denied(_)), "{rm:?}");
                for (src, acquire) in [
                    ("temp-dir", "temp-dir"),
                    ("temp-file", "temp-file"),
                    ("with-temp-dir { |_| echo body }", "temp-dir"),
                    ("with-temp-file { |_| echo body }", "temp-file"),
                ] {
                    let error = refused(src);
                    assert_eq!(error.reason, rm.reason, "{src}");
                    let (hint, rest) = error.hints().split_last().expect("a hint");
                    assert_eq!(rest, rm.hints(), "{src}");
                    for word in [
                        &*format!("`{acquire}`"),
                        "`rm`",
                        "makes only what it can remove",
                    ] {
                        assert!(hint.contains(word), "{src}: {hint}");
                    }
                    let made = std::fs::read_dir(parent).expect("the temp parent").count();
                    assert_eq!(made, 0, "{src} must make no path");
                }
            });
        }
    );
}

/// What `source` wrote, and whether it met the wall of one second in time or
/// ran to its end. `/usr/bin/setsid -f` puts its program out of the group.
#[cfg(target_os = "linux")]
fn walled(source: &str) -> (String, String) {
    let run = Run {
        wall: Some(Duration::from_secs(1)),
        ..captured(source)
    };
    let started = Instant::now();
    let (verdict, written) = played(&mut core_shell(), run);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{source}: held for {:?}",
        started.elapsed()
    );
    (verdict, written.stdout)
}

#[cfg(target_os = "linux")]
#[test]
fn a_wall_returns_though_an_escaped_process_holds_the_output() {
    for source in [
        "/bin/sh -c 'echo early; /usr/bin/setsid -f sleep 30'",
        "echo early | /bin/sh -c 'cat; /usr/bin/setsid -f sleep 30'",
        "/bin/sh -c 'echo early; /usr/bin/setsid -f sleep 30' | /bin/cat",
    ] {
        assert_eq!(
            walled(source),
            ("TimedOut".into(), "early\n".into()),
            "{source}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_program_dying_at_the_wall_is_heard_though_the_output_is_held() {
    let source = "/bin/sh -c 'trap \"echo goodbye; exit 0\" TERM; \
                  /usr/bin/setsid -f sleep 30; sleep 30 & wait'";
    assert_eq!(walled(source), ("TimedOut".into(), "goodbye\n".into()));
}

#[cfg(target_os = "linux")]
#[test]
fn without_a_wall_an_escaped_writers_late_output_is_captured() {
    let source = "/bin/sh -c '/usr/bin/setsid -f sh -c \"sleep 0.3; echo late\"'";
    let (_, written) = played(&mut core_shell(), captured(source));
    assert_eq!(written.stdout, "late\n");
}

/// §3: a link stands for the file it names.
#[cfg(unix)]
#[test]
fn file_empty_judges_the_file_that_a_link_names() {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(dir.path().join("empty"), "").unwrap();
    std::fs::write(dir.path().join("full"), "x").unwrap();
    for name in ["empty", "full", "absent"] {
        std::os::unix::fs::symlink(name, dir.path().join(format!("to-{name}"))).unwrap();
    }
    let mut shell = fresh_shell();
    shell.seed_cwd(crate::path::CwdPath::new(dir.path().to_path_buf()).unwrap());
    for (name, expected) in [("to-empty", "true"), ("to-full", "false")] {
        let (said, _) = played(
            &mut shell,
            captured(format!("return !{{file-empty {name}}}")),
        );
        assert_eq!(said, expected, "{name}");
    }
    let (said, _) = played(&mut shell, captured("return !{file-empty to-absent}"));
    assert!(said.contains("to-absent"), "{said}");
}

/// Only a link's target is asked for as text.
#[cfg(target_os = "linux")]
#[test]
fn file_empty_answers_in_a_directory_whose_name_is_no_text() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().expect("a tempdir");
    let odd = dir.path().join(std::ffi::OsStr::from_bytes(b"\xff"));
    std::fs::create_dir(&odd).unwrap();
    std::fs::write(odd.join("empty"), "").unwrap();
    let mut shell = fresh_shell();
    shell.seed_cwd(crate::path::CwdPath::new(odd).unwrap());
    let (said, _) = played(&mut shell, captured("return !{file-empty empty}"));
    assert_eq!(said, "true");
}

/// A program that a host sends means what the same text in a file does.
#[test]
fn a_program_sent_with_carriage_returns_is_read_as_a_file_is() {
    let mut shell = shell_on(core_runtime());
    let run = captured("let a = 'x\r\ny'\rreturn [$a, z]\r\n");
    assert_eq!(verdict(&shell.run(run).expect_ran()), "[x\ny, z]");
}

#[cfg(unix)]
#[test]
fn an_aside_hook_is_audited_as_any_run_is() {
    let mut shell = core_shell();
    let name = HookName::session("buffer-change");
    let policy = DefaultPolicy::denied().aside();
    register(&mut shell, &name, "{ /bin/echo seen }", policy);
    let RunReport::Ran { trail, .. } = shell.run(Run {
        trail: Some(CapturePolicy::Off),
        ..hook_run(&name)
    }) else {
        panic!("a hook reaches evaluation")
    };
    assert_eq!(trail.len(), 1, "{trail:?}");
}

/// §20.2: a rule finds room for all its frames before it touches a file.
#[test]
fn a_call_with_no_room_for_its_frames_leaves_its_redirect_unopened() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let out = dir.path().join("out");
    for src in [
        "within [handlers: [:, stub: { |_| return () }]] { stub >~ out }",
        "within [handlers: [:, stub: { |_| return () }]] { let _ = 1; stub a b >~ out }",
    ] {
        let mut failed = 0;
        for limit in 1..8 {
            std::fs::write(&out, "old").unwrap();
            let mut shell = fresh_shell();
            shell.session.stack_limit = limit;
            shell.seed_cwd(crate::path::CwdPath::new(dir.path().to_path_buf()).unwrap());
            let (said, _) = played(&mut shell, captured(src));
            if said != "()" {
                failed += 1;
                assert!(said.contains("recursion limit"), "{said}");
                assert_eq!(
                    std::fs::read_to_string(&out).unwrap(),
                    "old",
                    "{limit}: {said}"
                );
            }
        }
        assert!((1..7).contains(&failed), "{src}: {failed}");
    }
}

// ── Streams ──────────────────────────────────────────────────────────

/// Workers born under a stage's redirect and capture hold no end of its pipe.
#[test]
fn a_stage_that_ends_closes_its_pipe_though_its_workers_live_on() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let out = crate::path::shown(dir.path().join("out"));
    let out = crate::syntax::quote_word(&out);
    let src = format!(
        "!{{ echo first\n\
         !{{ let _ = spawn {{ {SLEEP} 30 }}; return () }} > {out}\n\
         let c = !{{ let _ = spawn {{ {SLEEP} 30 }}; echo captured }}\n\
         echo $c }} | from-string"
    );
    let run = Run {
        wall: Some(Duration::from_secs(10)),
        ..captured(src)
    };
    let mut shell = core_shell();
    assert_eq!(played(&mut shell, run).0, "first\ncaptured\n");
    let live = shell
        .workers()
        .iter()
        .filter(|worker| worker.handle.sample().is_live())
        .count();
    assert_eq!(live, 2);
}

// ── A `>` left to the pipeline ───────────────────────────────────────

/// A shell with a real `PATH`, standing in `dir`.
#[cfg(unix)]
fn shell_in(dir: &std::path::Path) -> Shell {
    let mut shell = fresh_shell();
    shell.seed_cwd(crate::path::CwdPath::new(dir.to_path_buf()).expect("absolute"));
    shell
}

/// The run of `src` under a trail: how it ended, and the records of its writes.
#[cfg(unix)]
fn writes_of(shell: &mut Shell, src: &str) -> (End, Vec<crate::fact::Observation>) {
    let run = Run {
        trail: Some(CapturePolicy::Off),
        wall: Some(Duration::from_secs(10)),
        ..captured(src)
    };
    let RunReport::Ran {
        ending, mut trail, ..
    } = shell.run(run)
    else {
        panic!("{src} must run")
    };
    trail.retain(|seen| matches!(seen.what, Observed::Write(_)));
    (ending, trail)
}

#[cfg(unix)]
#[test]
fn a_left_write_keeps_the_principal_of_its_opening() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let src = "echo x | within [env: [:, USER: ada]] { /bin/cat > f }";
    let (ending, writes) = writes_of(&mut shell_in(dir.path()), src);
    assert_eq!(verdict(&ending), "()");
    let [write] = &writes[..] else {
        panic!("one write: {writes:?}")
    };
    assert_eq!(write.principal.as_deref(), Some("ada"));
}

#[cfg(unix)]
#[test]
fn a_left_write_that_cannot_land_is_blamed_on_the_call_that_made_it() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let mut shell = shell_in(dir.path());
    crate::shell::evaluator::run_source("let hidden-write = { |f| /bin/cat > $f }", &mut shell)
        .expect("the library compiles");
    // Upstream makes the target a directory once the redirect has staged its file.
    let src = "/bin/sh -c 'until [ -n \"$(ls -A)\" ]; do sleep 0.01; done; mkdir out' \
               | hidden-write out";
    let (ending, writes) = writes_of(&mut shell, src);
    let End::Err(error) = ending else {
        panic!("the write cannot land: {ending:?}")
    };
    let call = (1, src.find("hidden-write").expect("the call") + 1);
    let site = error.fact(&shell).site;
    assert_eq!((site.line as usize, site.col as usize), call, "{error:?}");
    assert!(
        matches!(&writes[..], [write] if write.site == site),
        "{writes:?}"
    );
}

// ── What a panic puts back ───────────────────────────────────────────

/// What a program inherits or can leave changed, as it stands.
fn standing(shell: &Shell) -> impl PartialEq + std::fmt::Debug + use<> {
    let ambient = &shell.dynamic.ambient;
    (
        shell.cwd().to_path_buf(),
        ambient.env_overrides.clone(),
        ambient.grants.clone(),
        ambient.handlers.len(),
        shell.dynamic.control.site.clone(),
        shell.local.audit.active_policy(),
    )
}

/// A panic under each scope and frame, writing to nothing but `dir`.
fn panics_under(dir: &std::path::Path) -> [String; 6] {
    let word =
        |path: &std::path::Path| crate::syntax::quote_word(&crate::path::shown(path)).into_owned();
    [
        format!("within [dir: {}] {{ panic-now }}", word(dir)),
        "grant [] { panic-now }".into(),
        "guard { () } { |_| panic-now } { |_ _| () }".into(),
        format!("!{{ panic-now }} > {}", word(&dir.join("staged"))),
        "audit { panic-now }".into(),
        "within [handlers: [:, stub: { |_| panic-now }]] { stub }".into(),
    ]
}

/// The names in `dir`, sorted.
fn names(dir: &std::path::Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("the directory")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    names.sort();
    names
}

/// A trail left open by the nested run would swallow the outer run's later write.
#[test]
fn a_panic_in_a_nested_run_leaves_the_outer_run_its_trail() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let [early, late] = ["early", "late"].map(|name| crate::path::shown(dir.path().join(name)));
    let word = crate::syntax::quote_word;
    let outer = format!(
        "to-line a > {}\nnest\nto-line b > {}",
        word(&early),
        word(&late)
    );
    for src in panics_under(dir.path()) {
        let mut runtime = core_runtime();
        install_act(&mut runtime, "panic-now", |_, _| panic!("deliberate"));
        let inner = src.clone();
        install_act(&mut runtime, "nest", move |_, shell| {
            let before = standing(shell);
            let ending = shell.run(captured(&*inner)).expect_ran();
            assert_eq!(verdict(&ending), "panic: deliberate");
            assert_eq!(standing(shell), before);
        });
        let run = Run {
            trail: Some(CapturePolicy::Off),
            ..captured(&*outer)
        };
        let RunReport::Ran { ending, trail, .. } = shell_on(runtime).run(run) else {
            panic!("{outer} must run")
        };
        assert_eq!(verdict(&ending), "()", "{src}");
        let written: Vec<_> = trail
            .iter()
            .filter_map(|seen| match &seen.what {
                Observed::Write(write) => Some(&write.path),
                _ => None,
            })
            .collect();
        assert_eq!(written, [&early, &late], "{src}");
        assert_eq!(names(dir.path()), ["early", "late"], "{src}");
        for name in ["early", "late"] {
            std::fs::remove_file(dir.path().join(name)).expect("cleared for the next");
        }
    }
}
