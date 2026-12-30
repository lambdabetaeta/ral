//! Scaffolding shared by ral's integration tests: spawning the `ral` binary
//! on a script and capturing what it does.

#![allow(dead_code)] // not every platform uses every helper

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod pty;

use ral_core::test_helper::confinement::{Confining, denied};
use ral_core::test_helper::eventually;
#[cfg(unix)]
pub use ral_core::test_helper::heeding_signals;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub use ral_core::test_helper::confinement::Output;

/// Bounds a run that is not expected to hang.
const RUN_TIMEOUT: Duration = Duration::from_mins(1);

/// `stderr` without debug-build trace lines (`[[DEBUG] …`).
pub fn diagnostics(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| !l.starts_with("[[DEBUG] "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether the REPL printed `line`, the default prompt aside.
pub fn repl_printed(out: &Output, line: &str) -> bool {
    out.stdout
        .lines()
        .any(|l| l.trim_start_matches("❯ ") == line)
}

#[track_caller]
fn refused(proof: &Confining, control: &Output, out: &Output, marker: &str, attribution: &str) {
    denied(proof, control, out, marker);
    assert_ne!(out.status, 0, "grant refusal must fail: {out:?}");
    assert!(
        out.stderr.contains(attribution),
        "expected {attribution:?}: {out:?}"
    );
}

#[track_caller]
pub fn denied_by_grant(proof: &Confining, control: &Output, out: &Output, marker: &str) {
    refused(proof, control, out, marker, "denied by grant");
}

/// A refusal because the grant's allowances do not reach the path.
#[track_caller]
pub fn unallowed_by_grant(proof: &Confining, control: &Output, out: &Output, marker: &str) {
    refused(proof, control, out, marker, "grant does not allow");
}

#[track_caller]
pub fn denied_by_active_grant(proof: &Confining, control: &Output, out: &Output, marker: &str) {
    refused(proof, control, out, marker, "denied by active grant");
}

pub fn ral_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ral"))
}

/// A `Command` for the `ral` binary.  On Unix its `PATH` is pinned: a script's
/// `let n = …` is checked against the live one, which may hold an `n`.
pub fn ral_command() -> Command {
    let mut cmd = Command::new(ral_bin());
    if cfg!(unix) {
        cmd.env("PATH", "/usr/bin:/bin");
    }
    #[cfg(unix)]
    heeding_signals(&mut cmd);
    cmd
}

/// A unique path `<prefix>_<pid>_<id>.<ext>` in the temporary directory.
pub fn fresh_tmp_path(prefix: &str, ext: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}_{}_{id}.{ext}", std::process::id()))
}

/// Run `cmd` with `input` on its stdin to its end.
pub fn output(cmd: &mut Command, input: &str) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ral");
    // A child that read nothing may be gone already.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    wait_with_timeout(child, RUN_TIMEOUT).expect("ral hung")
}

/// `ral <args>` on an empty stdin.
pub fn ral(args: &[&str]) -> Output {
    output(ral_command().args(args), "")
}

/// Run `ral` on a file holding `script`, its stdin null.
pub fn run(prefix: &str, script: &str) -> Output {
    run_with_env(prefix, &[], script)
}

/// [`run`] with `envs` overlaid on the inherited environment.
pub fn run_with_env(prefix: &str, envs: &[(&str, &str)], script: &str) -> Output {
    let (child, _file) = spawn_script(prefix, &[], envs, script);
    wait_with_timeout(child, RUN_TIMEOUT).expect("ral hung")
}

/// `ral <args>` on a file holding `script`; `None` if it hung and was killed.
pub fn run_with_timeout(
    prefix: &str,
    args: &[&str],
    script: &str,
    timeout: Duration,
) -> Option<Output> {
    let (child, _file) = spawn_script(prefix, args, &[], script);
    wait_with_timeout(child, timeout)
}

/// Spawn `ral <args>` on a file holding `script`, which the path returned
/// removes on drop.
pub fn spawn_script(
    prefix: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    script: &str,
) -> (Child, tempfile::TempPath) {
    let mut file = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(".ral")
        .tempfile()
        .unwrap();
    file.write_all(script.as_bytes()).unwrap();
    let path = file.into_temp_path();
    let child = ral_command()
        .args(args)
        .arg(&path)
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ral");
    (child, path)
}

/// `child`'s output once it has exited and its streams have closed; `None`,
/// the child killed, if that takes longer than `timeout`.
pub fn wait_with_timeout(mut child: Child, timeout: Duration) -> Option<Output> {
    fn drain(pipe: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.map(|mut pipe| pipe.read_to_end(&mut bytes));
            let _ = send.send(bytes);
        });
        receive
    }
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let ended = || {
        let (stdout, stderr) = (
            stdout.recv_timeout(left()).ok()?,
            stderr.recv_timeout(left()).ok()?,
        );
        let status = eventually(left(), || child.try_wait().unwrap())?;
        Some(Output::from(std::process::Output {
            status,
            stdout,
            stderr,
        }))
    };
    let out = { ended }();
    if out.is_none() {
        child.kill().ok();
        child.wait().ok();
    }
    out
}

/// `ral <args>` under `envs`, `input` typed on its stdin, whose end is the
/// session's.
pub fn repl(args: &[&str], envs: &[(&str, PathBuf)], input: &str) -> Output {
    output(ral_command().args(args).envs(envs.iter().cloned()), input)
}

/// A temp `XDG_CONFIG_HOME` holding `ral/rc`, beside an empty `HOME`, so a
/// session finds exactly this rc and no profile of the real user.  The
/// directory must outlive the run.
pub fn rc_home(rc: &str) -> (tempfile::TempDir, Vec<(&'static str, PathBuf)>) {
    let dir = tempfile::tempdir().unwrap();
    let (config, home) = (dir.path().join("config"), dir.path().join("home"));
    std::fs::create_dir_all(config.join("ral")).unwrap();
    std::fs::create_dir(&home).unwrap();
    std::fs::write(config.join("ral").join("rc"), rc).unwrap();
    (dir, vec![("XDG_CONFIG_HOME", config), ("HOME", home)])
}

/// Write `source` as `plugins.ral` under the config directory `config`.
pub fn plugins_ral(config: &Path, source: &str) {
    std::fs::create_dir_all(config.join("ral")).unwrap();
    std::fs::write(config.join("ral").join("plugins.ral"), source).unwrap();
}

/// The rc phrase linking the module at `path` as `name`.
pub fn link(name: &str, path: &Path) -> String {
    let path = ral_core::path::shown(path);
    format!("let {name} = use {}\n", ral_core::syntax::quote_word(&path))
}

/// A canonical scratch directory, removed on drop.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Self {
        let dir = fresh_tmp_path(tag, "d");
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(&dir).unwrap())
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An executable file at `path` holding `source`, its directory made.
#[cfg(unix)]
pub fn executable(path: &Path, source: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    ral_core::test_helper::plant_program(path, source);
}

/// An executable `#!/bin/sh` script at `path` printing `ran`.
#[cfg(unix)]
pub fn script(path: &Path) {
    executable(path, "#!/bin/sh\necho ran\n");
}

/// A named pipe: each end's opening waits for the other's, so neither side
/// guesses when the other is up.
#[cfg(unix)]
pub fn mkfifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(
        unsafe { libc::mkfifo(name.as_ptr(), 0o600) },
        0,
        "{}",
        path.display()
    );
}

/// `paths` as a ral list body: each an `absolute` place, comma-separated.
pub fn places(paths: &[&Path]) -> String {
    (paths.iter())
        .map(|p| format!("`absolute '{}'", ral_core::path::shown(p)))
        .collect::<Vec<_>>()
        .join(", ")
}
