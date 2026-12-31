use super::*;
use crate::app::ExarchateLock;
use crate::record::{
    AgentCommand, Authored, Decision, Line, LocalControl, LocalPost, LocalRow, LocalSender,
    LocalTranscript, ModelSelection, NonEmpty, PostId, Started, ViewEvent, Voice, commit_line,
};
use crate::tui::app::tests::app_of;
use ral_core::own::{OwnDir, TestDir};

fn managed(tag: &str) -> (ExarchateDir, TestDir) {
    let state = OwnDir::for_test(tag).unwrap();
    let project = state.make_dir("project").unwrap();
    let dir = project.make_dir("run").unwrap();
    (
        ExarchateDir {
            app: crate::app::EXARCH,
            state: (*state).clone(),
            project,
            dir,
        },
        state,
    )
}

fn started(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: ModelSelection::for_test("test"),
        grants: ral_core::protocol::RecordedGrants::default(),
        began: None,
    }
}

fn head() -> Line {
    Line::Decision(Decision::Start {
        started: started("main"),
        tools: false,
        place: None,
        returns: false,
        machine: false,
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
    })
    .into()
}

fn append(out: &mut impl Write, line: &Line) {
    out.write_all(&commit_line(line)).unwrap();
    out.write_all(b"\n").unwrap();
}

fn conversation(dir: &OwnDir) {
    let mut file = dir.open_write(RECORD).unwrap();
    append(&mut file, &head());
    let answer = Authored::Transcript(LocalTranscript::AssistantMessage {
        turn: 2,
        message: genai::chat::ChatMessage::assistant("the answer\n"),
        stop_reason: None,
        reply_author: None,
    });
    append(
        &mut file,
        &local(prompt(1, "first prompt"), vec![answer.into()]),
    );
    append(
        &mut file,
        &local(
            LocalControl::Posted(LocalPost {
                sender: LocalSender::Command(AgentCommand::Clear),
                text: "/clear".into(),
                pictures: Vec::new(),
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
    append(&mut file, &local(prompt(3, "second prompt"), Vec::new()));
}

#[test]
fn export_of_a_held_exarchate_keeps_the_preclear_transcript_and_ignores_a_torn_tail_without_mutation()
 {
    let (held, _state) = managed("export");
    let _lock = ExarchateLock::try_acquire(&held.dir).unwrap();
    conversation(&held.dir);
    let mut file = held.dir.append(RECORD).unwrap();
    file.write_all(br#"{"sum":"0123456789abcdef","commit":{"records":["#)
        .unwrap();
    let before = held.dir.read(RECORD).unwrap();
    let dest = held.state.path().join("export.txt");
    export_exarchate(&held, None, Some(&dest)).unwrap();
    let text = std::fs::read_to_string(dest).unwrap();
    let positions = ["first prompt", "the answer", "second prompt"].map(|s| text.find(s).unwrap());
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{text:?}"
    );
    assert_eq!(held.dir.read(RECORD).unwrap(), before);
    assert_eq!(
        ExarchateLock::try_existing(&held.dir).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn export_never_creates_a_lock_or_destination_on_refusal() {
    let (held, _state) = managed("refused-export");
    let dest = held.state.path().join("absent.txt");
    let unpublished = export_exarchate(&held, None, Some(&dest)).unwrap_err();
    assert!(unpublished.contains("not published"), "{unpublished}");
    assert!(held.dir.stat("run.lock").is_none());
    let _lock = ExarchateLock::try_acquire(&held.dir).unwrap();
    let starting = export_exarchate(&held, None, Some(&dest)).unwrap_err();
    assert!(starting.contains("not published"), "{starting}");
    assert!(held.dir.stat(RECORD).is_none());
    held.dir.make_dir(RECORD).unwrap();
    assert!(export_exarchate(&held, None, Some(&dest)).is_err());
    assert!(!dest.exists());
}

#[test]
fn invalid_source_and_failed_sync_refuse_before_opening_the_destination() {
    for invalid in [false, true] {
        let (held, _state) = managed("export-fails");
        if invalid {
            let mut file = held.dir.open_write(RECORD).unwrap();
            append(&mut file, &head());
            file.write_all(b"not JSON\n").unwrap();
            append(&mut file, &local(prompt(1, "past the damage"), Vec::new()));
        } else {
            conversation(&held.dir);
            BEFORE_EXPORT_SYNC
                .with(|before| before.set(Some(|| Err(io::Error::other("sync failed")))));
        }
        let before = held.dir.read(RECORD).unwrap();
        let dest = held.state.path().join("absent.txt");
        assert!(export_exarchate(&held, None, Some(&dest)).is_err());
        assert!(!dest.exists());
        assert_eq!(held.dir.read(RECORD).unwrap(), before);
        assert!(held.dir.stat("run.lock").is_none());
    }
}

#[cfg(unix)]
#[test]
fn export_refuses_record_links_and_special_files() {
    use std::ffi::CString;
    use std::os::unix::{ffi::OsStrExt as _, fs::symlink};
    let (held, _state) = managed("export-source-kinds");
    conversation(&held.dir);
    held.dir.rename(RECORD, "original.jsonl").unwrap();
    symlink("original.jsonl", held.dir.path().join(RECORD)).unwrap();
    let error = export_exarchate(&held, None, None).unwrap_err();
    assert!(error.contains("is a link"), "{error}");
    let (held, _state) = managed("export-fifo");
    let fifo = CString::new(held.dir.path().join(RECORD).as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo reads this NUL-terminated path without retaining it.
    assert_eq!(
        unsafe { libc::mkfifo(fifo.as_ptr(), libc::S_IRUSR | libc::S_IWUSR) },
        0
    );
    let error = export_exarchate(&held, None, None).unwrap_err();
    assert!(error.contains("regular file"), "{error}");
}

#[test]
fn a_live_export_certifies_what_it_reads_and_excludes_later_rows() {
    use crate::agent::testkit::{close_exchange, trunk};
    let mut agent = trunk(false);
    close_exchange(&mut agent, "first", "reply");
    let (_app, served) = app_of(&agent);
    let recorder = agent.emitter();
    let line = crate::exarchate::commits(recorder).last().unwrap().number();
    assert!(!recorder.is_synced());
    let _later = recorder
        .emit(ViewEvent::Thinking {
            text: "not in the export\n".into(),
        })
        .unwrap();
    let export = |line, name: &str| {
        let dest = agent.dir().path().join(name);
        export_to(&*served.0, agent.id(), line, &dest).map(|()| dest)
    };
    let text = std::fs::read_to_string(export(line, "first.txt").unwrap()).unwrap();
    recorder.assert_synced_through(line);
    assert!(text.contains("first") && !text.contains("not in the export"));
    let later = crate::exarchate::commits(recorder).last().unwrap().number();
    let text = std::fs::read_to_string(export(later, "second.txt").unwrap()).unwrap();
    assert!(text.contains("not in the export"));
}

#[test]
fn export_lists_closed_heads_on_ambiguity_and_renders_only_the_explicit_id() {
    use crate::agent::{
        Agent, TestLaunch,
        testkit::{close_exchange, human_child},
    };
    use crate::record::{Cause, Memory};

    let (held, _state) = managed("export-closed");
    let lock = ExarchateLock::try_acquire(&held.dir).unwrap();
    let mut launch = TestLaunch::new("system");
    launch.policy.dir = held.dir.clone();
    let mut root = Agent::for_test_with(launch).unwrap();
    let mut closed = human_child(&mut root, Memory::Amnemon, Some("2".into())).unwrap();
    let mut later = human_child(&mut root, Memory::Amnemon, Some("later".into())).unwrap();
    assert_eq!((closed.id().get(), later.id().get()), (1, 2));
    close_exchange(&mut root, "first prompt", "reply");
    close_exchange(&mut closed, "closed prompt", "reply");
    close_exchange(&mut later, "later prompt", "reply");
    closed.mailbox.close(Cause::Ended, None).unwrap();
    drop((later, closed, root, lock));

    let before = held.dir.read(RECORD).unwrap();
    let dest = held.state.path().join("export.txt");
    for (selector, message) in [
        (None, "exactly one agent that answers to you"),
        (Some("2"), "ambiguous agent"),
        (Some("missing"), "no agent matches"),
    ] {
        let error = export_exarchate(&held, selector, Some(&dest)).unwrap_err();
        for expected in [message, "id:0 (exarch)", "id:1 (2)", "id:2 (later)"] {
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
        export_exarchate(&held, Some(selector), Some(&dest)).unwrap();
        let rendered = std::fs::read_to_string(&dest).unwrap();
        for prompt in ["first prompt", "closed prompt", "later prompt"] {
            assert_eq!(
                rendered.contains(prompt),
                prompt == expected,
                "{selector}: {rendered}"
            );
        }
    }
    assert_eq!(held.dir.read(RECORD).unwrap(), before);
}

#[test]
fn an_export_without_a_name_takes_the_open_root() {
    let [closed, open, helper] = [0, 1, 2].map(AgentId::new);
    let heads = [
        (closed, Lineage::Start, "old"),
        (open, Lineage::New { actor: closed }, "main"),
        (helper, Lineage::Helper { parent: open }, "aide"),
    ];
    let chosen = select_agent(None, [open].into_iter(), heads.into_iter());
    assert_eq!(chosen.unwrap(), open);
    let chosen = select_agent(None, std::iter::empty(), heads[1..].iter().copied());
    assert_eq!(chosen.unwrap(), open, "else the one root");
    assert!(select_agent(None, std::iter::empty(), heads.into_iter()).is_err());
}
