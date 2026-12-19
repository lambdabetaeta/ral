//! The schedules family.

use super::*;

/// Refused before anything is armed, naming the flag that grants — and
/// naming the tag the model typed, not a wire word it never saw.
#[test]
fn every_schedule_tag_is_refused_in_the_models_own_vocabulary() {
    for (request, verb) in [
        (add_req("1s", "nightly", "wake"), "exarch-schedules `add"),
        (
            Request::Schedules(Schedules::List),
            "exarch-schedules `list",
        ),
        (remove_req("sched-0"), "exarch-schedules `remove"),
    ] {
        with_enquiries(|enquiries, _agent| {
            let err = enquiries
                .ask(request)
                .expect_err("every schedule tag is refused without the grant");
            assert_eq!(
                err.reason,
                ral_core::fact::Reason::host(&crate::failure::ExarchFailure::Schedule(
                    crate::failure::ScheduleFailure::NoGrant(verb.into())
                ))
            );
            assert_eq!(err.hints(), []);
            assert!(
                err.plain().contains("--allow-schedule"),
                "must name the grant flag, got: {}",
                err.describe()
            );
        });
    }
}

/// Arm one, see the answer already list it with the fields it was given,
/// remove it by label, see the table empty again — every tag answers the
/// table, so no tag needs a second call to learn what it did.
#[test]
fn schedules_lists_what_add_registered() {
    with_granted_enquiries(|enquiries, _agent| {
        let rows = table(
            enquiries
                .ask(add_req("2h", "nightly", "wake"))
                .expect("a valid `add must succeed"),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(str_field(&rows[0], "label"), Some("nightly"));
        assert_eq!(str_field(&rows[0], "trigger"), Some("after 2h"));
        assert!(rows[0].field("id").is_none(), "the table carries no id");

        let listed = table(
            enquiries
                .ask(Request::Schedules(Schedules::List))
                .expect("`list must succeed"),
        );
        assert_eq!(listed.len(), 1, "`list sees what `add armed");

        let after_removal = table(
            enquiries
                .ask(remove_req("nightly"))
                .expect("`remove must succeed"),
        );
        assert!(
            after_removal.is_empty(),
            "the wakeup must be gone from the very table `remove answers"
        );
    });
}

/// A duplicate label is refused with its own row, not a second booking.
#[test]
fn a_duplicate_schedule_is_refused_and_tiers_its_act_row() {
    let (tx, rx) = channel();
    with_granted_enquiries(|mut enquiries, _agent| {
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
        enquiries
            .ask(add_req("1s", "nightly", "wake"))
            .expect("the first schedule must succeed");
        let err = enquiries
            .ask(add_req("1s", "nightly", "wake"))
            .expect_err("a duplicate label must be refused");
        assert!(
            err.describe().contains("nightly"),
            "got: {}",
            err.describe()
        );
        assert_eq!(
            table(enquiries.ask(Request::Schedules(Schedules::List)).unwrap()).len(),
            1
        );

        let acts: Vec<(String, bool)> = crate::bus::drain_records(&rx)
            .into_iter()
            .filter_map(|rec| match rec {
                Record::Display(Display::HarnessCall {
                    verb,
                    subject,
                    payload,
                    failed,
                }) if verb == "schedule" => {
                    assert_eq!(subject.as_deref(), Some("nightly"));
                    Some((payload, failed))
                }
                _ => None,
            })
            .collect();
        assert_eq!(acts.len(), 2, "both attempts draw a row: {acts:?}");
        assert!(!acts[0].1, "the schedule that landed is not tiered");
        assert_eq!(acts[0].0, "after 1s", "a landed row carries its trigger");
        assert!(acts[1].1, "the refused schedule is tiered hot");
        assert!(
            acts[1].0.starts_with("refused: "),
            "a refusal states itself in the payload: {:?}",
            acts[1].0
        );
    });
}

#[test]
#[allow(
    clippy::redundant_closure_for_method_calls,
    reason = "method items do not satisfy try_transact's higher-ranked lifetime"
)]
fn schedules_list_reads_the_cell_even_when_the_timer_resource_is_empty() {
    with_granted_enquiries(|enquiries, mailbox| {
        enquiries.ask(add_req("2h", "fold-backed", "wake")).unwrap();
        // Dropping timers changes no recorded booking.
        enquiries.loan.get().unwrap().schedules.clear();
        let rows = table(enquiries.ask(Request::Schedules(Schedules::List)).unwrap());
        assert_eq!(rows.len(), 1);
        assert_eq!(str_field(&rows[0], "label"), Some("fold-backed"));
        assert_eq!(str_field(&rows[0], "trigger"), Some("after 2h"));
        mailbox.try_transact(|txn| txn.clear()).unwrap();
        assert_eq!(
            table(enquiries.ask(Request::Schedules(Schedules::List)).unwrap()),
            Vec::<FOValue>::new()
        );
    });
}

#[test]
fn schedule_logical_refusal_is_not_a_recording_transaction_failure() {
    use crate::failure::{ExarchFailure, ScheduleFailure};
    use ral_core::fact::Reason;
    with_granted_enquiries(|enquiries, _| {
        enquiries.ask(add_req("1h", "same", "first")).unwrap();
        let error = enquiries.ask(add_req("1h", "same", "second")).unwrap_err();
        assert_eq!(
            error.reason,
            Reason::host(&ExarchFailure::Schedule(
                ScheduleFailure::DuplicateLiveLabel("same".into())
            ))
        );
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let before = recorded_lines(&recorder).len();
        let syncs = recorder.sync_count();
        let audit = enquiries.call.audit();
        assert!(enquiries.ask(remove_req("absent")).is_ok());
        assert_eq!(enquiries.call.audit(), audit);
        assert_eq!(recorder.sync_count(), syncs);
        let lines = recorded_lines(&recorder);
        let [row] = &lines[before..] else {
            panic!("an absent removal must write only its row");
        };
        assert!(matches!(line_values(row).as_slice(), [
            Record::Display(Display::HarnessCall { verb, failed: true, .. }),
            Record::Forensic(crate::record::Forensic::HarnessResult { .. }),
        ] if verb == "unschedule"));
    });
}

#[test]
fn provider_reset_is_reserved_for_both_add_and_remove() {
    use crate::failure::{ExarchFailure, ScheduleFailure};
    use crate::record::{Forensic, ScheduleOrigin};
    use crate::schedule::{RESUME_LABEL, Trigger};
    use jiff::Timestamp;

    with_granted_enquiries(|enquiries, mailbox| {
        let recorder = enquiries.loan.get().unwrap().log.record_emitter();
        let assert_refused = |request, expected_verb, expected_label: &str| {
            let refusal = Reason::host(&ExarchFailure::Schedule(ScheduleFailure::Reserved(
                expected_label.into(),
            )));
            let start = recorded_lines(&recorder).len();
            let syncs = recorder.sync_count();
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.reason, refusal);
            let lines = recorded_lines(&recorder);
            let [row] = &lines[start..] else {
                panic!("a reserved operation must write just its refusal row");
            };
            assert!(matches!(line_values(row).as_slice(), [
                Record::Display(Display::HarnessCall { verb, subject: Some(label), failed: true, .. }),
                Record::Forensic(Forensic::HarnessResult { .. }),
            ] if verb == expected_verb && label == expected_label));
            assert_eq!(recorder.sync_count(), syncs);
            assert!(enquiries.call.audit().is_none());
        };
        assert_refused(
            add_req("2h", RESUME_LABEL, "fake reset"),
            "schedule",
            RESUME_LABEL,
        );
        let booking = mailbox
            .transact(|txn| txn.schedules().booked(RESUME_LABEL))
            .unwrap();
        assert!(booking.is_none());

        let at = Timestamp::now()
            .checked_add(Duration::from_hours(2))
            .unwrap();
        let label = "harness-booking";
        {
            let mut body = enquiries.loan.get().unwrap();
            mailbox
                .transact(|txn| {
                    body.schedules.schedule(
                        txn,
                        Trigger::At(at),
                        "real reset".into(),
                        label.into(),
                        ScheduleOrigin::ProviderReset,
                        vec![],
                    )
                })
                .unwrap()
                .unwrap();
        }
        let booking = || {
            mailbox
                .transact(|txn| {
                    (
                        txn.schedules().booked(label),
                        txn.schedules().get(label).map(|schedule| schedule.origin),
                    )
                })
                .unwrap()
        };
        let before = booking();
        assert!(matches!(
            before,
            (Some(_), Some(ScheduleOrigin::ProviderReset))
        ));
        assert_refused(remove_req(label), "unschedule", label);
        assert_eq!(booking(), before);
    });
}

#[test]
fn a_failed_schedule_sync_keeps_the_effect_and_its_single_row() {
    use crate::failure::ExarchFailure;
    use crate::record::{Control, Forensic};

    for remove in [false, true] {
        with_granted_enquiries(|enquiries, mailbox| {
            let label = "tonight";
            let request = if remove {
                enquiries.ask(add_req("2h", label, "wake")).unwrap();
                remove_req(label)
            } else {
                add_req("2h", label, "wake")
            };
            let recorder = enquiries.loan.get().unwrap().log.record_emitter();
            let before = recorded_lines(&recorder).len();
            let syncs = recorder.sync_count();
            recorder.before_sync(|| Err(std::io::Error::other("schedule S3 failure")));

            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Recording(
                    recorder.check_available().unwrap_err().failure(),
                ))
            );
            assert_eq!(recorder.sync_count(), syncs + 1);
            let after = recorded_lines(&recorder);
            let [commit] = &after[before..] else {
                panic!("a failed sync must not add a refusal row");
            };
            let line = line_values(commit);
            assert!(matches!(line.as_slice(), [
                Record::Control(effect),
                Record::Display(Display::HarnessCall { failed: false, .. }),
                Record::Forensic(Forensic::HarnessResult { .. }),
            ] if match effect {
                Control::Scheduled { label: seen, .. } => !remove && seen == label,
                Control::Unscheduled { label: seen } => remove && seen == label,
                _ => false,
            }));
            assert_eq!(
                mailbox
                    .transact(|txn| txn.schedules().get(label).is_some())
                    .unwrap(),
                !remove,
            );
        });
    }
}

#[test]
fn schedule_inner_append_and_outer_transaction_failures_keep_label_trigger_and_cause() {
    use crate::failure::{ExarchFailure, ScheduleFailure};
    use ral_core::fact::Reason;
    for poison in [false, true] {
        with_granted_enquiries(|enquiries, mailbox| {
            let recorder = enquiries.loan.get().unwrap().log.record_emitter();
            if poison {
                assert!(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = mailbox.transact(|_| panic!("poison schedule transaction"));
                    }))
                    .is_err()
                );
            } else {
                recorder.fail_after(0);
            }
            let Request::Schedules(Schedules::Add(add)) = add_req("1h", "never-armed", "wake")
            else {
                unreachable!()
            };
            let error = enquiries.schedule(add).unwrap_err();
            let why = recorder.check_available().unwrap_err().failure();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Schedule(ScheduleFailure::Recording {
                    label: Some("never-armed".into()),
                    trigger: Some("after 1h".into()),
                    cause: why,
                }))
            );
            assert_eq!(error.hints(), []);
        });
    }
}
