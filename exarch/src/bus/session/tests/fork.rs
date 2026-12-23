use super::*;
use crate::record::tests::assert_sealed_refusal;
use crate::record::{Eviction, Line};
use ral_core::path::Visibility;

/// A birth of `child` from `parent`, inheriting `inherited`.
fn spawn(parent: &AgentLog, child: AgentId, inherited: Inherited) -> Decision {
    Decision::Birth(Birth {
        child,
        actor: parent.id(),
        started: Started {
            name: "forger".into(),
            selected: Selected::for_test("model"),
            grants: RecordedGrants::default(),
        },
        kind: BirthKind::Helper {
            task: "task".into(),
            inherited: Some(inherited),
        },
        system: String::new(),
        rows: Vec::new(),
    })
}

/// A run extended by a birth that inherits anything but its actor's own linked
/// rows is refused.
fn refuses_at_scan(parent: &AgentLog, inherited: Inherited) {
    let image = fixture_dir("refused-link");
    let record = parent.context().run_dir().read(RECORD).unwrap();
    drop(image.publish(RECORD, &record, Visibility::Private).unwrap());
    let line = Line::Decision(spawn(parent, AgentId::new(9), inherited));
    assert_sealed_refusal(&image, &line, "exact snapshot");
}

fn read_openings(log: &AgentLog, turns: &[u64]) -> Vec<String> {
    let read = log.context().read_transcript(turns).unwrap();
    openings(&read).into_iter().map(Into::into).collect()
}

/// A seed cuts in front of a call that owes its result, whatever edit followed
/// it; a read of that turn goes to its origin and answers the whole of it.
#[test]
fn a_seed_never_owes_a_tool_result_and_its_turn_reads_back_from_its_origin() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "one", "one");
    parent
        .append_user("two".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("call-1"), None, None)
        .unwrap();
    parent
        .evict(span(1, 2), None, EditAuthority::Model)
        .unwrap();

    let mut child = mnemon(&parent, AgentId::new(1));
    let seeded = child.context().rendered();
    let last = seeded.last().unwrap();
    assert_eq!(last.content.first_text(), Some("two"), "{seeded:?}");
    let read = |child: &AgentLog| child.context().read_transcript(&[3, 4]).unwrap();
    let whole = read(&child);
    assert!(
        whole
            .iter()
            .flat_map(|turn| &turn.messages)
            .flat_map(|message| &message.parts)
            .any(|part| matches!(part, TranscriptPart::Program { source, .. } if source == "pwd"))
    );
    complete_round(&mut child, "the child's own", "answer");
    child
        .evict(span(1, 4), None, EditAuthority::Harness)
        .unwrap();
    assert_eq!(format!("{:?}", read(&child)), format!("{whole:?}"));
}

#[test]
fn a_fork_drops_partial_batches_and_keeps_complete_results_in_order() {
    let mut parent = fresh_root();
    parent
        .append_user("where?".into(), None, Voice::Human, None)
        .unwrap();
    let shown = |log: &AgentLog| serde_json::to_vec(&log.context().rendered()).unwrap();
    let (prompt, prompt_bytes) = (shown(&parent), parent.context().history_bytes());
    let batch = ["a", "c", "b"].map(tool_call).to_vec();
    parent
        .append_assistant(ChatMessage::assistant(batch), None, None)
        .unwrap();
    complete_tool(&mut parent, "a", "result for a");
    let child = mnemon(&parent, AgentId::new(1));
    let grandchild = mnemon(&child, AgentId::new(2));
    for fork in [&child, &grandchild] {
        assert_eq!(shown(fork), prompt);
        assert_eq!(fork.context().history_bytes(), prompt_bytes);
        assert_eq!(fork.context().pending_calls().next(), None);
        assert_eq!(
            fork.context().linked()[1].at,
            parent.context().linked()[1].at
        );
    }

    for id in ["c", "b"] {
        let result = ToolResult {
            id: id.into(),
            content: format!("result for {id}"),
        };
        parent
            .answer_call(Forensic::Cancelled.into(), result)
            .unwrap();
    }
    let child = mnemon(&parent, AgentId::new(3));
    assert_eq!(shown(&child), shown(&parent));
    assert_eq!(
        child.context().history_bytes(),
        parent.context().history_bytes()
    );
    assert_eq!(
        child.context().linked()[1].at,
        parent.context().linked()[1].at
    );
    let (mut swapped, _) = parent.prepare_inheritance();
    swapped.turns[1].at.loci.swap(2, 3);
    refuses_at_scan(&parent, swapped);
}

/// The lineage is one address space: what the parent evicted before the
/// fork is still the child's to read, under the number the parent gave
/// it, and the child's own ids start above every one of them.
#[test]
fn a_mnemon_child_reads_an_ancestors_evicted_turns_and_mints_ids_above_it() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three", "four"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent
        .evict(span(1, 6), None, EditAuthority::Harness)
        .unwrap();

    let selected = Selected::for_test("child-model");
    let mut child = fork_selected(&parent, AgentId::new(1), selected.clone());
    let lines = commits(child.seam());
    let [head] = lines.as_slice() else {
        panic!("an inherited opening is one line");
    };
    assert_eq!(head.prev(), 0);
    assert_eq!(
        head.records().first.locus().seq().index(),
        1,
        "the actor's row retains global slot zero"
    );
    let [task, inherited, system] = head.records().rest.as_slice() else {
        panic!("inheritance and system follow the head");
    };
    assert!(matches!(
        head.records().first.value(),
        Record::Control(Control::SessionStarted { lineage, started })
            if started.selected == selected && *lineage == (Lineage::Helper { parent: parent.id() })
    ));
    assert!(
        matches!(task.value(), Record::Control(Control::Posted(Post { sender: Sender::Agent { from }, .. })) if *from == parent.id())
    );
    assert!(matches!(
        inherited.value(),
        Record::Transcript(Transcript::Inherited { turns, evictions })
            if turns.iter().map(|link| link.row.id).eq(1..=8) && *evictions == parent.context().evictions()
    ));
    assert!(
        matches!(system.value(), Record::Transcript(Transcript::System { text }) if text.is_empty())
    );
    assert_eq!(
        survey(child.context()),
        [(1, 6), (7, 7), (8, 8)],
        "the parent's eviction and surviving turns cross under the parent's own ids"
    );
    complete_round(&mut child, "the child's own", "answer");
    assert_eq!(child.context().current_prompt(), Some(9));

    let read = child
        .context()
        .read_transcript(&[3, 4])
        .expect("an ancestor's evicted turns are in the lineage's transcript");
    assert_eq!(
        read.iter().map(|turn| turn.turn).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(
        read.iter().map(|turn| turn.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant]
    );
    assert_eq!(openings(&read), vec!["two", "two"]);

    let mut grandchild = mnemon(&child, AgentId::new(2));
    let read = grandchild
        .context()
        .read_transcript(&[3, 4])
        .expect("two links back is still the same transcript");
    assert_eq!(openings(&read), vec!["two", "two"]);
    complete_round(&mut grandchild, "the grandchild's own", "answer");
    assert_eq!(grandchild.context().current_prompt(), Some(11));
}

/// A `/rewind` or `/clear` can leave a parent with no turn in context: a fork
/// carries the withdrawn rows, unmarked and readable, and mints above them.
#[test]
fn a_fork_carries_withdrawn_rows_unmarked_and_readable() {
    for clear in [false, true] {
        let mut parent = fresh_root();
        complete_round(&mut parent, "one", "one");
        complete_round(&mut parent, "two", "two");
        if clear {
            clear_root(&mut parent);
        } else {
            parent.rewind(1).unwrap();
        }
        let mut child = mnemon(&parent, AgentId::new(1));
        let index = child.context().transcript_index();
        assert_eq!(index.len(), 4);
        assert!(index.iter().all(|row| row.location == Location::Withdrawn));
        assert_eq!(child.context().rendered().len(), 0);
        assert_eq!(read_openings(&child, &[3, 4]), ["two", "two"]);
        complete_round(&mut child, "first", "answer");
        assert_eq!(child.context().current_prompt(), Some(5));
    }
}

#[test]
fn an_inherited_table_keeps_evictions() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut parent, prompt, prompt);
    }
    for (from, to, note) in [(3, 4, "inner"), (2, 5, "outer")] {
        parent
            .evict(span(from, to), Some(note.into()), EditAuthority::Model)
            .unwrap();
    }
    let mut child = mnemon(&parent, AgentId::new(1));
    let located = |log: &AgentLog| -> Vec<_> {
        let index = log.context().transcript_index().into_iter();
        index.map(|row| (row.span, row.location)).collect()
    };
    assert_eq!(located(&child), located(&parent));
    complete_round(&mut child, "four", "four");
    assert_same_context(child.context(), &read_context(&child), "after a birth");

    let inherited = ItemKind::Turn(TurnKind::Inherited);
    let own = ItemKind::Turn(TurnKind::Own);
    let index = child.context().transcript_index();
    let rows = index
        .iter()
        .map(|row| (row.span, row.role, row.kind, row.location, &*row.label));
    assert!(index.iter().all(|row| row.bytes > 0));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            (span(1, 1), Role::User, inherited, Location::Resident, "one"),
            (
                span(2, 5),
                Role::User,
                ItemKind::Eviction,
                Location::Resident,
                "outer"
            ),
            (span(2, 2), Role::Assistant, inherited, under(2, 5), "one"),
            (
                span(3, 4),
                Role::User,
                ItemKind::Eviction,
                under(2, 5),
                "inner"
            ),
            (span(3, 3), Role::User, inherited, under(3, 4), "two"),
            (span(4, 4), Role::Assistant, inherited, under(3, 4), "two"),
            (span(5, 5), Role::User, inherited, under(2, 5), "three"),
            (
                span(6, 6),
                Role::Assistant,
                inherited,
                Location::Resident,
                "three"
            ),
            (span(7, 7), Role::User, own, Location::Resident, "four"),
            (span(8, 8), Role::Assistant, own, Location::Resident, "four"),
        ]
    );
}

#[test]
fn live_and_scan_refuse_forged_inheritance_of_departed_turns() {
    let forgeries: [fn(&mut Inherited); 3] = [
        |link| {
            link.evictions.push(Eviction {
                span: span(4, 6),
                note: Some("forged eviction".into()),
                by: EditAuthority::Model,
            });
        },
        |link| link.turns[2].row.location = under(2, 5),
        |link| {
            link.turns
                .retain(|row| row.row.location != Location::Withdrawn);
        },
    ];
    for forge in forgeries {
        let mut parent = fresh_root();
        for prompt in ["one", "two", "three", "four"] {
            complete_round(&mut parent, prompt, prompt);
        }
        for (from, to) in [(3, 4), (2, 5)] {
            parent
                .evict(span(from, to), None, EditAuthority::Model)
                .unwrap();
        }
        parent.rewind(7).unwrap();
        let (actor, _) = parent.prepare_inheritance();
        assert_eq!(actor.turns[2].row.location, under(3, 4));
        assert_eq!(actor.turns[6].row.location, Location::Withdrawn);
        let mut forged = actor.clone();
        forge(&mut forged);
        assert_ne!(actor, forged);
        refuses_at_scan(&parent, forged.clone());

        let child = AgentId::new(1);
        let dir = parent.context().run_dir();
        let before = dir.read(RECORD).unwrap();
        let run = parent.seam().run();
        let mut context = parent.context().clone();
        assert!(matches!(
            run.write(spawn(&parent, child, forged), Some(&mut context)),
            Err(Unavailable::Ended)
        ));
        assert_eq!(dir.read(RECORD).unwrap(), before);
        assert!(run.last(child).is_err());
        let fault = parent.seam().fault().unwrap();
        assert!(matches!(fault.cause(), Cause::Refused(_)));
    }
}

/// A pointer whose file will not answer refuses the turn behind it by
/// path and by the fault the read actually met — a line that will not
/// read back, or a file that will not open — and never by calling an
/// turn the lineage recorded unrecorded. Nothing remembers the
/// break, so the second read tries the file again.
#[test]
fn a_broken_ancestry_link_is_refused_by_path_and_fault() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "first", "first");
    let child = mnemon(&parent, AgentId::new(1));
    let path = record_path(&parent);
    let bytes = fs::read_to_string(&path).unwrap().replace("first", "other");
    fs::write(&path, bytes).unwrap();
    let err = child.context().read_transcript(&[1]).unwrap_err();
    assert!(
        matches!(err, ContextFailure::ReadBack { source, record, cause: RecordReadFailure::LocusSealMismatch(_), .. }
        if source == parent.id().get().into() && record == ral_core::text::quote_native(path.as_os_str()))
    );
}

/// A pointer names its session by id and is read back against the run's
/// `sessions/` directory, so a run moved whole still resumes and its inherited
/// turns still read back. What resumes is a root that inherited, as `/branch`
/// makes one: a fork's child is no root, and refuses.
#[test]
fn a_moved_run_resumes_and_reads_its_inherited_turns_back() {
    let owner = fixture_dir("movable");
    let run = owner.create_dir("original").unwrap();
    let mut parent = founding(&run, "", RecordedGrants::default());
    complete_round(&mut parent, "one", "answer one");
    let child = mnemon(&parent, AgentId::new(1));
    let id = child.id();
    drop((child, parent, run));
    fs::rename(owner.path().join("original"), owner.path().join("moved")).unwrap();
    let moved = owner.dir("moved").unwrap();
    let back = scanned(&moved);
    let context = back.replay.context(id).unwrap();
    assert_eq!(
        openings(&context.read_transcript(&[1, 2]).unwrap()),
        ["one", "answer one"]
    );
}

/// One search over the whole lineage, in transcript order: the ancestor's
/// evicted turns, the child's own evicted ones, and its resident ones.
#[test]
fn grep_walks_ancestors_freed_and_resident_turns_in_order() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    complete_round(&mut parent, "the lexer is fine", "nothing to do");
    parent
        .evict(span(1, 2), None, EditAuthority::Harness)
        .unwrap();
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    child
        .evict(span(3, 4), None, EditAuthority::Harness)
        .unwrap();
    let the = |turns: Option<&[u64]>| {
        let answer = child.context().grep_transcript(&regex(r"\bthe\b"), turns);
        let answer = answer.unwrap();
        assert_eq!(answer.total, answer.hits.len());
        let hits = answer.hits.into_iter();
        hits.map(|hit| (hit.span.from(), hit.role, hit.line, hit.text))
            .collect::<Vec<_>>()
    };
    let hit = |turn, role, text: &str| (turn, role, 1, text.to_owned());
    let first = hit(1, ChatRole::User, "the parser is broken");
    assert_eq!(
        the(None),
        [
            first.clone(),
            hit(2, ChatRole::Assistant, "I will fix the parser"),
            hit(3, ChatRole::User, "the lexer is fine"),
            hit(5, ChatRole::User, "the tests pass"),
        ]
    );
    assert_eq!(the(Some(&[1, 4])), [first], "a gap is not searched");
}

/// Both whole and narrowed searches refuse unreadable evidence.
#[test]
fn an_unnarrowed_grep_refuses_unreadable_inherited_evidence() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    let source = record_path(&parent);
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    fs::remove_file(&source).unwrap();
    for scope in [None, Some([1, 2].as_slice())] {
        let refusal = child
            .context()
            .grep_transcript(&regex(r"\bthe\b"), scope)
            .unwrap_err();
        assert!(
            matches!(refusal, ContextFailure::ReadBack { turn, record, cause: RecordReadFailure::Io(_), .. }
            if turn == 1u64.into() && record == ral_core::text::quote_native(source.as_os_str()))
        );
    }
}
