//! The context and transcript families.

use super::*;
use ral_core::data::datum::UnsignedInt;

/// An empty address is well-typed, so a read naming no turn is the shape
/// the fold refuses rather than one the encoder cannot build.
fn transcript_read_request(turns: &[u64]) -> Request {
    Request::Transcript(Transcript::Read(Reading {
        turns: turns.iter().copied().map(UnsignedInt).collect(),
    }))
}

fn transcript_grep_request(pattern: &str, turns: Option<&[u64]>) -> Request {
    Request::Transcript(Transcript::Grep(Grep {
        pattern: Regex::new(pattern).expect("a test pattern compiles"),
        turns: turns.map_or(Turns::All, |t| {
            Turns::Only(t.iter().copied().map(UnsignedInt).collect())
        }),
    }))
}

/// One row per frontier item by its span: an eviction where the run was, then
/// the turns no eviction covers.
#[test]
fn context_survey_rows_every_item_in_the_context() {
    with_enquiries(|enquiries, _agent| {
        {
            let log = &mut enquiries.body.log;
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
        let expected_bytes = enquiries.body.log.context().history_bytes();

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

/// Each turn read names its role, and a read is no act. A turn past what is
/// recorded, the one being written, and no turn at all are refused.
#[test]
fn transcript_read_names_the_role_of_every_turn_it_answers() {
    with_enquiries(|enquiries, _agent| {
        append_prompt_and_answer(&mut enquiries.body.log, "first prompt", "first answer");
        append_prompt_and_answer(&mut enquiries.body.log, "second prompt", "second answer");
        let lines = commits(enquiries.body.log.seam()).len();
        let answer = enquiries.ask(transcript_read_request(&[2, 3])).unwrap();
        let turns = answer.as_list().expect("one record per turn");
        assert!(
            turns
                .iter()
                .map(|turn| (int_field(turn, "turn"), str_field(turn, "role").unwrap()))
                .eq([(2, "assistant"), (3, "user")])
        );
        for turn in turns {
            let messages = turn.field("messages").and_then(FOValue::as_list);
            assert_eq!(messages.map(<[_]>::len), Some(1));
        }
        let error = enquiries.ask(transcript_read_request(&[9])).unwrap_err();
        assert_eq!(
            error.describe(),
            "exarch: context: turn 9 is not recorded: the latest is 4"
        );
        assert_eq!(commits(enquiries.body.log.seam()).len(), lines);
        assert!(enquiries.audit().is_none());
    });
}

/// An edit answers the survey it leaves behind: the number that decides the
/// next edit is `total-bytes` now.
#[test]
fn context_evict_answers_the_survey_it_leaves_behind_and_commits_the_act() {
    with_enquiries(|enquiries, _agent| {
        append_prompt_and_answer(&mut enquiries.body.log, "one", "a longer answer");
        append_prompt_and_answer(&mut enquiries.body.log, "two", "another answer");
        let answer = enquiries
            .ask(context_evict_request(1, 2, "the parser is fixed"))
            .unwrap();
        assert_eq!(
            int_field(&answer, "total-bytes"),
            i64::try_from(enquiries.body.log.context().history_bytes()).unwrap()
        );
        let rows = survey_rows(&answer).iter().map(|row| {
            let field = |key| str_field(row, key).unwrap();
            let span = (int_field(row, "from"), int_field(row, "to"));
            (span, field("role"), field("kind"), field("label"))
        });
        assert!(rows.eq([
            ((1, 2), "user", "eviction", "the parser is fixed"),
            ((3, 3), "user", "own", "two"),
            ((4, 4), "assistant", "own", "another answer"),
        ]));
        let audit = enquiries.audit().expect("a landed eviction leaves an act");
        assert!(audit.contains("evicted context"), "{audit}");
    });
}

#[test]
fn a_failed_eviction_sync_is_reported_without_repeating_or_undoing_eviction() {
    use crate::record::Forensic;

    with_enquiries(|enquiries, _| {
        append_prompt_and_answer(&mut enquiries.body.log, "one", "answer");
        let dir = enquiries.fleet.launch.run_dir().clone();
        let before = dir.read(crate::record::RECORD).unwrap();
        let recorder = enquiries.body.log.seam();
        let syncs = recorder.sync_count();
        let certified = recorder.certified();
        recorder.before_sync(|| Err(std::io::Error::other("injected S3 failure")));

        let error = enquiries
            .ask(context_evict_request(1, 2, "kept despite S3"))
            .unwrap_err();
        assert_eq!(error.reason, recording_failure(enquiries));
        let recorder = enquiries.body.log.seam();
        assert_eq!(recorder.sync_count(), syncs + 1);
        let line = one_appended_line(&dir, &before);
        assert!(matches!(line.as_slice(), [
            Record::Transcript(crate::record::Transcript::Evicted(eviction)),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if eviction.note.as_deref() == Some("kept despite S3") && *verb == EnquiryAction::ContextEvict));
        assert_eq!(recorder.certified(), certified);
        let survey = enquiries.ask(Request::Context(Context::Survey)).unwrap();
        assert_eq!(
            str_field(&survey_rows(&survey)[0], "label"),
            Some("kept despite S3")
        );
        assert!(enquiries.audit().unwrap().contains("evicted context"));
    });
}

/// An eviction keeps its note as one short line for the rest of the session.
#[test]
fn an_eviction_note_is_one_short_line() {
    use crate::failure::{DecodeRefusal, NoteFailure};
    let long = "x".repeat(241);
    for (note, refusal) in [
        ("", NoteFailure::Empty),
        (
            &long,
            NoteFailure::TooLong {
                bytes: 241u64.into(),
                limit: 240u64.into(),
            },
        ),
        ("line one\nline two", NoteFailure::Multiline),
        ("line one\rline two", NoteFailure::Multiline),
    ] {
        let Err(why) = Request::decode(&context_evict_request(1, 1, note).encode()) else {
            panic!("{note:?} must be refused");
        };
        let refusal = DecodeCause::host(&DecodeRefusal::Note(refusal));
        let at = DecodeFailure::new(refusal).field("note");
        assert_eq!(why, at.payload("evict").payload("context"));
    }
}

/// The index rows every item the lineage recorded by its span, an eviction
/// before what it covers, each naming what holds it; a grep hit on a note
/// names the eviction's whole span.
#[test]
fn the_index_and_grep_name_items_by_span() {
    with_enquiries(|enquiries, _agent| {
        {
            let log = &mut enquiries.body.log;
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

/// Each operation gives its own advice on a refusal; a dead writer is told as
/// itself, and changes nothing.
#[test]
fn context_requests_keep_refusal_separate_from_recording_unavailability() {
    use crate::failure::ContextFailure;
    const RUN: &str = "`!{range a b}` builds a run of ids";
    const WHOLE: &str = "omit turns to search the whole transcript";
    const UNREADABLE: &str = "it is the one turn the transcript cannot read back yet";
    const IN_HAND: &str = "an eviction keeps the work in hand";
    let refusal = |cause: &ContextFailure| Reason::host(&ExarchFailure::Context(cause.clone()));
    let grep = |turns| transcript_grep_request("answer", Some(turns));
    with_enquiries(|enquiries, _| {
        let log = &mut enquiries.body.log;
        append_prompt_and_answer(log, "complete", "answer");
        log.append_user("currently written".into(), None, Voice::Human, None)
            .unwrap();
        let empty = ContextFailure::EmptySelection;
        let writing = ContextFailure::CurrentlyWritten(3u64.into());
        for (request, context, cause, advice) in [
            (
                transcript_read_request(&[]),
                "exarch-transcript `read",
                &empty,
                RUN,
            ),
            (grep(&[]), "exarch-transcript `grep", &empty, WHOLE),
            (
                transcript_read_request(&[3]),
                "exarch-transcript `read",
                &writing,
                UNREADABLE,
            ),
            (grep(&[3]), "exarch-transcript `grep", &writing, UNREADABLE),
            (
                context_evict_request(3, 3, "refused"),
                "exarch-context `evict",
                &writing,
                IN_HAND,
            ),
        ] {
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.reason, refusal(cause));
            assert_eq!(error.context(), Some(context));
            assert_eq!(error.hints(), [Box::<str>::from(advice)]);
        }
        let absent = enquiries
            .ask(context_evict_request(9, 9, "absent"))
            .unwrap_err();
        assert_eq!(absent.context(), Some("exarch-context `evict"));
        assert_eq!(absent.hints(), []);

        let survey = enquiries.ask(Request::Context(Context::Survey)).unwrap();
        let dir = enquiries.fleet.launch.run_dir().clone();
        let before = dir.read(crate::record::RECORD).unwrap();
        let syncs = enquiries.body.log.seam().sync_count();
        enquiries.body.log.seam().fail_after(0);
        for _ in 0..2 {
            let error = enquiries
                .ask(context_evict_request(1, 2, "cannot append"))
                .unwrap_err();
            assert_eq!(error.reason, recording_failure(enquiries));
            assert_eq!((error.context(), error.hints()), (None, [].as_slice()));
        }
        let after = enquiries.ask(Request::Context(Context::Survey)).unwrap();
        assert_eq!(after, survey);
        assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
        assert_eq!(enquiries.body.log.seam().sync_count(), syncs);
        assert!(enquiries.audit().is_none());
        let error = enquiries.ask(transcript_read_request(&[])).unwrap_err();
        assert_eq!(error.reason, refusal(&empty));
    });
}
