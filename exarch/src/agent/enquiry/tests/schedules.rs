//! The schedules family.

use super::*;
use crate::failure::ScheduleFailure;
use crate::record::{Control, ScheduleOrigin};
use crate::schedule::fmt_duration;

/// Every tag answers the table, so none needs a second call to learn what it
/// did.  The table is the fold's, and there is nothing beside it.
#[test]
fn every_schedules_tag_answers_the_recorded_table() {
    with_enquiries(|enquiries, _| {
        let list = || Request::Schedules(SchedulesRequest::List);
        let mut table = |request| {
            let rows = enquiries.ask(request).unwrap();
            Vec::<crate::schedule::ScheduleInfo>::decode(&rows).unwrap()
        };
        for request in [add_req("2h", "nightly", "wake"), list()] {
            let rows = table(request);
            let [row] = rows.as_slice() else {
                panic!("one wakeup");
            };
            assert_eq!(
                (&*row.label, &*row.trigger, row.fires.0),
                ("nightly", "after 2h", 0)
            );
            assert!((7_190..=7_200).contains(&row.next_s.0), "{}", row.next_s.0);
        }
        assert!(table(remove_req("nightly")).is_empty());
    });
}

/// A label already armed and one that is not there each leave their row and
/// nothing else; only the first is an error.
#[test]
fn a_duplicate_booking_or_an_absent_removal_writes_only_its_row() {
    with_enquiries(|enquiries, _| {
        enquiries.ask(add_req("1h", "same", "first")).unwrap();
        let audit = enquiries.audit();
        let duplicate = ScheduleFailure::DuplicateLiveLabel("same".into());
        for (request, expected, refusal) in [
            (
                add_req("1h", "same", "second"),
                EnquiryAction::Schedule,
                Some(duplicate),
            ),
            (remove_req("absent"), EnquiryAction::Unschedule, None),
        ] {
            let recorder = enquiries.body.log.emitter();
            let (before, syncs) = (commits(recorder).len(), recorder.sync_count());
            let answer = enquiries.ask(request);
            let refusal = refusal.map(|cause| Reason::host(&ExarchFailure::Schedule(cause)));
            assert_eq!(answer.err().map(|error| error.reason), refusal);
            assert_eq!(enquiries.audit(), audit);
            let recorder = enquiries.body.log.emitter();
            assert_eq!(recorder.sync_count(), syncs);
            let lines = commits(recorder);
            let [row] = &lines[before..] else {
                panic!("one row");
            };
            assert!(matches!(row.values().as_slice(), [
                Record::Display(ViewEvent::HarnessCall { verb, outcome: Err(_), .. }),
            ] if *verb == expected));
        }
    });
}

#[test]
fn provider_reset_is_reserved_for_both_add_and_remove() {
    use crate::schedule::{RESUME_LABEL, Trigger};
    with_enquiries(|enquiries, mailbox| {
        let assert_refused = |enquiries: &mut Dispatch<'_>,
                              request,
                              expected_verb,
                              expected_label: &str| {
            let refusal = Reason::host(&ExarchFailure::Schedule(ScheduleFailure::Reserved(
                expected_label.into(),
            )));
            let recorder = enquiries.body.log.emitter();
            let start = commits(recorder).len();
            let syncs = recorder.sync_count();
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.reason, refusal);
            let recorder = enquiries.body.log.emitter();
            let lines = commits(recorder);
            let [row] = &lines[start..] else {
                panic!("a reserved operation must write just its refusal row");
            };
            assert!(matches!(row.values().as_slice(), [
                Record::Display(ViewEvent::HarnessCall { verb, subject: Some(label), outcome: Err(_), .. }),
            ] if *verb == expected_verb && label == expected_label));
            assert_eq!(recorder.sync_count(), syncs);
            assert!(enquiries.audit().is_none());
        };
        assert_refused(
            enquiries,
            add_req("2h", RESUME_LABEL, "fake reset"),
            EnquiryAction::Schedule,
            RESUME_LABEL,
        );
        let booking = mailbox
            .address()
            .inspect(|view| view.schedules().booked(RESUME_LABEL))
            .unwrap();
        assert!(booking.is_none());

        let label = "harness-booking";
        let soon = Trigger::After(Duration::from_hours(2));
        let origin = ScheduleOrigin::ProviderReset;
        crate::agent::testkit::book(mailbox, &soon, "real reset".into(), label, origin).unwrap();
        let booking = || {
            mailbox
                .address()
                .inspect(|view| {
                    (
                        view.schedules().booked(label),
                        view.schedules().get(label).map(|schedule| schedule.origin),
                    )
                })
                .unwrap()
        };
        let before = booking();
        assert!(matches!(
            before,
            (Some(_), Some(ScheduleOrigin::ProviderReset))
        ));
        assert_refused(
            enquiries,
            remove_req(label),
            EnquiryAction::Unschedule,
            label,
        );
        assert_eq!(booking(), before);
    });
}

#[test]
fn a_trigger_with_no_occurrence_is_refused_and_books_nothing() {
    with_enquiries(|enquiries, mailbox| {
        let never = format!("{}s", u64::MAX);
        let error = enquiries.ask(add_req(&never, "never", "wake")).unwrap_err();
        let why = ScheduleFailure::NoFutureOccurrence(format!(
            "after {}",
            fmt_duration(Duration::from_secs(u64::MAX))
        ));
        assert_eq!(error.reason, Reason::host(&ExarchFailure::Schedule(why)));
        assert!(
            mailbox
                .address()
                .inspect(|view| view.schedules().is_empty())
                .unwrap()
        );
    });
}

#[test]
fn a_failed_schedule_sync_keeps_the_effect_and_its_single_row() {
    for remove in [false, true] {
        with_enquiries(|enquiries, mailbox| {
            let label = "tonight";
            let request = if remove {
                enquiries.ask(add_req("2h", label, "wake")).unwrap();
                remove_req(label)
            } else {
                add_req("2h", label, "wake")
            };
            let dir = enquiries.fleet.launch.run_dir().clone();
            let before = dir.read(crate::record::RECORD).unwrap();
            let recorder = enquiries.body.log.emitter();
            let syncs = recorder.sync_count();
            recorder.before_sync(|| Err(std::io::Error::other("schedule S3 failure")));

            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.reason, recording_failure(enquiries));
            let recorder = enquiries.body.log.emitter();
            assert_eq!(recorder.sync_count(), syncs + 1);
            let line = one_appended_line(&dir, &before);
            assert!(matches!(line.as_slice(), [
                Record::Control(effect),
                Record::Display(ViewEvent::HarnessCall { outcome: Ok(_), .. }),
            ] if match effect {
                Control::Scheduled { label: seen, .. } => !remove && seen == label,
                Control::Unscheduled { label: seen } => remove && seen == label,
                _ => false,
            }));
            assert_eq!(
                mailbox
                    .address()
                    .inspect(|view| view.schedules().get(label).is_some())
                    .unwrap(),
                !remove,
            );
        });
    }
}
