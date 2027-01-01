use super::*;
use crate::authority::grant::value::{Grant, Side, listed};
use crate::fact::Reason;
use crate::path::utf8;
use crate::shell::runtime::{Break, CapturePolicy};
use crate::test_helper::{absolute, core_shell, layer, real};
use std::path::{Path, PathBuf};

const DISCARD: &str = if cfg!(windows) {
    r"\\.\NUL"
} else {
    "/dev/null"
};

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

/// Write `out` and `err` under `redirects`, with the writes observed. No read
/// may be: a shared output is refused before stdin is opened.
fn run(shell: &mut Shell, redirects: &Redirects<String>) -> (Settled<Value>, Vec<Write>) {
    let scope = shell.local.audit.open(CapturePolicy::Off);
    let result = with_redirects(redirects, None, None, &Mooring::adrift(), shell, |shell| {
        shell.write_stdout(b"out\n")?;
        shell.write_stderr(b"err\n")?;
        Ok(Value::UNIT)
    });
    let writes = (shell.local.audit.close(scope).into_iter())
        .filter_map(|seen| match seen.what {
            Observed::Write(write) => Some(write),
            Observed::Read(read) => panic!("stdin was opened: {read:?}"),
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
    assert_eq!(
        failure.detail.cause,
        InvalidCause::SharedOutput(err.to_owned())
    );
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
    for (out, err) in [
        (WriteMode::Write, WriteMode::Write),
        (WriteMode::Stream, WriteMode::Append),
        (WriteMode::Append, WriteMode::Write),
    ] {
        for file in [&present, &absent] {
            let file = text(file);
            let (result, writes) = run(&mut shell, &outputs((out, file), (err, file)));
            assert_shared(result, &writes, file);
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

/// A `..` after a link leaves where the link leads, whatever the spelling folds to.
#[cfg(unix)]
#[test]
fn a_path_folding_to_the_discard_device_is_the_file_it_walks_to() {
    use std::io::Read as _;

    let (_dir, root) = scratch();
    let depth = root.components().count() - 1;
    let deep = root.join(std::iter::repeat_n("a", depth + 2).collect::<PathBuf>());
    std::fs::create_dir_all(&deep).unwrap();
    std::os::unix::fs::symlink(deep, root.join("link")).unwrap();
    let file = root.join("dev/null");
    std::fs::create_dir(root.join("dev")).unwrap();
    std::fs::write(&file, "old\n").unwrap();
    let ups: PathBuf = std::iter::repeat_n("..", depth + 2).collect();
    let spelled = root.join("link").join(ups).join("dev/null");
    let spelled = text(&spelled).to_owned();
    let mut shell = core_shell();

    let stdin = StdinSource::File(spelled.clone());
    let Source::Reader(reader) = open_stdin_source(&stdin, &Mooring::adrift(), &mut shell).unwrap()
    else {
        panic!("a file is read through a reader");
    };
    let mut read = String::new();
    Arc::into_inner(reader)
        .expect("its one holder")
        .interruptible(shell.scope().clone())
        .read_to_string(&mut read)
        .unwrap();
    assert_eq!(read, "old\n");

    let redirects = Redirects {
        stdin: None,
        stdout: Some((WriteMode::Write, spelled)),
        stderr: None,
    };
    with_redirects(
        &redirects,
        None,
        None,
        &Mooring::adrift(),
        &mut shell,
        |shell| {
            shell.write_stdout(b"new\n")?;
            Ok(Value::UNIT)
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new\n");

    // Under a grant the walk's end is judged.
    let grant = layer(Grant {
        allow: Side {
            write: listed([absolute(text(&root))]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(text(&file))]),
            ..Side::default()
        },
    });
    let (result, _) = shell.with_layer(grant, |shell| {
        let spelled = redirects
            .stdout
            .as_ref()
            .map(|(_, path)| path.as_str())
            .unwrap();
        run(
            shell,
            &outputs((WriteMode::Write, spelled), (WriteMode::Stream, DISCARD)),
        )
    });
    assert!(
        matches!(&result, Err(Break::Error(e)) if matches!(e.reason, Reason::Denied(_))),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"new\n");

    // With none, a walk that reaches the device writes it.
    let device = "/dev/../dev/null";
    let through = outputs((WriteMode::Write, device), (WriteMode::Stream, device));
    run(&mut shell, &through).0.unwrap();
}

#[test]
fn a_refused_stderr_leaves_stdouts_file_untouched() {
    let (_dir, root) = scratch();
    let (open, denied) = (root.join("open"), root.join("denied"));
    std::fs::write(&open, "keep\n").unwrap();
    std::fs::write(&denied, "secret\n").unwrap();
    let written_path = |path: &Path| absolute(text(path));
    let grant = layer(Grant {
        allow: Side {
            read: listed([written_path(&root)]),
            write: listed([written_path(&root)]),
            ..Side::default()
        },
        deny: Side {
            read: listed([written_path(&denied)]),
            ..Side::default()
        },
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
            std::thread::sleep(Duration::from_millis(20));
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
    let (result, writes) = run(&mut shell, &redirects);
    assert_shared(result, &writes, text(&log));
    assert!(!log.exists());
}

/// Windows lets a staged file take its target's place only while no other handle to it is open.
#[cfg(windows)]
#[test]
fn a_write_lands_with_no_handle_but_the_staged_files_own() {
    let (_dir, root) = scratch();
    let file = root.join("f");
    let target = crate::syntax::quote_word(text(&file));
    for body in [
        "echo new",
        "within [env: [:, A: b]] { echo new }",
        "grant [] { echo new }",
        "let _ = spawn { return () }\necho new",
    ] {
        std::fs::write(&file, "old\n").unwrap();
        let src = format!("!{{ {body} }} > {target}");
        crate::shell::evaluator::run_source(&src, &mut core_shell()).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new\n", "{body}");
    }
}

/// The length a file declares need not be the length it reads.
#[cfg(target_os = "linux")]
#[test]
fn an_audit_image_is_bounded_by_what_is_read() {
    let mut file = File::open("/proc/kallsyms").unwrap();
    assert_eq!(read_image(&mut file).map(|image| image.len()), None);
}

#[test]
fn a_rewrite_lands_only_on_the_text_it_read() {
    let (_dir, root) = scratch();
    let file = root.join("f");
    let mut shell = core_shell();
    let mut rewrite = |seen: &str| shell.atomic_rewrite(text(&file), seen.as_bytes(), b"new");
    std::fs::write(&file, "other").unwrap();
    assert!(rewrite("old").is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"other");
    std::fs::remove_file(&file).unwrap();
    assert!(rewrite("old").is_err());
    assert!(!file.exists(), "a deleted file is not recreated");
    std::fs::write(&file, "old").unwrap();
    rewrite("old").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "no sibling is left"
    );
}

#[test]
fn a_rewrite_lands_nothing_once_stopped() {
    let (_dir, root) = scratch();
    let file = root.join("f");
    std::fs::write(&file, "old").unwrap();
    let mut shell = core_shell();
    (shell.cancel_handle()).cancel(crate::process::cancel::RootCause::Cancelled);
    assert!(shell.atomic_rewrite(text(&file), b"old", b"new").is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "no sibling is left"
    );
}

/// Only the file that the write was staged for is looked at.
#[cfg(unix)]
#[test]
fn a_rewrite_through_a_link_turned_meanwhile_is_refused() {
    let (_dir, root) = scratch();
    let [link, a, b] = ["link", "a", "b"].map(|name| root.join(name));
    std::fs::write(&a, "old").unwrap();
    std::fs::write(&b, "old").unwrap();
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let mut shell = core_shell();
    let staged = locate_output(text(&link), &mut shell).unwrap().unwrap();
    let mut holds = || shell.still_holds(text(&link), b"old", Some(staged.trace()));
    holds().unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    assert!(holds().is_err());
}
