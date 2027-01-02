use super::*;
use crate::exarchate::AgentLog;
use crate::exarchate::Declined;
use crate::exarchate::UserAction;
use crate::provider::{PickByName, Tuning};
use crate::record::AgentCommand;
use crate::record::BirthKind;
use ral_core::process::RootCause;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The live state marks exactly the pending posts in `units`.
fn assert_queue_is_mail(address: &AgentAddress, units: &VecDeque<OfferedItem>) {
    address
        .inspect(|view| {
            let live = view.live_agent.expect("a live owner has live state");
            let offered_posts: Vec<_> = units.iter().flat_map(OfferedItem::posts).collect();
            let pending: Vec<_> = view.mail().pending().map(|(id, _)| id).collect();
            assert!(
                live.offered_posts
                    .iter()
                    .eq(pending.iter().filter(|id| offered_posts.contains(id)))
            );
            assert!(live.extras.keys().all(|id| pending.contains(id)));
        })
        .unwrap();
}

#[test]
fn queue_restoration_matches_the_fold_after_takes_recalls_and_unwinds() {
    let (_dir, journal, mut root) = journaled("mailbox-queue-oracle");
    let address = root.address().clone();
    let _exchange = start(&mut root);
    let pick = PickByName {
        account: "openrouter".into(),
        model: "switched-model".into(),
        via: None,
        tuning: Tuning::default(),
    };
    for round in 0..4 {
        address.say(&format!("first {round}")).unwrap();
        address
            .act(UserAction::Command(AgentCommand::Resources))
            .unwrap();
        address
            .act(UserAction::Command(AgentCommand::Model(pick.clone())))
            .unwrap();
        address.say(&format!("later {round}")).unwrap();
        assert_queue_is_mail(&address, &VecDeque::new());
        let mut offered = root.drain().unwrap();
        assert_queue_is_mail(&address, &offered.units);
        if round % 2 == 0 {
            let _ = offered
                .take(FollowUp::Nothing, Vec::new(), None)
                .unwrap()
                .unwrap();
        } else {
            address.recall().unwrap();
        }
        assert_queue_is_mail(&address, &offered.units);
        drop(offered);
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
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("first").unwrap();
    address.queue_join(AgentId::new(19));
    address.say("second").unwrap();
    let Next::Command { mut offered, .. } = root.next() else {
        panic!("expected join")
    };
    assert_eq!(offered.join().unwrap(), Some(AgentId::new(19)));
    drop(offered);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Human, text, .. }, _) if text == "first\nsecond")
    );
}

#[test]
fn a_panic_under_the_exarchate_lock_ends_every_root_without_appending() {
    let dir = OwnDir::for_test("exarchate-lock-poison").unwrap();
    let scope = SessionScope::default();
    let (exarchate, _) = Exarchate::start(
        &dir,
        &scope,
        Decision::Start {
            started: started("root"),
            tools: false,
            place: None,
            returns: false,
            machine: false,
            system: "system".into(),
        },
    )
    .unwrap();
    let mut first = attach(&exarchate.emitter(AgentId::new(0)), scope.child());
    let actor = first.address().clone();
    let second = opened(&mut first, scope.child());
    let second = second.address();
    let written = || dir.read(crate::record::RECORD).unwrap();
    let before = written();
    assert!(
        catch_unwind(AssertUnwindSafe(
            || second.inspect(|_| panic!("unwind under the exarchate's lock"))
        ))
        .is_err()
    );
    for root in [&actor, second] {
        assert!(!root.is_live());
        assert!(root.home().is_cancelled());
        assert!(matches!(root.inspect(|_| ()), Err(Unavailable::Failed(_))));
        assert!(matches!(root.say("refused"), Err(Declined::Failed(_))));
    }
    assert!(matches!(
        journal_of(second).fault().unwrap().cause(),
        Cause::Recording(RecordingFailure::Recording {
            stage: RecordingStage::Append,
            ..
        })
    ));
    assert_eq!(written(), before);
}

#[test]
fn dismissal_reports_the_written_decision_before_sync_failure() {
    let (_dir, journal, parent) = journaled("dismiss-written-uncertain");
    let actor = parent.address();
    let child = helper_of(&parent, "pending", WAIT);
    let helper = child.address();
    journal.before_sync(|| Err(std::io::Error::other("dismissal sync failed")));
    let result = parent.dismiss(helper.id(), |_| row("dismiss"));
    assert!(matches!(
        result,
        Err(DismissError::Uncertified(Unavailable::Failed(_)))
    ));
    assert!(!helper.is_live());
    assert!(journal_of(helper).closed_at().is_some());
    assert!(actor.inspect(|_| ()).is_ok());
}

#[test]
fn inspection_does_not_notify_but_poison_does() {
    let (_dir, root) = mailbox();
    let address = root.address();
    let notifications = || address.exarchate().notifications();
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
    let (_dir, root) = mailbox();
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
/// that no ancestor can cancel. Only its live state holds that scope.
fn newborn(parent: &AgentMailbox) -> AgentMailbox {
    let exarchate = parent.address().exarchate();
    let id = exarchate.allocate().unwrap();
    let reports_to = ReportsTo::Parent {
        parent: parent.address().who().clone(),
        idle: IdleLimit::After(WAIT),
    };
    let home = SessionScope::default().child();
    let who = identity(id, "newborn", home, reports_to);
    let kind = BirthKind::Helper {
        task: "task".into(),
        memory: crate::record::Memory::Amnemon,
    };
    let name = exarchate.hold_name(id, &who.name);
    let (child, _) = parent
        .birth(
            (name, who),
            started("newborn"),
            kind,
            "system".into(),
            Vec::new(),
            &SessionScope::default(),
        )
        .unwrap()
        .expect("nothing stops the birth");
    child
}

/// The newborns' homes are below no scope, so only removing their live state cancels them.
#[test]
fn live_agent_state_is_removed_only_once_its_home_is_cancelled() {
    let (_dir, root) = mailbox();
    let [retired, dropped, poisoned] = std::array::from_fn(|_| newborn(&root));
    let homes = [retired.home(), dropped.home(), poisoned.home()];
    assert!(homes.iter().all(|home| !home.is_cancelled()));

    retired.retire();
    assert!(homes[0].is_cancelled());
    drop(dropped);
    assert!(homes[1].is_cancelled());
    root.address().exarchate().poison();
    poisoned.retire();
    assert!(homes[2].is_cancelled());
}

#[test]
fn a_refused_line_cuts_its_root() {
    let (_dir, root) = mailbox();
    let address = root.address();
    let helper = helper_of(&root, "task", WAIT);
    let refused = address.exarchate().write_built(address.id(), None, 0, |_| {
        Err(crate::record::Refusal {
            line: 0,
            slot: 0,
            reason: "injected".into(),
        })
    });
    let told = refused.map(drop).unwrap_err().to_string();
    assert!(told.contains("injected"), "{told}");
    assert!(address.home().is_cancelled() && helper.home().is_cancelled());
    assert!(matches!(
        journal_of(address).emit(Forensic::Cancelled),
        Err(Unavailable::Failed(_))
    ));
}

#[test]
fn an_ended_exarchate_attaches_nothing_and_a_failed_one_says_why() {
    let (_dir, journal, root) = journaled("attach-after-end");
    let child = newborn(&root);
    let attach = || journal_of(child.address()).attach();
    root.address().exarchate().end(RootCause::Cancelled);
    assert!(matches!(attach(), Err(Unavailable::Ended)));
    drop(journal.fail(std::io::Error::other("injected")));
    assert!(matches!(attach(), Err(Unavailable::Failed(_))));
}

/// A `/new` of `first`'s: an agent that can be closed.
fn opened(first: &mut AgentMailbox, home: ScopeNode) -> AgentMailbox {
    let exarchate = first.address().exarchate().clone();
    let open = AgentCommand::New { name: None };
    let _ = first.address().act(UserAction::Command(open)).unwrap();
    let Next::Command { mut offered, .. } = first.next() else {
        panic!("expected a command")
    };
    let id = exarchate.allocate().unwrap();
    let reports_to = ReportsTo::Human { returns: false };
    let who = identity(id, "second", home, reports_to);
    let name = exarchate.hold_name(id, &who.name);
    let (second, commit) = offered
        .take_by(|owner, command| {
            owner.birth(
                (name, who),
                started("second"),
                BirthKind::New { command },
                "system".into(),
                Vec::new(),
                &SessionScope::default(),
            )
        })
        .unwrap()
        .expect("nothing stops the birth");
    exarchate.certify(commit.number()).unwrap();
    journal_of(second.address()).attach().unwrap();
    second
}

/// Ends a life above the given newborn.
type Act = fn(&mut AgentMailbox, &mut AgentLog, &AgentAddress);

/// The newborn is closed on the ending's line, which is certified before any
/// scope it ends is cancelled.
#[test]
fn a_newborn_is_closed_by_its_parents_close_clear_or_rebind() {
    let acts: [(&str, Act); 4] = [
        ("close", |root, _, _| {
            root.close(Cause::Ended, None).unwrap();
        }),
        ("dismiss", |root, _, child| {
            assert!(root.dismiss(child.id(), |_| row("dismiss")).unwrap());
        }),
        ("clear", |root, log, _| {
            let rewrite = AgentCommand::Clear;
            let _ = root.address().act(UserAction::Command(rewrite)).unwrap();
            let Next::Command { mut offered, .. } = root.next() else {
                panic!("expected a command")
            };
            let cleared = offered
                .take_by(|owner, command| owner.clear(command, log, &SessionScope::default()));
            assert!(cleared.unwrap().is_some());
        }),
        ("rebind", |root, log, _| {
            let _ = root.rebound("rebound".into(), log).unwrap();
        }),
    ];
    for (label, act) in acts {
        let (dir, journal, mut first) = journaled(label);
        let mut root = opened(&mut first, SessionScope::default().child());
        let own = journal_of(root.address());
        let birth = &commits(&own)[0];
        let mut log = AgentLog::born(own, &dir, &started("second"), birth, None);
        let mut child = newborn(&root);
        let below = newborn(&child);
        let [above, under] = [&child, &below].map(|of| of.address().clone());
        let closed = |of: &AgentAddress| journal_of(of).closed_at();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let watch = (above.clone(), seen.clone());
        let early = move || {
            let (above, seen) = watch;
            *seen.lock().unwrap() = Some((closed(&above), above.home().is_cancelled()));
            Ok(())
        };
        if label == "clear" {
            // The command is certified first, by a sync of its own.
            let again = journal.clone();
            journal.before_sync(move || {
                again.before_sync(early);
                Ok(())
            });
        } else {
            journal.before_sync(early);
        }
        act(&mut root, &mut log, &above);
        let line = closed(&above);
        assert!(line.is_some(), "{label}");
        assert_eq!(closed(&under), line, "{label} closes both on one line");
        let seen = seen.lock().unwrap().take();
        assert_eq!(seen, Some((line, false)), "{label} certifies, then cancels");
        for home in [above.home(), under.home()] {
            assert!(home.is_cancelled(), "{label}");
        }
        assert!(matches!(child.next(), Next::Ended), "{label}");
    }
}

#[test]
fn a_panic_before_a_newborn_finds_its_owner_cuts_the_root() {
    let (_dir, journal, mut root) = journaled("abandoned-birth");
    let address = root.address().clone();
    let mut born = None;
    let mut before = None;
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let newborn = helper_of(&root, "task", WAIT);
            born = Some(newborn.address().clone());
            before = Some(journal.exarchate().written().unwrap());
            panic!("before the newborn has its owner");
        }))
        .is_err()
    );
    let born = born.unwrap();
    assert!(!born.is_live());
    assert!(owes(&born), "its debt stays on disk");
    assert!(!address.is_live(), "no open agent is left unowned");
    assert!(address.home().is_cancelled());
    assert!(born.home().is_cancelled());
    assert!(matches!(root.next(), Next::Ended));
    assert_eq!(Some(journal.exarchate().written().unwrap()), before);
}
