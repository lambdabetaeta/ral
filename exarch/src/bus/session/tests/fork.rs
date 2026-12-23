use super::*;

#[test]
fn a_fork_drops_partial_batches_and_keeps_complete_results_in_order() {
    let mut parent = fresh_root();
    parent
        .append_user("where?".into(), Voice::Human, None)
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
            fork.context().read_transcript(span(2, 2)).unwrap_err(),
            ContextFailure::NoTurn(2u64.into())
        );
        assert_eq!(fork.context().next_id(), 3);
        assert_same_context(fork.context(), &read_context(fork), "born mid-batch");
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
}

/// The lineage is one address space: what the parent gisted before the
/// fork is still the child's to read, under the number the parent gave
/// it, and the child's own ids start above every one of them.
#[test]
fn a_mnemon_child_reads_an_ancestors_gisted_turns_and_mints_ids_above_it() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three", "four"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent.gist(&[(1, 6, "the first three")]).unwrap();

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
    let [task, system] = head.records().rest.as_slice() else {
        panic!("the task and the system prompt follow the head");
    };
    assert!(matches!(
        head.records().first.value(),
        Record::Control(Control::SessionStarted { lineage, started })
            if started.selected == selected && *lineage == (Lineage::Helper { parent: parent.id() })
    ));
    assert!(
        matches!(task.value(), Record::Control(Control::Posted(Post { sender: Sender::Agent { from }, .. })) if *from == parent.id())
    );
    assert!(
        matches!(system.value(), Record::Transcript(Transcript::System { text }) if text.is_empty())
    );
    assert_eq!(
        shown(child.context()),
        [(1, 6), (7, 7), (8, 8)],
        "a birth folds what waited, and keeps the parent's own ids"
    );
    let in_context = child.context().read_transcript(span(7, 8)).unwrap();
    assert!(
        !child.context().extensible(),
        "an inherited turn takes nothing"
    );
    complete_round(&mut child, "the child's own", "answer");
    assert_eq!(child.context().current_prompt(), Some(9));
    gist_and_fold(&mut child, &[(7, 8, "four")]);
    assert_eq!(
        format!("{:?}", child.context().read_transcript(span(7, 8)).unwrap()),
        format!("{in_context:?}"),
        "an inherited turn reads the same from memory and from the file"
    );

    let read = child
        .context()
        .read_transcript(span(3, 4))
        .expect("an ancestor's gisted turns are in the lineage's transcript");
    assert_eq!(
        read.iter().map(|turn| turn.turn.0).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(
        read.iter().map(|turn| turn.kind).collect::<Vec<_>>(),
        vec![NodeKind::Person, NodeKind::Own]
    );
    assert_eq!(openings(&read), vec!["two", "two"]);

    let mut grandchild = mnemon(&child, AgentId::new(2));
    let read = grandchild
        .context()
        .read_transcript(span(3, 4))
        .expect("two links back is still the same transcript");
    assert_eq!(openings(&read), vec!["two", "two"]);
    complete_round(&mut grandchild, "the grandchild's own", "answer");
    assert_eq!(grandchild.context().current_prompt(), Some(11));
}

#[test]
fn a_child_inherits_the_gists_and_all_of_them_shown() {
    let mut parent = fresh_root();
    for prompt in ["one", "two", "three"] {
        complete_round(&mut parent, prompt, prompt);
    }
    parent.gist(&[(3, 4, "inner"), (2, 5, "outer")]).unwrap();
    let mut child = mnemon(&parent, AgentId::new(1));
    assert_eq!(shown(child.context()), [(1, 1), (2, 5), (6, 6)]);
    assert!(!child.context().any_waiting());
    assert!(parent.context().any_waiting(), "the parent's still wait");
    complete_round(&mut child, "four", "four");
    assert_same_context(child.context(), &read_context(&child), "after a birth");
}

/// A covered turn whose file will not answer refuses the turn behind it by
/// path and by the fault the read actually met — a line that will not
/// read back, or a file that will not open — and never by calling an
/// turn the lineage recorded unrecorded. Nothing remembers the
/// break, so the second read tries the file again.
#[test]
fn a_broken_ancestry_link_is_refused_by_path_and_fault() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "first", "first");
    gist_and_fold(&mut parent, &[(1, 2, "one")]);
    let child = mnemon(&parent, AgentId::new(1));
    let path = record_path(&parent);
    let bytes = fs::read_to_string(&path).unwrap().replace("first", "other");
    fs::write(&path, bytes).unwrap();
    let err = child.context().read_transcript(span(1, 1)).unwrap_err();
    assert!(
        matches!(err, ContextFailure::ReadBack { source, record, cause: RecordReadFailure::LocusSealMismatch(_), .. }
        if source == parent.id().get().into() && record == ral_core::text::quote_native(path.as_os_str()))
    );
}

/// A covered turn is read back from the run directory, so a run moved whole
/// still resumes and its inherited turns still read back.
#[test]
fn a_moved_run_resumes_and_reads_its_inherited_turns_back() {
    let owner = fixture_dir("movable");
    let run = owner.create_dir("original").unwrap();
    let mut parent = founding(&run, "", RecordedGrants::default());
    complete_round(&mut parent, "one", "answer one");
    gist_and_fold(&mut parent, &[(1, 2, "one")]);
    let child = mnemon(&parent, AgentId::new(1));
    let id = child.id();
    drop((child, parent, run));
    fs::rename(owner.path().join("original"), owner.path().join("moved")).unwrap();
    let moved = owner.dir("moved").unwrap();
    let back = scanned(&moved);
    let context = back.replay.context(id).unwrap();
    assert_eq!(
        openings(&context.read_transcript(span(1, 2)).unwrap()),
        ["one", "answer one"]
    );
}

/// One search over the whole lineage, the newest first: what the child holds,
/// what the parent gisted, and the gists themselves.
#[test]
fn grep_walks_ancestors_gisted_and_resident_turns_newest_first() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    complete_round(&mut parent, "the lexer is fine", "nothing to do");
    gist_and_fold(&mut parent, &[(1, 2, "about the parser")]);
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    gist_and_fold(&mut child, &[(3, 4, "about the lexer")]);
    let the = |over: Option<Span>| {
        let answer = child.context().grep_transcript(&regex(r"\bthe\b"), over);
        let answer = answer.unwrap();
        assert_eq!(answer.total.0, answer.hits.len());
        answer.hits.into_iter().map(at).collect::<Vec<_>>()
    };
    let turn =
        |id, kind, under: Option<Span>, text: &str| (span(id, id), kind, under, text.to_owned());
    let gist = |of, text: &str| (of, NodeKind::Gist, None, text.to_owned());
    let first = turn(
        1,
        NodeKind::Person,
        Some(span(1, 2)),
        "the parser is broken",
    );
    assert_eq!(
        the(None),
        [
            turn(5, NodeKind::Person, None, "the tests pass"),
            gist(span(3, 4), "about the lexer"),
            turn(3, NodeKind::Person, Some(span(3, 4)), "the lexer is fine"),
            gist(span(1, 2), "about the parser"),
            turn(2, NodeKind::Own, Some(span(1, 2)), "I will fix the parser"),
            first.clone(),
        ]
    );
    assert_eq!(the(Some(span(1, 1))), [first], "a stretch alone");
}

/// Both whole and narrowed searches refuse unreadable evidence.
#[test]
fn an_unnarrowed_grep_refuses_unreadable_inherited_evidence() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "the parser is broken", "I will fix the parser");
    gist_and_fold(&mut parent, &[(1, 2, "one")]);
    let source = record_path(&parent);
    let mut child = mnemon(&parent, AgentId::new(1));
    complete_round(&mut child, "the tests pass", "good");
    fs::remove_file(&source).unwrap();
    for scope in [None, Some(span(1, 2))] {
        let refusal = child
            .context()
            .grep_transcript(&regex(r"\bthe\b"), scope)
            .unwrap_err();
        assert!(
            matches!(refusal, ContextFailure::ReadBack { turn, record, cause: RecordReadFailure::Io(_), .. }
            if turn == 2u64.into() && record == ral_core::text::quote_native(source.as_os_str()))
        );
    }
}

/// A birth records that its child inherits, not what.
#[test]
fn a_birth_line_does_not_grow_with_the_parents_turns() {
    let size = |exchanges| {
        let mut parent = fresh_root();
        for _ in 0..exchanges {
            complete_round(&mut parent, "prompt", "answer");
        }
        let child = mnemon(&parent, AgentId::new(1));
        let bytes = commits(child.seam())[0].records().first.locus().bytes();
        bytes.end - bytes.start
    };
    assert_eq!(size(1), size(30));
}
