//! Integration tests for `detach` admission, receipts, and process lifetime.

#![cfg(unix)]

use ral_core::data::FOValue;
use ral_core::fact::CommandOrigin;
use ral_core::fact::Probe;
use ral_core::protocol::Run;
use ral_core::shell::run::RunReport;
use ral_core::shell::runtime::Shell;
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

/// Poll `holds` with a timeout that allows for VM scheduling delays.
fn settles(holds: impl Fn() -> bool) -> bool {
    eventually(Duration::from_secs(10), || holds().then_some(())).is_some()
}

/// Kill the detached survivor on drop, including during a test unwind.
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

/// The receipt names the process and nothing else, and no session owns it.
#[test]
fn a_detached_process_has_a_receipt_and_no_worker() {
    let mut shell = with_detach();
    let receipt = detach_receipt(&mut shell, "detach #'a long sleep'# /bin/sleep ['300']");
    let survivor = Survivor::of(&receipt);
    assert_eq!(receipt.as_object().map(serde_json::Map::len), Some(2));
    assert_eq!(receipt["desc"], "a long sleep");
    assert!(survivor.alive());

    assert_eq!(shell.worker_count(), 0);
    assert!(shell.workers().is_empty());
    let answer = ral_core::test_access::answer_probe(&shell, &Probe::Workers);
    assert!(
        matches!(&answer, FOValue::List { items } if items.is_empty()),
        "{answer:?}"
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

/// A script whose `#!` interpreter does not exist passes vet and fails at
/// `execve`; a frame may withhold the verb altogether.
#[test]
fn a_detach_that_starts_nothing_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("no-interpreter");
    std::fs::write(&script, "#!/nonexistent/ral-test-interpreter\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (source, says) in [
        (
            "grant [shell: [`chdir]] { detach #'a long sleep'# /bin/sleep ['300'] }".to_owned(),
            "withholds",
        ),
        (
            format!("detach #'never born'# {} []", script.display()),
            "its interpreter /nonexistent/ral-test-interpreter or its loader was not found",
        ),
    ] {
        let (result, _) = crate::common::run_recorded(&mut with_detach(), &source, false);
        let message = result.expect_err(&source).to_string();
        assert!(message.contains(says), "{source}: {message}");
    }
}

#[test]
fn a_detach_of_a_missing_program_leaves_one_record_carrying_its_failure() {
    let source = "detach #'never born'# /nonexistent/ral-test-program []";
    let (result, events) = crate::common::run_recorded(&mut with_detach(), source, true);
    assert!(result.is_err(), "a missing program cannot start");
    let commands = crate::common::commands(&events);
    let [command] = commands.as_slice() else {
        panic!("one record, got {commands:?}");
    };
    assert_eq!(command.origin, CommandOrigin::Detached);
    assert_ne!(command.status, 0);
    assert!(command.error.is_some(), "{command:?}");
}

/// A denied program leaves one check, without the arguments, and no command.
#[test]
fn a_denied_detach_leaves_one_check_without_args() {
    let source = "let go = { |v| detach #'a sleep'# /bin/sleep $v }; \
                  grant [exec: [allow: []]] { go ['300'] }";
    let (result, events) = crate::common::run_recorded(&mut with_detach(), source, true);
    let message = result.expect_err("the grant runs nothing").to_string();
    assert!(message.contains("denied by active grant"), "{message}");
    assert_eq!(crate::common::commands(&events), []);
    let checks = crate::common::facts(&events, "check");
    assert_eq!(checks.len(), 1, "one refusal, one check: {events:?}");
    let fields = crate::common::check_fields(&checks[0].0);
    assert!(
        crate::common::field(&fields, "name").is_some(),
        "{fields:?}"
    );
    assert!(
        crate::common::field(&fields, "args").is_none(),
        "{fields:?}"
    );
}

/// The survivor's streams are set before it is forked, so it writes nothing
/// to its host's, and it goes on working once the host is reaped.
#[test]
fn a_detached_process_outlives_its_host_and_leaves_its_streams_alone() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let (trace, out, err) = (at("trace"), at("host.out"), at("host.err"));
    let survivor = detach_in_subprocess(&trace, &out, &err);
    let written = || std::fs::metadata(&trace).map_or(0, |m| m.len());
    let so_far = written();
    assert!(
        settles(|| written() > so_far),
        "the survivor stopped with its host"
    );
    assert!(survivor.alive());
    for stream in [out, err] {
        let spilled = std::fs::read_to_string(&stream).unwrap();
        assert!(!spilled.contains(MARKER), "{stream:?}: {spilled}");
    }
}

/// A binding replaces `detach` without crossing the launch boundary.
#[test]
fn a_bound_stub_stands_in_for_detach() {
    let source = "let detach = { |d p a| return [pid: 0, desc: $d] }; \
                  detach 'x' /bin/sleep ['300']";
    let (result, events) = crate::common::run_recorded(&mut with_detach(), source, true);
    let receipt = result.expect("a bound stub returns its receipt");
    assert_eq!(crate::common::field(&receipt, "pid"), Some(Value::int(0)));
    assert_eq!(crate::common::commands(&events), []);
}
