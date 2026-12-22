//! The pins family, and the surfaces it records beside.

use super::*;

fn pin_card(text: &str) -> Card {
    Card(vec![crate::card::Mark::Text {
        spans: vec![crate::card::Span::plain(text)],
    }])
}

fn pin_set_req(key: &str, text: &str) -> Request {
    Request::Pins(Pins::Set(Pin {
        key: key.to_string(),
        body: pin_card(text),
    }))
}

fn pin_clear_req(key: &str) -> Request {
    Request::Pins(Pins::Clear(key.to_string()))
}

fn pin_read_req(key: &str) -> Request {
    Request::Pins(Pins::Read(key.to_string()))
}

/// `` `set ``/`` `clear `` write and empty the register
/// `` `read ``/`` `list `` answer from.
#[test]
fn pin_set_and_clear_round_trip_through_the_enquiries() {
    with_enquiries(|d, _agent| {
        let recorder = d.body.log.seam();
        let start = commits(recorder).len();
        let syncs = recorder.sync_count();
        let none = tag("none", None);
        assert_eq!(d.ask(pin_read_req("tasks")).unwrap(), none);
        d.ask(pin_set_req("tasks", "hi")).unwrap();
        let card = pin_card("hi").encode();
        assert_eq!(
            d.ask(pin_read_req("tasks")).unwrap(),
            tag("some", Some(card))
        );
        let keys = d.ask(Request::Pins(Pins::List)).unwrap();
        assert_eq!(keys, vec!["tasks".to_string()].encode());
        d.ask(pin_clear_req("tasks")).unwrap();
        assert_eq!(d.ask(pin_read_req("tasks")).unwrap(), none);
        let recorder = d.body.log.seam();
        let lines = commits(recorder);
        let [set, clear] = &lines[start..] else {
            panic!("only set and clear should append, one line each");
        };
        assert!(matches!(set.values().as_slice(), [
            Record::Forensic(Forensic::Pin { key }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if key == "tasks" && *verb == EnquiryAction::Pin));
        assert!(matches!(clear.values().as_slice(), [
            Record::Forensic(Forensic::Unpin { key }),
            Record::Display(Display::HarnessCall { verb, failed: false, .. }),
            Record::Forensic(Forensic::HarnessResult { .. }),
        ] if key == "tasks" && *verb == EnquiryAction::Unpin));
        assert_eq!(recorder.sync_count(), syncs);
    });
}

#[test]
fn a_failed_append_stages_nothing() {
    for pin in [true, false] {
        with_enquiries(|enquiries, mailbox| {
            if !pin {
                take_seed(mailbox, enquiries.fleet);
            }
            let recorder = enquiries.body.log.seam();
            let dir = enquiries.fleet.launch.run_dir().clone();
            let before = dir.read(crate::record::RECORD).unwrap();
            let syncs = recorder.sync_count();
            recorder.fail_after(0);
            let request = if pin {
                pin_set_req("draft", "not recorded")
            } else {
                reply_req(text("not recorded"))
            };
            let error = enquiries.ask(request).unwrap_err();
            assert_eq!(error.reason, recording_failure(enquiries));
            let recorder = enquiries.body.log.seam();
            assert!(!enquiries.body.pins.contains_key("draft"));
            assert!(enquiries.body.reply.is_none());
            assert!(enquiries.audit().is_none());
            assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
            assert_eq!(recorder.sync_count(), syncs);
        });
    }
}

/// Every surface class records its row in the order it came, an unknown one
/// as a note. A pin also publishes the register's live copy.
#[test]
fn live_surfaces_record_their_seam_twins() {
    use crate::card::testkit::card_value;
    use ral_core::shell::runtime::{
        Done, DoneEvent, Notice, Observation, Observed, Pruned, ReapCause, ReapNotice, WorkerId,
    };

    with_enquiries(|d, _agent| {
        let feed = d.fleet.take_feed().expect("the fleet's one feed");
        let read = Observed::Read(ral_core::fact::Read {
            path: "a.rs".into(),
        });
        let done = DoneEvent {
            id: WorkerId(7),
            title: "<block>".into(),
            elapsed_ms: 0,
            outcome: Done::Ok(()),
        };
        let reap = Notice::Reap(ReapNotice {
            id: WorkerId(1),
            title: "sleep 10".into(),
            cause: ReapCause::Retention,
        });
        let prune = Notice::Prune(vec![Pruned {
            name: "x".into(),
            idle_calls: 256,
            kind: "Int".into(),
        }]);
        for value in [
            Observation::instant(ral_core::test_helper::site(), None, read).to_surface(),
            card_value(vec![]),
            done.to_surface(),
            reap.to_surface(),
            prune.to_surface(),
            text("nope"),
        ] {
            d.surface(&value);
        }
        d.ask(pin_set_req("tasks", "hi")).unwrap();
        d.ask(pin_clear_req("tasks")).unwrap();

        let mut facts = Vec::new();
        let mut transients = Vec::new();
        for signal in feed.rx().drain_pending() {
            match signal {
                Signal::Commit(commits) => facts.extend(
                    commits
                        .into_iter()
                        .flat_map(crate::record::Commit::into_records)
                        .map(crate::record::Recorded::into_value),
                ),
                Signal::Transient(_, t) => transients.push(t),
                Signal::Born(..) => {}
            }
        }
        assert!(
            matches!(facts.as_slice(), [
                Record::Display(Display::Observation { deferred: false, .. }),
                Record::Display(Display::Card { .. }),
                Record::Display(Display::Done { id: Some(7), outcome: Done::Ok(()), .. }),
                Record::Forensic(Forensic::Reap { cause, .. }),
                Record::Forensic(Forensic::Prune { names, idle_calls }),
                Record::Forensic(Forensic::SystemNote { text }),
                Record::Forensic(Forensic::Pin { key: pinned }),
                Record::Display(Display::HarnessCall { .. }),
                Record::Forensic(Forensic::HarnessResult { .. }),
                Record::Forensic(Forensic::Unpin { key: unpinned }),
                Record::Display(Display::HarnessCall { .. }),
                Record::Forensic(Forensic::HarnessResult { .. }),
            ] if cause == "retention" && names == &["x"] && idle_calls == &[256]
                && text.contains("no rendering") && pinned == "tasks" && unpinned == "tasks"),
            "{facts:?}"
        );
        assert!(matches!(transients.as_slice(), [
                Transient::Pin { key: pinned, .. },
                Transient::Unpin { key: unpinned },
            ] if pinned == "tasks" && unpinned == "tasks"));
    });
}
