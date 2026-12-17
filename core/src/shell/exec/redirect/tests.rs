use super::*;
use crate::authority::policy::{Capabilities, FsPolicy};
use crate::fact::Reason;
use crate::path::{FrozenPath, utf8};
use crate::shell::runtime::{Break, CapturePolicy};
use crate::test_helper::{core_shell, layer, real};
use std::path::{Path, PathBuf};

const DISCARD: &str = if cfg!(windows) {
    r"\\.\NUL"
} else {
    "/dev/null"
};

const MODES: [WriteMode; 3] = [WriteMode::Write, WriteMode::Stream, WriteMode::Append];

fn text(path: &Path) -> &str {
    utf8(path).expect("test paths are UTF-8")
}

fn scratch() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = real(dir.path()).as_path().to_path_buf();
    (dir, root)
}

/// `> out 2> err`, in the modes given.
fn outputs(out: (WriteMode, &str), err: (WriteMode, &str)) -> Redirects<String> {
    Redirects {
        stdin: None,
        stdout: Some((out.0, out.1.to_owned())),
        stderr: Some(StderrTarget::File(err.0, err.1.to_owned())),
    }
}

/// Write `out` and `err` under `redirects`, with the writes observed.
fn run(shell: &mut Shell, redirects: &Redirects<String>) -> (Settled<Value>, Vec<Write>) {
    let scope = shell.local.audit.open(CapturePolicy::Off);
    let result = with_redirects(redirects, None, &Mooring::adrift(), shell, |shell| {
        shell.write_stdout(b"out\n")?;
        shell.write_stderr(b"err\n")?;
        Ok(Value::UNIT)
    });
    let writes = (shell.local.audit.close(scope).into_iter())
        .filter_map(|seen| match seen.what {
            Observed::Write(write) => Some(write),
            _ => None,
        })
        .collect();
    (result, writes)
}

#[track_caller]
fn assert_shared(result: Settled<Value>, writes: &[Write], err: &str) {
    let Err(Break::Error(error)) = result else {
        panic!("{err}: one file took both streams: {result:?}");
    };
    let Reason::Invalid(failure) = &error.reason else {
        panic!("{err}: {:?}", error.reason);
    };
    assert_eq!(failure.cause, InvalidCause::SharedOutput(err.to_owned()));
    assert!(
        matches!(writes, [write] if write.path == err && write.outcome == WriteOutcome::Failed),
        "{writes:?}"
    );
}

#[test]
fn one_file_bound_to_both_streams_is_refused_untouched() {
    let (_dir, root) = scratch();
    let (present, absent) = (root.join("present"), root.join("absent"));
    std::fs::write(&present, "old\n").unwrap();
    let mut shell = core_shell();
    for out in MODES {
        for err in MODES {
            for file in [&present, &absent] {
                let file = text(file);
                let (result, writes) = run(&mut shell, &outputs((out, file), (err, file)));
                assert_shared(result, &writes, file);
            }
        }
    }
    assert_eq!(std::fs::read(&present).unwrap(), b"old\n");
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "nothing was created or left staged"
    );
}

#[cfg(unix)]
#[test]
fn two_names_of_one_file_are_one_file() {
    let (_dir, root) = scratch();
    let [file, hard, soft, dangling] = ["file", "hard", "soft", "dangling"].map(|n| root.join(n));
    std::fs::write(&file, "old\n").unwrap();
    std::fs::hard_link(&file, &hard).unwrap();
    std::os::unix::fs::symlink(&file, &soft).unwrap();
    std::os::unix::fs::symlink(root.join("absent"), &dangling).unwrap();
    let absent = root.join("absent");
    let mut shell = core_shell();
    for (out, err) in [
        (&file, &hard),
        (&hard, &file),
        (&file, &soft),
        (&soft, &hard),
        (&absent, &dangling),
    ] {
        let (out, err) = (text(out), text(err));
        let redirects = outputs((WriteMode::Stream, out), (WriteMode::Stream, err));
        let (result, writes) = run(&mut shell, &redirects);
        assert_shared(result, &writes, err);
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"old\n");
    assert!(!absent.exists());
}

#[test]
fn two_files_take_a_stream_each_and_the_discard_device_takes_both() {
    let (_dir, root) = scratch();
    let (out, err) = (root.join("out"), root.join("err"));
    let mut shell = core_shell();

    let two = outputs(
        (WriteMode::Write, text(&out)),
        (WriteMode::Stream, text(&err)),
    );
    let (result, writes) = run(&mut shell, &two);
    result.unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"out\n");
    assert_eq!(std::fs::read(&err).unwrap(), b"err\n");
    assert_eq!(writes.len(), 2);

    let discarded = outputs((WriteMode::Write, DISCARD), (WriteMode::Stream, DISCARD));
    let (result, writes) = run(&mut shell, &discarded);
    result.unwrap();
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn a_refused_stderr_leaves_stdouts_file_untouched() {
    let (_dir, root) = scratch();
    let (open, denied) = (root.join("open"), root.join("denied"));
    std::fs::write(&open, "keep\n").unwrap();
    std::fs::write(&denied, "secret\n").unwrap();
    let frozen = |path: &Path| FrozenPath::from_surface(text(path));
    let grant = layer(Capabilities {
        fs: Some(FsPolicy {
            read_prefixes: vec![frozen(&root)],
            write_prefixes: vec![frozen(&root)],
            deny_paths: vec![frozen(&denied)],
        }),
        ..Capabilities::default()
    });
    let redirects = outputs(
        (WriteMode::Stream, text(&open)),
        (WriteMode::Stream, text(&denied)),
    );
    let (result, writes) = core_shell().with_layer(grant, |shell| run(shell, &redirects));
    assert!(
        matches!(&result, Err(Break::Error(e)) if matches!(e.reason, Reason::Denied(_))),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&open).unwrap(), b"keep\n");
    assert!(
        matches!(writes.as_slice(), [write] if write.outcome == WriteOutcome::Failed),
        "{writes:?}"
    );
}

/// Opening a FIFO for stdout waits for its reader, and stderr's file may be
/// made meanwhile.
#[cfg(unix)]
#[test]
fn stderrs_file_may_appear_while_stdout_waits_on_a_fifo() {
    use std::time::Duration;

    let (_dir, root) = scratch();
    let (fifo, err) = (root.join("fifo"), root.join("err"));
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());

    let reader = std::thread::spawn({
        let (fifo, err) = (fifo.clone(), err.clone());
        move || {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(err, "other\n").unwrap();
            std::fs::read(fifo).unwrap()
        }
    });
    let redirects = outputs(
        (WriteMode::Stream, text(&fifo)),
        (WriteMode::Append, text(&err)),
    );
    let (result, _) = run(&mut core_shell(), &redirects);
    result.unwrap();
    assert_eq!(reader.join().unwrap(), b"out\n");
    assert_eq!(std::fs::read(&err).unwrap(), b"other\nerr\n");
}

#[test]
fn absent_targets_colliding_under_case_folding_are_refused() {
    let (_dir, root) = scratch();
    let (upper, lower) = (root.join("Out"), root.join("out"));
    let mut shell = core_shell();
    let redirects = outputs(
        (WriteMode::Write, text(&upper)),
        (WriteMode::Write, text(&lower)),
    );
    let (result, writes) = run(&mut shell, &redirects);
    assert_shared(result, &writes, text(&lower));
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        0,
        "neither file was created"
    );
}

#[test]
fn shared_output_is_refused_before_opening_stdin() {
    let (_dir, root) = scratch();
    let (input, log) = (root.join("input"), root.join("log"));
    std::fs::write(&input, "in\n").unwrap();
    let mut shell = core_shell();
    let redirects = Redirects {
        stdin: Some(StdinSource::File(text(&input).to_owned())),
        stdout: Some((WriteMode::Write, text(&log).to_owned())),
        stderr: Some(StderrTarget::File(WriteMode::Write, text(&log).to_owned())),
    };
    let scope = shell.local.audit.open(CapturePolicy::Off);
    let result = with_redirects(&redirects, None, &Mooring::adrift(), &mut shell, |_| {
        Ok(Value::UNIT)
    });
    let observed = shell.local.audit.close(scope);
    assert!(
        !observed
            .iter()
            .any(|seen| matches!(seen.what, Observed::Read(_))),
        "stdin was observed before outputs were checked: {observed:?}"
    );
    let writes: Vec<Write> = observed
        .into_iter()
        .filter_map(|seen| match seen.what {
            Observed::Write(write) => Some(write),
            _ => None,
        })
        .collect();
    assert_shared(result, &writes, text(&log));
    assert!(!log.exists());
}
