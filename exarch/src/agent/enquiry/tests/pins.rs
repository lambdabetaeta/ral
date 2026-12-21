//! The pins family, and the surfaces it records beside.

use super::*;
use crate::record::Commit;

/// `` `exarch-pins `set ``: a one-span text card under `key`.
fn pin_set_req(key: &str, text: &str) -> Request {
    let body = FOValue::Map {
        entries: vec![(
            "spans".into(),
            FOValue::List {
                items: vec![FOValue::Map {
                    entries: vec![("text".into(), text.to_string().encode())].into(),
                }]
                .into(),
            },
        )]
        .into(),
    };
    let body = Card::decode(&tag("text", Some(body))).expect("a one-span text card");
    Request::Pins(Pins::Set(Pin {
        key: key.to_string(),
        body,
    }))
}

fn pin_clear_req(key: &str) -> Request {
    Request::Pins(Pins::Clear(key.to_string()))
}

fn pin_read_req(key: &str) -> Request {
    Request::Pins(Pins::Read(key.to_string()))
}

/// What a read answered: the card of a `some`, or `None` for a `none`.
fn slot(answer: FOValue) -> Option<FOValue> {
    match answer {
        FOValue::Variant { label, payload } if label == "some" => {
            payload.map(ral_core::data::Payload::into_inner)
        }
        FOValue::Variant {
            label,
            payload: None,
        } if label == "none" => None,
        other => panic!("a read answers `some or `none, got {other:?}"),
    }
}

/// `` `set ``/`` `clear `` write and empty the register
/// `` `read ``/`` `list `` answer from.
#[test]
fn pin_set_and_clear_round_trip_through_the_enquiries() {
    use crate::record::Forensic;

    with_enquiries(|d, _agent| {
        let recorder = d.body.log.seam();
        let start = commits(recorder).len();
        let syncs = recorder.sync_count();
        assert!(
            slot(d.ask(pin_read_req("tasks")).expect("a read answers")).is_none(),
            "an unset key must read `none"
        );

        d.ask(pin_set_req("tasks", "hi"))
            .expect("`exarch-pins `set` must answer Ok");
        let answer = slot(
            d.ask(pin_read_req("tasks"))
                .expect("a set key must read back"),
        )
        .expect("a set key reads `some");
        let card = crate::card::value_to_card(&answer).expect("the readback must decode as a card");
        assert!(
            matches!(
                card.marks(),
                [crate::card::Mark::Text { spans }]
                    if spans.len() == 1 && spans[0].text == "hi"
            ),
            "`set` must write the canonical card, got {card:?}"
        );

        d.ask(pin_clear_req("tasks"))
            .expect("`exarch-pins `clear` must answer Ok");
        assert!(
            slot(d.ask(pin_read_req("tasks")).expect("a read answers")).is_none(),
            "`clear` must empty the slot `set` wrote"
        );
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
            let recorder = enquiries.body.log.seam();
            assert_eq!(
                error.reason,
                Reason::host(&ExarchFailure::Recording(
                    recorder.check_available().unwrap_err().failure(),
                ))
            );
            assert!(!enquiries.body.pins.contains_key("draft"));
            assert!(enquiries.body.reply.is_none());
            assert!(enquiries.audit().is_none());
            assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
            assert_eq!(recorder.sync_count(), syncs);
        });
    }
}

/// Every surface class the live applier renders also records through the
/// seam — a `Display` record (or, for the pin register, `Forensic`) — in
/// the order it arrived.  A pin/unpin additionally publishes a `Transient`
/// beside its `Forensic` twin: the durable breadcrumb and the live
/// register the process is holding, two records for one act.
#[test]
fn live_surfaces_record_their_seam_twins() {
    use crate::bus::Signal;
    use crate::record::{Display, Forensic, Record, Transient};

    with_enquiries(|d, _agent| {
        let feed = d.observe();
        let rx = feed.rx();
        let read = ral_core::shell::runtime::Observation::instant(
            ral_core::test_helper::site(),
            None,
            ral_core::shell::runtime::Observed::Read(ral_core::fact::Read {
                path: "a.rs".into(),
            }),
        );
        d.surface(&read.to_surface());
        d.surface(&FOValue::Variant {
            label: "card".into(),
            payload: Some(
                FOValue::List {
                    items: vec![].into(),
                }
                .into(),
            ),
        });
        d.surface(
            &ral_core::shell::runtime::DoneEvent {
                id: ral_core::shell::runtime::WorkerId(7),
                title: "<block>".into(),
                elapsed_ms: 0,
                outcome: ral_core::shell::runtime::Done::Ok(()),
            }
            .to_surface(),
        );
        d.surface(
            &ral_core::shell::runtime::Notice::Reap(ral_core::shell::runtime::ReapNotice {
                id: ral_core::shell::runtime::WorkerId(1),
                title: "sleep 10".into(),
                cause: ral_core::shell::runtime::ReapCause::Retention,
            })
            .to_surface(),
        );
        d.ask(pin_set_req("tasks", "hi"))
            .expect("`exarch-pins `set` must answer Ok");
        d.ask(pin_clear_req("tasks"))
            .expect("`exarch-pins `clear` must answer Ok");

        let mut facts: Vec<&'static str> = Vec::new();
        let mut transients: Vec<&'static str> = Vec::new();
        for signal in rx.drain_pending() {
            match signal {
                Signal::Commit(commits) => {
                    facts.extend(
                        commits
                            .iter()
                            .filter(|commit| commit.agent() == d.address.id())
                            .flat_map(Commit::records)
                            .filter_map(|fact| {
                                Some(match fact.value() {
                                    Record::Display(Display::Observation { .. }) => "io",
                                    Record::Display(Display::Card { .. }) => "card",
                                    Record::Display(Display::Done {
                                        outcome: ral_core::fact::Done::Ok(()),
                                        ..
                                    }) => "done",
                                    Record::Forensic(Forensic::Reap { cause, .. })
                                        if cause == "retention" =>
                                    {
                                        "notice"
                                    }
                                    Record::Forensic(Forensic::Pin { key }) if key == "tasks" => {
                                        "pin"
                                    }
                                    Record::Forensic(Forensic::Unpin { key }) if key == "tasks" => {
                                        "unpin"
                                    }
                                    _ => return None,
                                })
                            }),
                    );
                }
                Signal::Transient(_, t) => transients.push(match t {
                    Transient::Pin { key, .. } if key == "tasks" => "pin",
                    Transient::Unpin { key } if key == "tasks" => "unpin",
                    _ => continue,
                }),
                Signal::Born(..) | Signal::Synced { .. } => {}
            }
        }
        assert_eq!(
            transients,
            ["pin", "unpin"],
            "the pin register's live copy also publishes as a Transient beside its Forensic twin"
        );
        assert_eq!(
            facts,
            ["io", "card", "done", "notice", "pin", "unpin"],
            "every class records its twin, in the order it surfaced"
        );
    });
}
