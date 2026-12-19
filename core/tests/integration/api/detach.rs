//! Integration tests for `detach` admission, receipts, and process lifetime.

#![cfg(unix)]

use ral_core::data::FOValue;
use ral_core::fact::CommandOrigin;
use ral_core::fact::Probe;
use ral_core::protocol::Run;
use ral_core::shell::run::RunReport;
use ral_core::shell::runtime::{Break, Shell};
use ral_core::source::SourceOrigin;
use ral_core::test_helper::eventually;
use ral_core::{RunIo, Value, View, shell::builtins};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

/// The marker [`detach_host`]'s survivor writes to its trace file and to
/// both its streams, which go to `/dev/null`.
const MARKER: &str = "survivor-8fb1";

/// A shell holding `detach` as exarch's runtime installs it.
fn with_detach() -> Shell {
    ral_core::shell::boot::boot_shell(
        ral_core::io::terminal::TerminalState::default(),
        crate::common::prelude(),
        &ral_core::shell::boot::HostSurface {
            statics: vec![builtins::DETACH_BUILTIN],
            ..ral_core::shell::boot::HostSurface::default()
        },
        ral_core::test_helper::process_cwd(),
    )
    .expect("a test host resolves its baseline")
}

fn detach_receipt(shell: &mut Shell, call: &str) -> serde_json::Value {
    let report = shell.run(Run {
        io: RunIo::Capture,
        ..Run::foreground(
            format!("let r = {call}; to-json $r"),
            SourceOrigin::named("<test>"),
        )
    });
    match report {
        RunReport::Ran {
            ending: ral_core::shell::runtime::End::Ok(value),
            captured: Some(captured),
            ..
        } if matches!(value.view(), View::Unit) => {
            serde_json::from_slice(&captured.stdout.bytes).expect("`to-json` emits JSON")
        }
        RunReport::Ran { ending, .. } => {
            panic!("{call} must return a receipt record, got {ending:?}")
        }
        RunReport::Checked { .. } => panic!("source fixture must run, not only check: {call}"),
        RunReport::Static { .. } => panic!("{call} must compile"),
    }
}

/// Return the refusal raised during evaluation.
fn refusal(shell: &mut Shell, source: &str) -> String {
    let report = shell.run(Run {
        io: RunIo::Capture,
        ..Run::foreground(source, SourceOrigin::named("<test>"))
    });
    match report {
        RunReport::Ran {
            ending: ral_core::shell::runtime::End::Err(error),
            ..
        } => error.to_string(),
        RunReport::Ran { ending, .. } => panic!("{source} must be refused, got {ending:?}"),
        RunReport::Checked { .. } => panic!("source fixture must run, not only check: {source}"),
        RunReport::Static { .. } => panic!("{source} must compile"),
    }
}

/// Trace file for the process started by [`detach_host`].
const HOST_TRACE: &str = "RAL_DETACH_HOST_TRACE";

/// Run [`detach_host`] in a subprocess and reap it before returning the survivor.
fn detach_in_subprocess(trace: &Path, host_out: &Path, host_err: &Path) -> Survivor {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(ral_core::test_helper::subprocess::exact_name(
            module_path!(),
            "detach_host",
        ))
        .env(HOST_TRACE, trace)
        .stdout(std::fs::File::create(host_out).unwrap())
        .stderr(std::fs::File::create(host_err).unwrap())
        .status()
        .expect("the test binary can re-exec itself");
    assert!(status.success(), "the host exited {status}");
    let receipt = std::fs::read(trace.with_extension("receipt")).unwrap();
    Survivor::of(&serde_json::from_slice(&receipt).expect("the host wrote its receipt"))
}

/// Start a detached process writing [`MARKER`] to its trace and both streams.
/// Write the receipt beside the trace because libtest owns stdout.
#[test]
fn detach_host() {
    let Some(trace) = std::env::var_os(HOST_TRACE).map(std::path::PathBuf::from) else {
        return;
    };
    let receipt = detach_receipt(
        &mut with_detach(),
        &format!(
            "detach #'the survivor a test outlives'# /bin/sh ['-c', 'while :; do \
             echo {MARKER}; echo {MARKER} >&2; echo {MARKER} >> {}; sleep 0.05; done']",
            trace.display()
        ),
    );
    std::fs::write(trace.with_extension("receipt"), receipt.to_string()).unwrap();
}

/// Poll `holds` to a deliberately generous ceiling: the dev box is a VM
/// whose scheduler jitter dwarfs any honest guess at how long a fork, an
/// exec, and a write take.
fn settles(holds: impl Fn() -> bool) -> bool {
    eventually(Duration::from_secs(10), || holds().then_some(())).is_some()
}

/// A process this session no longer owns, sent SIGKILL when the guard
/// leaves scope — on the assertion path and the panic path alike.  A test
/// that forgot would leak it past the whole run, since by construction
/// nothing else in this process can name it.
struct Survivor(libc::pid_t);

impl Survivor {
    /// The process a receipt names.
    fn of(receipt: &serde_json::Value) -> Self {
        Self(
            receipt["pid"]
                .as_i64()
                .and_then(|pid| libc::pid_t::try_from(pid).ok())
                .expect("a receipt names its process by pid"),
        )
    }

    fn alive(&self) -> bool {
        unsafe { libc::kill(self.0, 0) == 0 }
    }
}

impl Drop for Survivor {
    fn drop(&mut self) {
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

#[test]
fn a_detach_receipt_contains_only_the_pid_and_description() {
    let mut shell = with_detach();
    let receipt = detach_receipt(&mut shell, "detach #'a long sleep'# /bin/sleep ['300']");
    let survivor = Survivor::of(&receipt);

    let mut fields: Vec<&str> = receipt
        .as_object()
        .expect("the receipt is a record")
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["desc", "pid"], "the receipt names nothing else");
    assert_eq!(receipt["desc"], "a long sleep");
    assert!(
        survivor.alive(),
        "the pid the receipt names must be a live process"
    );
}

#[test]
fn detach_reaps_the_intermediate_child_before_returning() {
    ral_core::isolated!(detach_reaps_the_intermediate_child_before_returning, || {
        let mut shell = with_detach();
        let receipt = detach_receipt(&mut shell, "detach #'a long sleep'# /bin/sleep ['300']");
        let survivor = Survivor::of(&receipt);

        let mut status = 0;
        let swept = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) };
        assert_eq!(
            swept, -1,
            "waitpid returned {swept}: after detach this process must have no children"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD),
            "waitpid must return ECHILD after detach reaps the intermediate child"
        );
        assert!(survivor.alive(), "the sweep must not have touched it");
    });
}

#[test]
fn a_detached_process_is_not_registered_as_a_worker() {
    let mut shell = with_detach();
    let receipt = detach_receipt(&mut shell, "detach #'a long sleep'# /bin/sleep ['300']");
    let survivor = Survivor::of(&receipt);
    assert!(
        survivor.alive(),
        "the survivor must be running to be missed"
    );

    assert_eq!(shell.worker_count(), 0);
    assert!(shell.workers().is_empty());
    match ral_core::test_access::answer_probe(&shell, &Probe::Workers) {
        FOValue::List { items } => assert!(
            items.is_empty(),
            "`workers listed {items:?} for a process no session owns"
        ),
        other => panic!("the `workers probe must answer a list, got {other:?}"),
    }
}

/// A frame that withholds `detach` refuses the call.
#[test]
fn a_frame_that_withholds_detach_refuses_the_call() {
    let mut shell = with_detach();
    let message = refusal(
        &mut shell,
        "grant [shell: [`chdir]] { detach #'a long sleep'# /bin/sleep ['300'] }",
    );
    assert!(
        message.contains("withholds"),
        "the refusal must say the grant withheld the verb, got {message:?}"
    );
}

/// A script whose `#!` interpreter does not exist passes vet and fails at
/// `execve`; the error names the missing interpreter.
#[test]
fn a_launch_whose_interpreter_is_missing_says_so() {
    let mut shell = with_detach();
    let dir = tempfile::tempdir().unwrap();
    let no_interpreter = dir.path().join("no-interpreter");
    std::fs::write(&no_interpreter, "#!/nonexistent/ral-test-interpreter\n").unwrap();
    std::fs::set_permissions(&no_interpreter, std::fs::Permissions::from_mode(0o755)).unwrap();
    let message = refusal(
        &mut shell,
        &format!("detach #'never born'# {} []", no_interpreter.display()),
    );
    assert!(
        message.contains(
            "its interpreter /nonexistent/ral-test-interpreter or its loader was not found"
        ),
        "the refusal must name the missing interpreter, got {message:?}"
    );
}

#[test]
fn a_detach_of_a_missing_program_leaves_one_record_carrying_its_failure() {
    let mut shell = with_detach();
    let (result, events) = crate::common::run_recorded(
        &mut shell,
        "detach #'never born'# /nonexistent/ral-test-program []",
        true,
    );
    assert!(result.is_err(), "a missing program cannot start");
    let commands = crate::common::commands(&events);
    let [command] = commands.as_slice() else {
        panic!("one record, got {commands:?}");
    };
    assert_eq!(command.origin, CommandOrigin::Detached);
    assert_ne!(command.status, 0);
    assert!(command.error.is_some(), "{command:?}");
}

#[test]
fn a_detach_the_grant_refuses_leaves_its_check_and_no_command_record() {
    let mut shell = with_detach();
    let (result, events) = crate::common::run_recorded(
        &mut shell,
        &crate::common::under_grant("detach #'never born'# /bin/sleep ['300']"),
        true,
    );
    assert!(result.is_err(), "the grant runs only /bin/cat");
    let commands = crate::common::commands(&events);
    assert!(commands.is_empty(), "no launch, no record: {commands:?}");
    let checks = crate::common::facts(&events, "check");
    assert_eq!(checks.len(), 1, "the refusal is one check: {events:?}");
}

/// Standard streams are set before the `pre_exec` hook forks the survivor.
#[test]
fn detached_output_does_not_reach_the_hosts_streams() {
    let dir = tempfile::tempdir().unwrap();
    let (trace, host_out, host_err) = (
        dir.path().join("trace"),
        dir.path().join("host.out"),
        dir.path().join("host.err"),
    );
    let _survivor = detach_in_subprocess(&trace, &host_out, &host_err);
    assert!(
        settles(|| std::fs::read_to_string(&trace).is_ok_and(|t| t.contains(MARKER))),
        "the survivor never ran: it wrote nothing to the file it keeps for itself"
    );

    for (stream, path) in [("stdout", &host_out), ("stderr", &host_err)] {
        let spilled = std::fs::read_to_string(path).unwrap();
        assert!(
            !spilled.contains(MARKER),
            "the survivor's bytes landed on the host's {stream}: {spilled}"
        );
    }
}

/// A binding replaces `detach` without crossing the launch boundary.
#[test]
fn a_bound_stub_stands_in_for_detach() {
    let mut shell = with_detach();
    let (result, events) = crate::common::run_recorded(
        &mut shell,
        "let detach = { |d p a| return [pid: 0, desc: $d] }; \
         detach 'x' /bin/sleep ['300']",
        true,
    );
    let receipt = result.expect("a bound stub returns its receipt");
    assert_eq!(
        receipt,
        Value::map(vec![
            ("pid".into(), Value::int(0)),
            ("desc".into(), Value::string("x")),
        ])
    );
    let commands = crate::common::commands(&events);
    assert!(
        commands
            .iter()
            .all(|command| command.origin != CommandOrigin::Detached),
        "the binding must not launch a detached process: {commands:?}"
    );
}

#[test]
fn a_detached_process_keeps_running_after_its_host_is_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let (trace, host_out, host_err) = (
        dir.path().join("trace"),
        dir.path().join("host.out"),
        dir.path().join("host.err"),
    );
    let survivor = detach_in_subprocess(&trace, &host_out, &host_err);
    assert!(
        survivor.alive(),
        "the detached process must outlive the host"
    );

    let so_far = std::fs::metadata(&trace).map_or_default(|m| m.len());
    assert!(
        settles(|| std::fs::metadata(&trace).is_ok_and(|m| m.len() > so_far)),
        "the survivor is alive but stopped working once its host was gone"
    );
    assert!(survivor.alive(), "and it is still there afterwards");
}

/// A denied program leaves one check with no recorded arguments.
#[test]
fn a_denied_detach_leaves_one_check_without_args() {
    let source = "let go = { |v| detach #'a sleep'# /bin/sleep $v }; \
                  grant [exec: [allow: []]] { go ['300'] }";
    let (result, events) = crate::common::run_recorded(&mut with_detach(), source, true);
    match result {
        Err(Break::Error(e)) => assert!(
            e.describe().contains("denied by active grant"),
            "{}",
            e.describe()
        ),
        other => panic!("expected a grant refusal, got {other:?}"),
    }
    let checks = crate::common::facts(&events, "check");
    assert_eq!(checks.len(), 1, "one refusal, one check: {events:?}");
    let fields = crate::common::check_fields(&checks[0].0);
    assert!(
        crate::common::field(&fields, "name").is_some()
            && crate::common::field(&fields, "args").is_none(),
        "{fields:?}"
    );
}
