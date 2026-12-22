use super::*;
use crate::bus::AgentLog;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Every pending post has its payload either on the desk or in `lent`.
fn assert_queue_is_mail(address: &AgentAddress, lent: &VecDeque<Unit>) {
    address
        .inspect(|view| {
            let desk = view.desk.expect("a live owner has its desk");
            let lent: Vec<_> = lent
                .iter()
                .flat_map(|unit| match unit {
                    Unit::Input(inputs) => inputs.iter().map(|(id, _)| *id).collect(),
                    Unit::Command(id, _) => vec![*id],
                    Unit::Join(_) => Vec::new(),
                })
                .collect();
            let pending: Vec<_> = view.mail().pending().map(|(id, _)| id).collect();
            assert!(desk.payloads.keys().all(|id| pending.contains(id)));
            assert!(
                pending
                    .iter()
                    .all(|id| desk.payloads.contains_key(id) != lent.contains(id))
            );
        })
        .unwrap();
}

#[test]
fn queue_restoration_matches_the_fold_after_takes_recalls_and_unwinds() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "mailbox-queue-oracle");
    let address = root.address().clone();
    let _exchange = start(&mut root);
    for round in 0..40 {
        address
            .steer(format!("first {round}"), Some("preface".into()))
            .unwrap();
        address.command(Command::Read(Read::Resources)).unwrap();
        address.steer(format!("later {round}"), None).unwrap();
        assert_queue_is_mail(&address, &VecDeque::new());
        let mut hand = root.drain();
        assert_queue_is_mail(&address, &hand.units);
        if round % 2 == 0 {
            let _ = hand.take(Then::Nothing, Vec::new()).unwrap().unwrap();
        } else {
            address.recall().unwrap();
        }
        assert_queue_is_mail(&address, &hand.units);
        drop(hand);
        drop(drain(&mut root));
        assert_queue_is_mail(&address, &VecDeque::new());
        let replayed = journal.replayed_for_test();
        address
            .inspect(|view| assert_eq!(view.control, &replayed))
            .unwrap();
    }
}

#[test]
fn a_join_does_not_split_a_human_run() {
    let mut root = mailbox(Admission::Free);
    let address = root.address().clone();
    address.steer("first".into(), None).unwrap();
    address.queue_join(AgentId::new(19));
    address.steer("second".into(), None).unwrap();
    let Next::Hand(mut hand) = next(&mut root, false) else {
        panic!("expected join")
    };
    assert_eq!(hand.join().unwrap(), Some(AgentId::new(19)));
    drop(hand);
    assert!(matches!(take(&mut root).0, Input::Human { text, .. } if text == "first\nsecond"));
}

#[test]
fn a_panic_under_the_run_lock_ends_every_root_without_appending() {
    let (publisher, _feed) = FleetBus::session();
    let dir = OwnDir::for_test("run-lock-poison").unwrap();
    let scope = SessionScope::default();
    let (run, _) = Run::found(
        &dir,
        &scope,
        publisher,
        started("root", Lineage::Found { resumable: false }),
        "system".into(),
    )
    .unwrap();
    let mut first = attach(run.emitter(AgentId::new(0)), Admission::Free, scope.child());
    let actor = first.address().clone();
    let command = actor
        .command(Command::Read(Read::Hatch {
            memory: Memory::Amnemon,
            name: None,
        }))
        .unwrap();
    let Next::Hand(hand) = next(&mut first, false) else {
        panic!("expected a command")
    };
    let id = run.allocate().unwrap();
    let identity = AgentIdentity {
        id,
        name: "second".into(),
        started: Instant::now(),
        parent: None,
        fuel: 0,
        home: scope.child(),
        admission: Admission::Free,
        returns: false,
        journal: run.emitter(id),
    };
    let (second, _) = actor
        .birth(
            identity,
            started("second", Lineage::New { actor: actor.id() }),
            None,
            Some(command),
            None,
            Vec::new(),
            "system".into(),
        )
        .unwrap();
    drop(hand);
    let second = second.address();
    let written = || dir.read(crate::record::RECORD).unwrap();
    let before = written();
    assert!(
        catch_unwind(AssertUnwindSafe(
            || second.inspect(|_| panic!("unwind under the run lock"))
        ))
        .is_err()
    );
    for root in [&actor, second] {
        assert!(!root.is_live());
        assert!(root.home().is_cancelled());
        assert!(matches!(root.inspect(|_| ()), Err(Unavailable::Failed(_))));
        assert!(matches!(
            root.steer("refused".into(), None),
            Err(Refused::Failed(_))
        ));
    }
    assert!(matches!(
        second.0.journal.fault().unwrap().cause(),
        Cause::Recording(RecordingFailure::Recording {
            stage: RecordingStage::Append,
            ..
        })
    ));
    assert_eq!(written(), before);
}

#[test]
fn dismissal_reports_the_written_decision_before_sync_failure() {
    let (_dir, journal, parent) = journaled(Admission::Free, "dismiss-written-uncertain");
    let actor = parent.address();
    let child = helper_of(actor, "pending", WAIT);
    let helper = child.address();
    journal.before_sync(|| Err(std::io::Error::other("dismissal sync failed")));
    let result = actor.dismiss(helper, |_| rows("dismiss"));
    assert!(matches!(
        result,
        Err(DismissError::Uncertified(Unavailable::Failed(_)))
    ));
    assert!(!helper.is_live());
    assert!(helper.0.journal.closed_at().is_some());
    assert!(actor.inspect(|_| ()).is_ok());
}

#[test]
fn inspection_does_not_notify_but_poison_does() {
    let root = mailbox(Admission::Free);
    let address = root.address();
    let notifications = || address.0.journal.run().notifications();
    let before = notifications();
    address.inspect(|_| ()).unwrap();
    assert_eq!(notifications(), before);
    assert!(catch_unwind(AssertUnwindSafe(|| address.inspect(|_| panic!("unwind")))).is_err());
    assert!(notifications() > before);
}

#[test]
fn acquiring_and_releasing_during_an_existing_unwind_does_not_poison() {
    struct Inspect<'a>(&'a AgentAddress);
    impl Drop for Inspect<'_> {
        fn drop(&mut self) {
            assert!(self.0.inspect(|_| ()).is_ok());
        }
    }
    let root = mailbox(Admission::Free);
    let address = root.address();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _inspect = Inspect(address);
            panic!("before lock");
        }))
        .is_err()
    );
    assert!(address.is_live());
}

/// A helper just born to `parent`, neither certified nor attached, under a home
/// that no ancestor's cancellation reaches: only its desk leads there.
fn newborn(parent: &AgentAddress) -> AgentMailbox {
    let run = parent.0.journal.run();
    let id = run.allocate().unwrap();
    let identity = AgentIdentity {
        id,
        name: "newborn".into(),
        started: Instant::now(),
        parent: Some(parent.clone()),
        fuel: 0,
        home: SessionScope::default().child(),
        admission: Admission::Parent { idle: WAIT },
        returns: true,
        journal: run.emitter(id),
    };
    let task = AgentMessage {
        from: parent.id(),
        from_name: parent.name().into(),
        text: "task".into(),
    };
    let lineage = Lineage::Helper {
        parent: parent.id(),
    };
    let (child, _) = parent
        .birth(
            identity,
            started("newborn", lineage),
            Some(task),
            None,
            None,
            Vec::new(),
            "system".into(),
        )
        .unwrap();
    child
}

#[test]
fn a_newborn_is_closed_by_its_parents_close_clear_or_rebind() {
    type Act = fn(&mut AgentMailbox, &mut AgentLog) -> AgentMailbox;
    let close: Act = |root, _| {
        let child = newborn(root.address());
        root.address().close(Cause::Ended, None).unwrap();
        child
    };
    let clear: Act = |root, log| {
        let address = root.address().clone();
        let command = address.command(Command::Rewrite(Rewrite::Clear)).unwrap();
        let Next::Hand(_hand) = next(root, false) else {
            panic!("expected a command")
        };
        let child = newborn(&address);
        assert!(address.clear(command, log).unwrap().is_some());
        child
    };
    let rebind: Act = |root, log| {
        let child = newborn(root.address());
        let _ = root.address().rebound("rebound".into(), log).unwrap();
        child
    };
    for (label, act) in [("close", close), ("clear", clear), ("rebind", rebind)] {
        let (dir, journal, mut root) = journaled(Admission::Free, label);
        let mut log = AgentLog::born(
            journal.clone(),
            &dir,
            &started("root", Lineage::Found { resumable: false }),
            &commits(&journal)[0],
            None,
        );
        let mut child = act(&mut root, &mut log);
        let address = child.address().clone();
        assert!(address.0.journal.closed_at().is_some(), "{label}");
        assert!(address.home().is_cancelled(), "{label}");
        assert!(matches!(next(&mut child, false), Next::Ended), "{label}");
    }
}

#[test]
fn a_panic_before_a_newborn_finds_its_owner_cuts_the_root() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "abandoned-birth");
    let address = root.address().clone();
    let mut born = None;
    let mut before = None;
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let newborn = helper_of(&address, "task", WAIT);
            born = Some(newborn.address().clone());
            before = Some(journal.run().written().unwrap());
            panic!("before the newborn has its owner");
        }))
        .is_err()
    );
    let born = born.unwrap();
    assert!(!born.is_live());
    assert!(!address.is_live(), "no open agent is left unowned");
    assert!(address.home().is_cancelled());
    assert!(born.home().is_cancelled());
    assert!(matches!(next(&mut root, true), Next::Ended));
    assert_eq!(Some(journal.run().written().unwrap()), before);
}
