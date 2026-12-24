use super::*;
use crate::app::RunLock;
use crate::record::{
    Authored, Decision, Display, Line, LocalControl, LocalPost, LocalRow, LocalSender,
    LocalTranscript, NonEmpty, PostId, Presentation, Selected, Started, Verb, Voice, commit_line,
};
use ral_core::own::{OwnDir, TestDir};

fn managed(tag: &str) -> (ManagedRun, TestDir) {
    let state = OwnDir::for_test(tag).unwrap();
    let project = state.make_dir("project").unwrap();
    let run = project.make_dir("run").unwrap();
    (
        ManagedRun {
            app: crate::app::EXARCH,
            state: (*state).clone(),
            project,
            run,
        },
        state,
    )
}

fn export_held(held: &ManagedRun, agent: Option<&str>, dest: Option<&Path>) -> Result<(), String> {
    let (_lock, tree) = crate::locked_scan(&held.run)?.map_err(|why| why.to_string())?;
    export_run(held, tree, agent, dest)
}

fn started(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: Selected::for_test("test"),
        grants: ral_core::protocol::RecordedGrants::default(),
        began: None,
    }
}

fn head() -> Line {
    Line::Decision(Decision::Found {
        started: started("main"),
        resumable: false,
        place: None,
        system: "system".into(),
    })
}

fn local(first: LocalRow, rest: Vec<LocalRow>) -> Line {
    Line::Local {
        agent: AgentId::new(0),
        rows: NonEmpty { first, rest },
    }
}

fn prompt(turn: u64, text: &str) -> LocalRow {
    Authored::Transcript(LocalTranscript::UserPrompt {
        turn,
        text: text.into(),
        voice: Voice::Human,
        preface: None,
    })
    .into()
}

fn append(out: &mut impl Write, line: &Line) {
    out.write_all(&commit_line(line)).unwrap();
    out.write_all(b"\n").unwrap();
}

fn conversation(run: &OwnDir) {
    let mut file = run.open_write(RECORD).unwrap();
    append(&mut file, &head());
    let answer = Presentation::Display(Display::Answer {
        text: "the answer\n".into(),
    });
    append(
        &mut file,
        &local(
            prompt(1, "first prompt"),
            vec![Authored::Present(answer).into()],
        ),
    );
    append(
        &mut file,
        &local(
            LocalControl::Posted(LocalPost {
                sender: LocalSender::Command(Verb::Clear),
                text: "/clear".into(),
            })
            .into(),
            Vec::new(),
        ),
    );
    let command: PostId = serde_json::from_value(serde_json::json!(3)).unwrap();
    append(
        &mut file,
        &Line::Decision(Decision::Clear {
            owner: AgentId::new(0),
            command,
            closed: Vec::new(),
            withdrawn: Vec::new(),
        }),
    );
    append(&mut file, &local(prompt(2, "second prompt"), Vec::new()));
}

#[test]
fn inactive_export_keeps_the_preclear_transcript_and_ignores_a_torn_tail_without_mutation() {
    let (held, _state) = managed("export");
    drop(held.run.open_write("run.lock").unwrap());
    conversation(&held.run);
    let mut file = held.run.append(RECORD).unwrap();
    file.write_all(br#"{"sum":"0123456789abcdef","commit":{"records":["#)
        .unwrap();
    let before = held.run.read(RECORD).unwrap();
    let dest = held.state.path().join("export.txt");
    export_held(&held, None, Some(&dest)).unwrap();
    let text = std::fs::read_to_string(dest).unwrap();
    let positions = ["first prompt", "the answer", "second prompt"].map(|s| text.find(s).unwrap());
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{text:?}"
    );
    assert_eq!(held.run.read(RECORD).unwrap(), before);
    RunLock::try_existing(&held.run).unwrap();
}

#[test]
fn inactive_export_never_creates_a_lock_or_destination_on_refusal() {
    let (held, _state) = managed("refused-export");
    let dest = held.state.path().join("absent.txt");
    assert!(export_held(&held, None, Some(&dest)).is_err());
    assert!(held.run.stat("run.lock").is_none());
    assert!(!dest.exists());
    let lock = RunLock::try_acquire(&held.run).unwrap();
    let founding = export_held(&held, None, Some(&dest)).unwrap_err();
    assert!(founding.contains("not published"), "{founding}");
    assert!(held.run.stat(RECORD).is_none());
    held.run.make_dir(RECORD).unwrap();
    let locked = export_held(&held, None, Some(&dest)).unwrap_err();
    assert!(locked.contains("lock"), "{locked}");
    drop(lock);
    assert!(export_held(&held, None, Some(&dest)).is_err());
    assert!(!dest.exists());
}

#[test]
fn invalid_source_and_failed_sync_refuse_before_opening_the_destination() {
    for invalid in [false, true] {
        let (held, _state) = managed("export-fails");
        drop(held.run.open_write("run.lock").unwrap());
        if invalid {
            let mut file = held.run.open_write(RECORD).unwrap();
            append(&mut file, &head());
            file.write_all(b"not JSON\n").unwrap();
            append(&mut file, &local(prompt(1, "past the damage"), Vec::new()));
        } else {
            conversation(&held.run);
            BEFORE_EXPORT_SYNC
                .with(|before| before.set(Some(|| Err(io::Error::other("sync failed")))));
        }
        let before = held.run.read(RECORD).unwrap();
        let dest = held.state.path().join("absent.txt");
        assert!(export_held(&held, None, Some(&dest)).is_err());
        assert!(!dest.exists());
        assert_eq!(held.run.read(RECORD).unwrap(), before);
        RunLock::try_existing(&held.run).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn inactive_export_refuses_record_links_and_special_files() {
    use std::ffi::CString;
    use std::os::unix::{ffi::OsStrExt as _, fs::symlink};
    let (held, _state) = managed("export-source-kinds");
    drop(held.run.open_write("run.lock").unwrap());
    conversation(&held.run);
    held.run.rename(RECORD, "original.jsonl").unwrap();
    symlink("original.jsonl", held.run.path().join(RECORD)).unwrap();
    let error = export_held(&held, None, None).unwrap_err();
    assert!(error.contains("is a link"), "{error}");
    let (held, _state) = managed("export-fifo");
    drop(held.run.open_write("run.lock").unwrap());
    let fifo = CString::new(held.run.path().join(RECORD).as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo reads this NUL-terminated path without retaining it.
    assert_eq!(
        unsafe { libc::mkfifo(fifo.as_ptr(), libc::S_IRUSR | libc::S_IWUSR) },
        0
    );
    let error = export_held(&held, None, None).unwrap_err();
    assert!(error.contains("regular file"), "{error}");
}

#[test]
fn live_snapshot_certifies_what_it_reads_and_excludes_later_rows() {
    use crate::agent::testkit::{close_exchange, trunk};
    let mut agent = trunk(false);
    close_exchange(&mut agent, "first", "reply");
    let recorder = agent.seam();
    let reader = recorder.reader();
    assert!(!recorder.is_synced());
    let snapshot = reader.snapshot().unwrap();
    assert!(recorder.is_synced());
    let _later = recorder
        .emit(Display::Answer {
            text: "not in snapshot\n".into(),
        })
        .unwrap();
    let text = String::from_utf8(rendered(&snapshot).unwrap()).unwrap();
    assert!(text.contains("first") && !text.contains("not in snapshot"));
    let out = rendered(&reader.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("not in snapshot"));

    let mut record = agent.run_dir().open_update(RECORD).unwrap();
    record.write_all(b"damage").unwrap();
    let dest = agent.run_dir().path().join("export.txt");
    assert!(export_to(&snapshot, &dest).is_err());
    assert!(!dest.exists(), "the name stays free for the next try");
}

#[test]
fn inactive_export_lists_closed_heads_on_ambiguity_and_renders_only_the_explicit_id() {
    use crate::agent::{
        Agent, TestLaunch,
        testkit::{close_exchange, human_child},
    };
    use crate::record::{Cause, Memory};

    let (held, _state) = managed("export-closed");
    let lock = RunLock::try_acquire(&held.run).unwrap();
    let mut launch = TestLaunch::new("system");
    launch.policy.run_dir = held.run.clone();
    let mut root = Agent::for_test_with(launch).unwrap();
    let mut closed = human_child(&mut root, Memory::Amnemon, Some("2".into())).unwrap();
    let mut later = human_child(&mut root, Memory::Amnemon, Some("later".into())).unwrap();
    assert_eq!((closed.id().get(), later.id().get()), (1, 2));
    close_exchange(&mut root, "founding prompt", "reply");
    close_exchange(&mut closed, "closed prompt", "reply");
    close_exchange(&mut later, "later prompt", "reply");
    closed.mailbox.close(Cause::Ended, None).unwrap();
    drop((later, closed, root, lock));

    let before = held.run.read(RECORD).unwrap();
    let dest = held.state.path().join("export.txt");
    for (selector, message) in [
        (None, "exactly one human root"),
        (Some("2"), "ambiguous agent"),
        (Some("missing"), "no agent matches"),
    ] {
        let error = export_held(&held, selector, Some(&dest)).unwrap_err();
        for expected in [message, "id:0 (main)", "id:1 (2)", "id:2 (later)"] {
            assert!(error.contains(expected), "{error}");
        }
        assert!(!dest.exists());
    }
    for (selector, expected) in [
        ("id:1", "closed prompt"),
        ("id:2", "later prompt"),
        ("later", "later prompt"),
    ] {
        let dest = held
            .state
            .path()
            .join(format!("{selector}.txt").replace(':', "-"));
        export_held(&held, Some(selector), Some(&dest)).unwrap();
        let rendered = std::fs::read_to_string(&dest).unwrap();
        for prompt in ["founding prompt", "closed prompt", "later prompt"] {
            assert_eq!(
                rendered.contains(prompt),
                prompt == expected,
                "{selector}: {rendered}"
            );
        }
    }
    assert_eq!(held.run.read(RECORD).unwrap(), before);
}
