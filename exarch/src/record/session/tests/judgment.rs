use super::*;
use crate::record::tests::assert_sealed_refusal;
use crate::record::{Display, EnquiryAction, Schedule, ScheduleOrigin};
use ral_core::path::Visibility;

fn one(agent: AgentId, control: Control) -> judge::DecisionLine {
    NonEmpty::one((agent, NonEmpty::one(Record::Control(control))))
}

fn post(sender: Sender) -> Control {
    Control::Posted(Post {
        sender,
        text: "input".into(),
    })
}

fn local(log: &AgentLog, state: &mut ControlState, control: Control) -> Commit {
    log.seam()
        .commit_to(state, NonEmpty::one(control), Vec::new())
        .unwrap()
}

fn take(id: PostId) -> Control {
    Control::Taken {
        posts: NonEmpty::one(id),
    }
}

fn display_as(verb: EnquiryAction) -> Record {
    Display::HarnessCall {
        verb,
        subject: None,
        payload: "not authority".into(),
        failed: true,
    }
    .into()
}

#[test]
fn sealed_decisions_cannot_omit_pairings_or_smuggle_other_authority() {
    const AT: u64 = 100;
    let dir = fixture_dir("decision-prefix");
    let (root, mut root_state) = founding(&dir, "system", RecordedGrants::default());
    let (root_id, child_id, grand_id) = (root.id(), AgentId::new(1), AgentId::new(2));
    let child = mnemon(&root, child_id);
    let grand = mnemon(&child, grand_id);
    let mut grand_state = scanned(&dir).agents.remove(&grand_id).unwrap().control;
    let task = grand_state.mail().pending().next().unwrap().0;
    drop(local(
        &grand,
        &mut grand_state,
        Control::Withdrawn {
            posts: NonEmpty::one(task),
        },
    ));
    let cmd = PostId::of(&local(
        &root,
        &mut root_state,
        post(Sender::Command(Verb::New {
            name: Some("requested".into()),
        })),
    ));
    let booking = local(
        &root,
        &mut root_state,
        Control::Scheduled {
            label: "cron".into(),
            schedule: Schedule {
                prompt: "check".into(),
                trigger: "every minute".into(),
                cron: Some("* * * * *".into()),
                next_unix_ms: 1,
                fires: 0,
                origin: ScheduleOrigin::Agent,
            },
        },
    )
    .number();
    let seed = judge::stage(NonEmpty::one((
        root_id,
        SeedKind::Prompt,
        "waiting for a take".into(),
    )));
    drop(
        root.seam()
            .run()
            .commit_with_at(
                NonEmpty::one(Group::Steps {
                    agent: root_id,
                    state: &mut root_state,
                    records: seed.first.1,
                }),
                AT,
            )
            .unwrap(),
    );

    let tree = scanned(&dir);
    let state = |id| &tree.agents[&id].control;
    let prefix = dir.read(RECORD).unwrap();
    let refuse = |line, reason| {
        let image = fixture_dir("sealed-nondecision");
        drop(image.publish(RECORD, &prefix, Visibility::Private).unwrap());
        assert_sealed_refusal(&image, AT, &line, reason);
    };

    let paid = judge::payment(child_id, state(child_id), Status::Stopped, "payment".into());
    let mut unpaired = paid.clone();
    unpaired.rest.clear();
    unpaired
        .first
        .1
        .rest
        .push(display_as(EnquiryAction::Message));
    refuse(unpaired, "owed report must be the parent's only fact");
    let mut piggybacked = paid;
    piggybacked
        .rest
        .push((grand_id, NonEmpty::one(Forensic::Cancelled.into())));
    refuse(piggybacked, "owed report must be the parent's only fact");
    let mut unowed = judge::payment(grand_id, state(grand_id), Status::Stopped, String::new());
    assert!(unowed.rest.is_empty());
    unowed
        .rest
        .push(one(child_id, post(Sender::Report { child: grand_id })).first);
    refuse(unowed, "no debt authorizes a report");
    refuse(
        one(
            root_id,
            Control::Status {
                status: Status::Stopped,
            },
        ),
        "taken, unanswered seed",
    );

    let close = judge::self_close(
        &tree.forest,
        state,
        child_id,
        Cause::Ended,
        None,
        "ended".into(),
    );
    let mut missing = close.clone();
    missing.first = missing.rest.remove(0);
    refuse(missing, "expected the open subtree");
    let mut unresolved = close.clone();
    unresolved.rest[0]
        .1
        .rest
        .retain(|row| !matches!(row, Record::Control(Control::Withdrawn { .. })));
    refuse(unresolved, "resolve exactly its pre-state obligations");
    let mut late_presentation = close;
    late_presentation.rest[0]
        .1
        .rest
        .push(Forensic::Cancelled.into());
    refuse(late_presentation, "follows SessionClosed");

    let unborn = AgentId::new(3);
    let mut started = tree.agents[&child_id].started.clone();
    started.name = "wrong name".into();
    let mut spawn = judge::spawn(
        root_id,
        unborn,
        started.clone(),
        "task".into(),
        None,
        "system".into(),
        vec![display_as(EnquiryAction::Spawn)],
    );
    spawn.first.1.first = Record::Control(take(cmd));
    refuse(spawn, "actor carrying only presentation rows");
    started.lineage = Lineage::New { actor: root_id };
    refuse(
        judge::hatch(
            root_id,
            unborn,
            started,
            cmd,
            None,
            "system".into(),
            Vec::new(),
        ),
        "differs from the requested name",
    );
    refuse(
        judge::stage(NonEmpty::one((
            child_id,
            SeedKind::Prompt,
            "not a root".into(),
        ))),
        "participating human root",
    );

    let fire = |booking, next| Control::Fired {
        label: "cron".into(),
        booking,
        next_unix_ms: Some(next),
    };
    let wake = |booking, next| {
        let mut line = one(root_id, post(Sender::Wakeup { booking }));
        line.first.1.rest.push(Record::Control(fire(booking, next)));
        line
    };
    refuse(wake(booking - 1, AT + 1), "requires a current booking");
    refuse(wake(booking, AT), "successor must be after");
    refuse(
        one(root_id, fire(booking, AT + 1)),
        "posts exactly one wakeup",
    );

    let grand_close = judge::self_close(
        &tree.forest,
        state,
        grand_id,
        Cause::Ended,
        None,
        String::new(),
    );
    assert!(grand_close.rest.is_empty());
    drop(
        root.seam()
            .run()
            .commit_with_at(
                NonEmpty::one(Group::Steps {
                    agent: grand_id,
                    state: &mut grand_state,
                    records: grand_close.first.1,
                }),
                AT,
            )
            .unwrap(),
    );
    assert_eq!(scanned(&dir).agents[&grand_id].control, grand_state);
    assert_sealed_refusal(
        &dir,
        AT,
        &NonEmpty::one((grand_id, NonEmpty::one(Forensic::Cancelled.into()))),
        "unknown or closed",
    );
}

#[test]
fn payment_authority_is_unchanged_when_presentation_is_changed_or_deleted() {
    let mut authority = None;
    for verb in [
        None,
        Some(EnquiryAction::Dismiss),
        Some(EnquiryAction::Message),
    ] {
        let dir = fixture_dir("payment-presentation");
        let (root, mut root_state) = founding(&dir, "system", RecordedGrants::default());
        let child = mnemon(&root, AgentId::new(1));
        let mut child_state = scanned(&dir).agents.remove(&child.id()).unwrap().control;
        let task = child_state.mail().pending().next().unwrap().0;
        let taken = local(&child, &mut child_state, take(task));
        assert!(child_state.mail().owes());
        let mut payment =
            judge::payment(child.id(), &child_state, Status::Stopped, "payment".into());
        if let Some(verb) = verb {
            let rows = &mut payment.first.1;
            let status = std::mem::replace(&mut rows.first, display_as(verb));
            rows.rest.insert(0, status);
        }
        let [(parent, report)]: [_; 1] = payment.rest.try_into().unwrap();
        assert_eq!(parent, root.id());
        let slices = root
            .seam()
            .run()
            .commit_with(NonEmpty {
                first: Group::Steps {
                    agent: child.id(),
                    state: &mut child_state,
                    records: payment.first.1,
                },
                rest: vec![Group::Steps {
                    agent: parent,
                    state: &mut root_state,
                    records: report,
                }],
            })
            .unwrap();
        let [(paid, _), (reported, _)] = slices.as_slice() else {
            panic!("a payment has two slices")
        };
        assert_eq!(paid.prev(), taken.number());
        assert_eq!(paid.number(), reported.number());
        assert_eq!(
            reported.records().first.locus().seq().index(),
            1 + usize::from(verb.is_some())
        );
        let tree = scanned(&dir);
        assert_eq!(tree.agents[&root.id()].control, root_state);
        assert_eq!(tree.agents[&child.id()].control, child_state);
        assert!(!child_state.mail().owes());
        assert!(
            matches!(root_state.mail().post(PostId::of(reported)), Some(Post { sender: Sender::Report { child: id }, .. }) if *id == child.id())
        );
        let pair = (child_state, root_state);
        assert_eq!(*authority.get_or_insert_with(|| pair.clone()), pair);
    }
}
