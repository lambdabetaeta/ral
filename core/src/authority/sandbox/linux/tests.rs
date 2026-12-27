use super::landlock::{Abi, Landlock, Landlocked};
use super::shown::{Bind, CGROUP, open_object, own_cgroup};
use super::{
    Binds, GpuNodes, Layer, Pinned, SandboxFeatures, Shown, Wrapper, bwrap_argv, bwrap_command,
    pin_bwrap,
};
use crate::Role;
use crate::authority::grant::value::{Grant, Side, Whole, listed};
use crate::authority::policy::{Admitted, Baseline, FsAllow, FsOp, Program};
use crate::authority::policy::{ExecAllow, ExecDeny, ExecRules, GrantPath, Rule};
use crate::authority::sandbox::launch::{Image, admitted, wrapped};
use crate::authority::sandbox::warrant::{FdPlan, FdSlot, Slots};
use crate::authority::sandbox::{ExecProjection, FsProjection, SandboxProjection};
use crate::path::{CwdPath, Excluded, GrantSpelling, RealPath, Trace};
use crate::process::{Ownership, Unstarted};
use crate::test_helper::absolute;
use crate::test_helper::confinement::skip;

mod exec;
mod handshake;
mod pin;
mod render;
mod seccomp;
mod spawn;
mod trampoline;

/// The host's baseline, which a restricted read region carries.
fn host_system_reads() -> Baseline {
    crate::test_helper::core_runtime().baseline().clone()
}

/// `rules` as the kernel holds them, no support beside them.
fn kernel(rules: impl IntoIterator<Item = Rule>) -> ExecProjection {
    ExecProjection::Restricted(rules.into_iter().collect::<ExecRules>().for_kernel())
}

/// A bare Linux host.
const WHOLE: SandboxFeatures = SandboxFeatures {
    private_pids: true,
    virtual_dev: true,
    private_cgroup: true,
    landlock: Landlock::At(Abi::SCOPES),
};

/// A tempdir and the real path of its root.
fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
    (tmp, root)
}

fn deny_within(dir: &std::path::Path, denied: &[&std::path::Path]) -> SandboxProjection {
    restricted(&[], &[dir], denied)
}

fn unrestricted() -> SandboxProjection {
    exec_policy(ExecProjection::default())
}

/// Use the test binary as both pins when checking rendered options.
fn stand_in() -> Pinned {
    Pinned::open(std::env::current_exe().expect("own path")).expect("own binary pins")
}

/// `pin` as both bwrap and the trampoline, on `host`.
fn on(pin: &Pinned, host: SandboxFeatures) -> Wrapper<'_> {
    Wrapper {
        bwrap: pin,
        trampoline: pin,
        host,
    }
}

/// What the envelope would show of `policy`.
fn plan(policy: &SandboxProjection) -> Shown {
    let rendered = policy.fs.rendered().expect("ASCII paths render");
    Shown::of(&rendered).expect("the plan builds")
}

/// Through the fold, as a launch projects a grant: the baseline included.
fn restricted(
    read: &[&std::path::Path],
    write: &[&std::path::Path],
    deny: &[&std::path::Path],
) -> SandboxProjection {
    let places = |paths: &[&std::path::Path]| paths.iter().map(absolute).collect::<Vec<_>>();
    let caps = Grant {
        allow: Side {
            read: listed(places(read)),
            write: listed(places(write)),
            ..Side::default()
        },
        deny: Side {
            read: listed(places(deny)),
            ..Side::default()
        },
    };
    let stack = crate::test_helper::stack([crate::test_helper::layer(caps)]);
    SandboxProjection::of(&stack, &host_system_reads(), None).expect("an fs grant projects")
}

/// [`restricted`] to read and write, less writing `unwritable`.
fn writing_but(
    read: &[&std::path::Path],
    write: &[&std::path::Path],
    unwritable: &[&std::path::Path],
) -> SandboxProjection {
    let places = |paths: &[&std::path::Path]| paths.iter().map(absolute).collect::<Vec<_>>();
    let caps = Grant {
        allow: Side {
            read: listed(places(read)),
            write: listed(places(write)),
            ..Side::default()
        },
        ..Grant::default()
    };
    let layer =
        crate::test_helper::layer(caps).extend(crate::test_helper::writes_denied(unwritable));
    let stack = crate::test_helper::stack([layer]);
    SandboxProjection::of(&stack, &host_system_reads(), None).expect("an fs grant projects")
}

/// What a confined launch came to: its output, or why it never started.
type Ran = Result<std::process::Output, Unstarted>;

/// `sh -c script` started as a command under a grant that only withholds
/// the GPU, which needs no Landlock: admitted, prepared and started by the
/// shell, its streams closed, and handed with the shell to `then`.  Callers
/// skip first where no envelope builds.
fn start_granted<R>(
    script: &str,
    then: impl FnOnce(crate::shell::exec::command::Started, &crate::shell::runtime::Shell) -> R,
) -> R {
    use crate::io::child::Connection;
    use crate::io::{Sink, Source};
    use crate::process::Placement;
    use crate::shell::exec::command::Command;
    let mut shell = crate::test_helper::core_shell();
    let layer = crate::test_helper::layer(Grant {
        deny: Side {
            gpu: Some(vec![Whole::Any]),
            ..Side::default()
        },
        ..Grant::default()
    });
    shell.with_layer(layer, |shell| {
        let command = Command::from_name(
            &crate::ir::CommandName::Path("/bin/sh".into()),
            &shell.dynamic_env,
        )
        .lookup(&shell.dynamic_env.grants, shell.baseline())
        .admit(&crate::shell::runtime::Mooring::adrift(), shell)
        .expect("the grant admits /bin/sh");
        let args = ["-c", script].map(crate::shell::runtime::Value::string);
        let command = command
            .called_with(&args)
            .expect("text arguments")
            .prepare(Ownership::Kept, shell)
            .expect("the launch builds");
        let discard = Sink::File(std::sync::Arc::new(crate::path::open_discard().unwrap()));
        let started = command
            .start(
                Connection::new(&Source::Empty, &discard, &discard).unwrap(),
                Placement::inherit(),
                &shell.scope,
            )
            .unwrap_or_else(|broke| panic!("the confined sh must start: {broke:?}"));
        then(started, shell)
    })
}

/// `/bin/sh -c script`, through [`run_admitted`].
fn run_confined(env: &Wrapper<'_>, policy: &SandboxProjection, script: &str) -> Ran {
    run_admitted(env, policy, &sh(), &sh_args(script))
}

/// `script` confined, its launch asserted; `(stdout, stderr)`.
#[track_caller]
fn confined(env: &Wrapper<'_>, policy: &SandboxProjection, script: &str) -> (String, String) {
    let out = run_confined(env, policy, &format!("echo READY\n{script}")).expect("spawn bwrap");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        emitted(&stdout, "READY"),
        "the envelope did not launch: {stderr}"
    );
    (stdout, stderr)
}

fn sh() -> Admitted {
    admitted(Program::file("/bin/sh").expect("/bin/sh exists"))
}

fn sh_args(script: &str) -> [String; 2] {
    ["-c".to_string(), script.to_string()]
}

/// Through the very argv a launch builds: the payload is the trampoline,
/// which enters the Landlock layer before `execve`ing the admitted
/// program.  A broken trampoline is exactly what these tests exist to
/// catch, so even the positive control goes this way.
fn run_admitted(
    env: &Wrapper<'_>,
    policy: &SandboxProjection,
    admitted: &Admitted,
    args: &[String],
) -> Ran {
    run_after(env, policy, admitted, args, || ())
}

/// The trampoline's own `execve` of the admitted program was refused, as it
/// reports: a helper's refusal comes from inside a program that started.
fn trampoline_refused(ran: &Ran) -> bool {
    matches!(
        ran,
        Err(Unstarted::Program(e)) if e.kind() == std::io::ErrorKind::PermissionDenied
    )
}

/// [`run_admitted`], built now and spawned after `between`: the window in
/// which a same-uid writer races the launch.
fn run_after(
    env: &Wrapper<'_>,
    policy: &SandboxProjection,
    admitted: &Admitted,
    args: &[String],
    between: impl FnOnce(),
) -> Ran {
    let mut launch = wrapped(
        env,
        policy,
        &Image::of(admitted),
        &args
            .iter()
            .map(|arg| arg.as_str().into())
            .collect::<Vec<_>>(),
        None,
        Ownership::Kept,
    )
    .expect("the launch builds");
    between();
    launch.launch_mut().stdin(crate::process::StdioSpec::Null);
    launch.output()
}

/// The host's own wrapper, where it builds an envelope at all: once it does, a
/// policy it cannot launch is a failure, not a skip.
fn live_wrapper() -> Option<Wrapper<'static>> {
    static CONTROL: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    pin_bwrap();
    let env = match Wrapper::of_process(&FsProjection::Unrestricted) {
        Ok(env) => env,
        Err(why) => {
            skip(why.to_string());
            return None;
        }
    };
    let control = CONTROL.get_or_init(|| match run_confined(&env, &unrestricted(), "echo READY") {
        Ok(out) if out.stdout == b"READY\n" => Ok(()),
        other => Err(format!("{other:?}")),
    });
    if let Err(why) = control {
        skip(format_args!(
            "this host cannot build a bwrap envelope: {why}"
        ));
        return None;
    }
    Some(env)
}

/// [`live_wrapper`] on a kernel whose Landlock reaches `need`.
fn live_landlock(need: Abi) -> Option<Wrapper<'static>> {
    crate::test_helper::confinement::landlock_reaches(need.level())
        .then(live_wrapper)
        .flatten()
}

fn field<'a>(stdout: &'a str, key: &str) -> Option<&'a str> {
    stdout.lines().find_map(|line| line.strip_prefix(key))
}

/// A whole line: the script's own text echoes back in `/proc/1/cmdline`.
fn emitted(stdout: &str, marker: &str) -> bool {
    stdout.lines().any(|line| line == marker)
}

/// `exec` as the sole axis under test.  The fs stays open on purpose: a
/// prefix that also hid the planted binary would let these tests pass on a
/// layer that confines nothing.
fn exec_policy(exec: ExecProjection) -> SandboxProjection {
    SandboxProjection {
        fs: FsProjection::Unrestricted,
        offline: false,
        gpu_withheld: false,
        exec,
        unsearched: Vec::new(),
    }
}
