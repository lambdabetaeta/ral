//! The context and transcript families.

use super::*;
use crate::record::Span;

fn context_evict_request(from: u64, to: u64, note: &str) -> Request {
    Request::Context(Context::Evict(Evict {
        span: Span::new(from, to).expect("a test names a run first turn first"),
        note: Note(note.to_string()),
    }))
}

/// An empty address is well-typed, so a read naming no turn is the shape
/// the fold refuses rather than one the encoder cannot build.
fn transcript_read_request(turns: &[u64]) -> Request {
    Request::Transcript(Transcript::Read(Reading {
        turns: turns.to_vec(),
    }))
}

fn transcript_grep_request(pattern: &str, turns: Option<&[u64]>) -> Request {
    Request::Transcript(Transcript::Grep(Grep {
        pattern: Regex::new(pattern).expect("a test pattern compiles"),
        turns: turns.map_or(Turns::All, |t| Turns::Only(t.to_vec())),
    }))
}

/// One row per frontier item by its span: an eviction where the run was, then
/// the turns no eviction covers.
#[test]
fn context_survey_rows_every_item_in_the_context() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "closed\nturn", "answer");
            append_prompt_and_answer(log, "evicted", "answer");
            log.evict(
                Span::new(1, 2).expect("a run"),
                Some("closed".into()),
                EditAuthority::Model,
            )
            .expect("evict");
            log.import_note(genai::chat::ChatMessage::user("inherited\ncontext"))
                .expect("import");
            log.append_user("live".into(), None, Voice::Human, None)
                .expect("live prompt");
        }
        let expected_bytes = enquiries.loan.get().unwrap().log.context().history_bytes();

        let answer = enquiries
            .ask(Request::Context(Context::Survey))
            .expect("context survey");
        let rows = survey_rows(&answer)
            .iter()
            .map(|row| {
                (
                    int_field(row, "from"),
                    int_field(row, "to"),
                    str_field(row, "kind").expect("survey kind"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![
                (1, 2, "eviction"),
                (3, 3, "own"),
                (4, 4, "own"),
                (5, 5, "import"),
                (6, 6, "own")
            ]
        );
        assert_eq!(
            int_field(&answer, "total-bytes"),
            i64::try_from(expected_bytes).unwrap()
        );
    });
}

/// One record per turn the read named, not one concatenated blob: the
/// list is the shape the doc's own "read in slices" advice needs to be
/// sayable.  A read is a listing, so it commits no act and draws no row.
#[test]
fn transcript_answers_one_record_per_turn_without_committing_an_act() {
    with_enquiries(|mut enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "first prompt", "first answer");
        }
        let (tx, rx) = channel();
        enquiries
            .loan
            .get()
            .unwrap()
            .log
            .record_emitter()
            .attach(Box::new(FleetSink {
                id: AgentId::new(0),
                tx: tx.downgrade(),
                meter: crate::bus::UsageMeter::default(),
            }));
        enquiries.call.emit = Emitter::new(tx, AgentId::new(0));

        let FOValue::List { items } = enquiries
            .ask(transcript_read_request(&[1, 2]))
            .expect("exarch-transcript `read")
        else {
            panic!("exarch-transcript `read must answer a list, one record per turn")
        };
        let [first, second] = items.as_slice() else {
            panic!(
                "two named turns must answer exactly two records, got {:?}",
                items.as_slice()
            )
        };
        assert_eq!(int_field(first, "turn"), 1);
        assert_eq!(str_field(first, "role"), Some("user"));
        let messages = first
            .field("messages")
            .and_then(FOValue::as_list)
            .unwrap_or_else(|| panic!("a read's messages are a list, got {first:?}"));
        assert_eq!(
            messages.len(),
            1,
            "the prompt turn holds one message, got {messages:?}"
        );
        assert_eq!(
            int_field(second, "turn"),
            2,
            "the second record is the turn asked for after it"
        );
        assert!(enquiries.call.audit().is_none(), "a read has no act");

        enquiries
            .ask(transcript_read_request(&[]))
            .expect_err("a read that names no turn is not meaningful");
        let drawn = crate::bus::drain_records(&rx)
            .into_iter()
            .filter(|record| matches!(record, Record::Display(Display::HarnessCall { .. })))
            .count();
        assert_eq!(
            drawn, 0,
            "neither the read nor its refusal draws an act row: a listing's telling is its answer"
        );
    });
}

/// A read answers the turns it named wherever they lie, each naming the
/// role it bears; a turn past what is recorded, and the turn
/// being written, are refused by the state they meet.
#[test]
fn transcript_read_names_the_role_of_every_turn_it_answers() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "first prompt", "first answer");
            append_prompt_and_answer(log, "second prompt", "second answer");
        }
        let FOValue::List { items } = enquiries
            .ask(transcript_read_request(&[2, 3]))
            .expect("closed turns are readable")
        else {
            panic!("exarch-transcript `read must answer a list, one record per turn")
        };
        let reached = items
            .iter()
            .map(|item| {
                (
                    int_field(item, "turn"),
                    str_field(item, "role").expect("a read names the turn's role"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            reached,
            vec![(2, "assistant"), (3, "user")],
            "an answer and the prompt after it, each naming its own role"
        );

        let error = enquiries
            .ask(transcript_read_request(&[9]))
            .expect_err("a read must not reach past what is recorded");
        assert_eq!(
            error.describe(),
            "exarch: context: turn 9 is not recorded: the latest is 4"
        );
        assert_eq!(error.hints(), []);

        enquiries
            .loan
            .get()
            .unwrap()
            .log
            .append_user("live".into(), None, Voice::Human, None)
            .expect("live prompt");
        let error = enquiries
            .ask(transcript_read_request(&[5]))
            .expect_err("the turn being written is not readable");
        assert_eq!(
            error.describe(),
            "exarch: context: turn 5 is being written now"
        );
        assert_eq!(error.context(), Some("exarch-transcript `read"));
        assert_eq!(
            error.hints(),
            [Box::<str>::from(
                "it is the one turn the transcript cannot read back yet"
            )]
        );
        assert_eq!(
            error
                .plain()
                .matches("it is the one turn the transcript cannot read back yet")
                .count(),
            1
        );
    });
}

/// The pattern is compiled on decode, so an invalid one is refused in the
/// regex crate's own words rather than in a paraphrase of them.
#[test]
#[expect(
    clippy::invalid_regex,
    reason = "the pattern that will not compile is this test's subject"
)]
fn grep_refuses_a_bad_regex_with_the_crate_message() {
    const UNCLOSED: &str = "(unclosed";
    with_enquiries(|enquiries, _agent| {
        let expected = Regex::new(UNCLOSED)
            .expect_err("an unclosed group is not a regex")
            .to_string();
        let error = enquiries
            .handle(&family_req(
                "transcript",
                "grep",
                Some(FOValue::Map {
                    entries: vec![("pattern".to_string(), text(UNCLOSED))].into(),
                }),
            ))
            .expect_err("an invalid regex is not searchable");
        assert!(
            error.describe().ends_with(&expected),
            "got: {}",
            error.describe()
        );
    });
}

/// `turn` for `turns` once searched the whole transcript in silence: the
/// reader accepted the payload and no one ever asked for that field.
#[test]
fn transcript_grep_refuses_a_field_it_does_not_read() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "first prompt", "first answer");
        }
        let err = enquiries
            .handle(&family_req(
                "transcript",
                "grep",
                Some(FOValue::Map {
                    entries: vec![
                        ("pattern".to_string(), text("answer")),
                        (
                            "turn".to_string(),
                            FOValue::List {
                                items: vec![FOValue::Int { value: 1 }].into(),
                            },
                        ),
                    ]
                    .into(),
                }),
            ))
            .expect_err("`turn` is not a field `grep` reads");
        assert_eq!(
            err.reason,
            request_failure(
                DecodeFailure::new(DecodeCause::UnknownField {
                    field: "turn".into(),
                    offered: vec!["pattern".into(), "turns".into()]
                })
                .payload("grep")
                .payload("transcript")
            )
        );
        enquiries
            .ask(transcript_grep_request("answer", Some(&[1, 2])))
            .expect("the spelt field still narrows the search");
    });
}

/// The edit's answer is the survey the transition leaves behind, not a
/// receipt for the transition: the number that decides the next edit is
/// `total-bytes` now, against the budget. The act it commits is
/// [`EnquiryAction::ContextEvict`], and the audit sentence names it.
#[test]
fn context_evict_answers_the_survey_it_leaves_behind_and_commits_the_act() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "one", "a longer answer");
            append_prompt_and_answer(log, "two", "another answer");
        }
        let answer = enquiries
            .ask(context_evict_request(1, 2, "the parser is fixed"))
            .expect("context evict");
        assert_eq!(
            int_field(&answer, "total-bytes"),
            i64::try_from(enquiries.loan.get().unwrap().log.context().history_bytes()).unwrap(),
            "the survey's total is the context's own weight"
        );
        let rows = survey_rows(&answer);
        assert_eq!(
            rows.iter()
                .map(|row| (
                    int_field(row, "from"),
                    int_field(row, "to"),
                    str_field(row, "role").expect("a survey row names its role")
                ))
                .collect::<Vec<_>>(),
            vec![(1, 2, "user"), (3, 3, "user"), (4, 4, "assistant")],
            "one eviction stands where the run was"
        );
        assert_eq!(str_field(&rows[0], "kind"), Some("eviction"));
        assert_eq!(str_field(&rows[0], "label"), Some("the parser is fixed"));
        assert_eq!(str_field(&rows[1], "kind"), Some("own"));
        let audit = enquiries
            .call
            .audit()
            .expect("a landed eviction leaves an act");
        assert!(
            audit.contains("evicted context"),
            "the audit sentence must name the act, got: {audit}"
        );
    });
}

#[test]
fn a_failed_s3_reports_the_sync_failure_without_repeating_or_undoing_eviction() {
    use crate::record::Forensic;

    with_enquiries(|enquiries, _| {
        let recorder = {
            let mut body = enquiries.loan.get().unwrap();
            append_prompt_and_answer(&mut body.log, "one", "answer");
            body.log.record_emitter()
        };
        let start = recorded_lines(&recorder).len();
        let syncs = recorder.sync_count();
        recorder.before_sync(|| Err(std::io::Error::other("injected S3 failure")));

        let error = enquiries
            .ask(context_evict_request(1, 2, "kept despite S3"))
            .unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(
                recorder.check_available().unwrap_err().failure(),
            ))
        );
        assert_eq!(recorder.sync_count(), syncs + 1);
        let lines = recorded_lines(&recorder);
        let [line] = &lines[start..] else {
            panic!("S3 failure must leave just the already appended line");
        };
        assert!(matches!(line_values(line).as_slice(), [
            Record::Transcript(crate::record::Transcript::Evicted(eviction)),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if eviction.note.as_deref() == Some("kept despite S3") && verb == "evict"));
        assert!(recorder.reader().since(None).unwrap().1 < line.number());
        let survey = enquiries.ask(Request::Context(Context::Survey)).unwrap();
        assert_eq!(
            str_field(&survey_rows(&survey)[0], "label"),
            Some("kept despite S3")
        );
        assert!(enquiries.call.audit().unwrap().contains("evicted context"));
    });
}

/// The survey rows an answer carries, in id order.
fn survey_rows(answer: &FOValue) -> &[FOValue] {
    answer
        .field("rows")
        .and_then(FOValue::as_list)
        .expect("a context answer carries its survey rows")
}

/// The eviction keeps a note as one short line for the rest of the session,
/// so an empty one, an overlong one, and one that breaks a line are refused
/// at decode rather than drawn.
#[test]
fn context_evict_refuses_a_note_that_is_not_one_short_line() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "one", "answer");
            append_prompt_and_answer(log, "two", "answer");
        }
        use crate::failure::{DecodeRefusal, NoteFailure};
        let long = "x".repeat(241);
        let cases = [
            ("", NoteFailure::Empty),
            (
                long.as_str(),
                NoteFailure::TooLong {
                    bytes: 241u64.into(),
                    limit: 240u64.into(),
                },
            ),
            ("line one\nline two", NoteFailure::Multiline),
            ("line one\rline two", NoteFailure::Multiline),
        ];
        for (note, refusal) in cases {
            let err = enquiries
                .ask(context_evict_request(1, 1, note))
                .expect_err("a note that is not one short line is refused");
            assert_eq!(
                err.reason,
                request_failure(
                    DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Note(refusal)))
                        .field("note")
                        .payload("evict")
                        .payload("context")
                )
            );
        }
    });
}

/// A field no tag reads is refused, not dropped: an eviction that silently
/// ignored `through` would cut turns the model never named.
#[test]
fn context_evict_refuses_a_field_it_does_not_read() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "one", "answer");
            append_prompt_and_answer(log, "two", "answer");
        }
        let err = enquiries
            .handle(&family_req(
                "context",
                "evict",
                Some(FOValue::Map {
                    entries: vec![
                        ("from".to_string(), FOValue::Int { value: 1 }),
                        ("through".to_string(), FOValue::Int { value: 2 }),
                    ]
                    .into(),
                }),
            ))
            .expect_err("`through` is not a field `evict` reads");
        assert_eq!(
            err.reason,
            request_failure(
                DecodeFailure::new(DecodeCause::UnknownField {
                    field: "through".into(),
                    offered: vec!["from".into(), "to".into(), "note".into()]
                })
                .payload("evict")
                .payload("context")
            )
        );
        enquiries
            .ask(context_evict_request(1, 2, "the parser is fixed"))
            .expect("the fields the tag does read still evict");
    });
}

/// The index rows every item the lineage recorded by its span, an eviction
/// before what it covers, each naming what holds it; a grep hit on a note
/// names the eviction's whole span.
#[test]
fn the_index_and_grep_name_items_by_span() {
    with_enquiries(|enquiries, _agent| {
        {
            let mut body = enquiries.loan.get().unwrap();
            let log = &mut body.log;
            append_prompt_and_answer(log, "one", "answer");
            append_prompt_and_answer(log, "two", "answer");
        }
        enquiries
            .ask(context_evict_request(3, 4, "the parser is fixed"))
            .expect("context evict");
        let index = enquiries
            .ask(Request::Transcript(Transcript::Index))
            .expect("exarch-transcript `index");
        let index = index.as_list().expect("the index is a list");
        let spans = index
            .iter()
            .map(|row| {
                (
                    int_field(row, "from"),
                    int_field(row, "to"),
                    str_field(row, "kind").expect("an index row names its kind"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            spans,
            vec![
                (1, 1, "own"),
                (2, 2, "own"),
                (3, 4, "eviction"),
                (3, 3, "own"),
                (4, 4, "own")
            ]
        );
        let int = |value| FOValue::Int { value };
        assert_eq!(index[2].field("location"), Some(&tag("resident", None)));
        assert_eq!(
            index[3].field("location"),
            Some(&tag(
                "evicted",
                Some(FOValue::Map {
                    entries: vec![("from".into(), int(3)), ("to".into(), int(4))].into()
                })
            ))
        );

        let hits = enquiries
            .ask(transcript_grep_request("parser", None))
            .expect("exarch-transcript `grep");
        let hits = hits
            .field("hits")
            .and_then(FOValue::as_list)
            .expect("a grep answers hits");
        let [hit] = hits else {
            panic!("the note is the one line that matches, got {hits:?}")
        };
        assert_eq!(
            (
                int_field(hit, "from"),
                int_field(hit, "to"),
                str_field(hit, "kind"),
                int_field(hit, "line")
            ),
            (3, 4, Some("eviction"), 1)
        );
    });
}

#[test]
fn context_requests_keep_refusal_separate_from_recording_unavailability() {
    use crate::failure::{ContextFailure, ExarchFailure};
    use ral_core::fact::Reason;
    with_enquiries(|enquiries, _| {
        let error = enquiries
            .locate_then_read(
                None,
                |log| log.context().locate_read(&[]),
                |read| read.turns().map(|_| FOValue::Unit),
            )
            .unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Context(ContextFailure::EmptySelection))
        );
        assert_eq!(error.context(), None);
        assert_eq!(error.hints(), []);
        for (request, context, advice, other_advice) in [
            (
                transcript_read_request(&[]),
                "exarch-transcript `read",
                "`!{range a b}` builds a run of ids",
                "omit turns to search the whole transcript",
            ),
            (
                transcript_grep_request("answer", Some(&[])),
                "exarch-transcript `grep",
                "omit turns to search the whole transcript",
                "`!{range a b}` builds a run of ids",
            ),
        ] {
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Context(ContextFailure::EmptySelection))
            );
            assert_eq!(error.context(), Some(context));
            assert_eq!(error.hints(), [Box::<str>::from(advice)]);
            assert_eq!(error.plain().matches(advice).count(), 1);
            assert!(!error.plain().contains(other_advice));
        }
        let mut body = enquiries.loan.get().unwrap();
        append_prompt_and_answer(&mut body.log, "complete", "answer");
        body.log
            .append_user("currently written".into(), None, Voice::Human, None)
            .unwrap();
        drop(body);
        let uncontextualized = enquiries
            .locate_then_read(
                None,
                |log| log.context().locate_read(&[3]),
                |read| read.turns().map(|_| FOValue::Unit),
            )
            .unwrap_err();
        assert_eq!(
            uncontextualized.reason,
            Reason::host(&ExarchFailure::Context(ContextFailure::CurrentlyWritten(
                3u64.into()
            )))
        );
        assert_eq!(uncontextualized.context(), None);
        assert_eq!(uncontextualized.hints(), []);
        for (request, context, advice, other_advice) in [
            (
                transcript_read_request(&[3]),
                "exarch-transcript `read",
                "it is the one turn the transcript cannot read back yet",
                "an eviction keeps the work in hand",
            ),
            (
                transcript_grep_request("answer", Some(&[3])),
                "exarch-transcript `grep",
                "it is the one turn the transcript cannot read back yet",
                "an eviction keeps the work in hand",
            ),
            (
                context_evict_request(3, 3, "refused"),
                "exarch-context `evict",
                "an eviction keeps the work in hand",
                "it is the one turn the transcript cannot read back yet",
            ),
        ] {
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Context(ContextFailure::CurrentlyWritten(
                    3u64.into()
                )))
            );
            assert_eq!(error.context(), Some(context));
            assert_eq!(error.hints(), [Box::<str>::from(advice)]);
            assert_eq!(error.plain().matches(advice).count(), 1);
            assert!(!error.plain().contains(other_advice));
        }
        for (request, context) in [
            (
                transcript_grep_request("answer", Some(&[9])),
                "exarch-transcript `grep",
            ),
            (
                context_evict_request(9, 9, "not recorded"),
                "exarch-context `evict",
            ),
        ] {
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.context(), Some(context));
            assert_eq!(error.hints(), []);
        }
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let survey = enquiries.ask(Request::Context(Context::Survey)).unwrap();
        let before = (recorded_lines(&recorder).len(), recorder.sync_count());
        recorder.fail_after(0);
        let Request::Context(Context::Evict(evict)) = context_evict_request(1, 2, "cannot append")
        else {
            unreachable!()
        };
        let error = enquiries.context_evict(evict).unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Recording(
                recorder.check_available().unwrap_err().failure()
            ))
        );
        assert_eq!(error.context(), None);
        assert_eq!(error.hints(), []);
        assert!(!error.plain().contains("an eviction keeps the work in hand"));
        assert_eq!(
            enquiries.ask(Request::Context(Context::Survey)).unwrap(),
            survey
        );
        assert_eq!(
            (recorded_lines(&recorder).len(), recorder.sync_count()),
            before
        );
        assert!(enquiries.call.audit().is_none());
        let unavailable = enquiries
            .ask(context_evict_request(1, 2, "unavailable"))
            .unwrap_err();
        assert_eq!(unavailable.reason, error.reason);
        assert_eq!(unavailable.context(), None);
        assert_eq!(unavailable.hints(), []);
        for request in [
            transcript_read_request(&[]),
            transcript_grep_request("answer", Some(&[])),
        ] {
            assert_eq!(
                enquiries.ask(request).unwrap_err().reason,
                Reason::host(&ExarchFailure::Context(ContextFailure::EmptySelection))
            );
        }
    });
}

#[test]
fn context_requests_preserve_no_enquiries_after_the_loan_returns() {
    let enquiries = with_enquiries(|enquiries, _| enquiries);
    let original = no_enquiry_handler();
    for request in [
        transcript_read_request(&[]),
        transcript_grep_request("answer", Some(&[])),
        context_evict_request(1, 2, "no enquiries"),
    ] {
        let request = request.encode();
        for error in [
            enquiries.dispatch(&request).unwrap_err(),
            enquiries.handle(&request).unwrap_err(),
        ] {
            assert_eq!(error.reason, original.reason);
            assert_eq!(error.context(), original.context());
            assert_eq!(error.hints(), original.hints());
            assert_eq!(error.plain(), original.plain());
        }
    }
}
