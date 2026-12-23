use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, drain_one, helper_of, test_agent};
use crate::bus::Extra;
use crate::record::{Cause, Control, Forensic, NonEmpty, Post, Record, Sender, Status};

fn root(fleet: &Arc<Fleet>, name: &str) -> TestAgent {
    test_agent(fleet, name, None).unwrap()
}

fn family() -> (Arc<Fleet>, TestAgent, TestAgent) {
    let fleet = Fleet::for_test();
    let parent = root(&fleet, "parent");
    let helper = helper_of(&fleet, &parent.mailbox, "helper");
    (fleet, parent, helper)
}

fn message(from: &AgentMailbox, to: &AgentAddress, text: &str) {
    from.message(to, text, |posted| {
        assert!(posted);
        NonEmpty::one(
            Forensic::SystemNote {
                text: "fixture message".into(),
            }
            .into(),
        )
    })
    .unwrap();
}

#[test]
fn an_accepted_message_survives_its_senders_end() {
    let (fleet, parent, sender) = family();
    let mut receiver = root(&fleet, "receiver");
    message(&sender.mailbox, &receiver, "already said");
    fleet.log.exit_root(parent.id(), Cause::Cancelled);
    assert!(!sender.is_live());
    assert!(
        matches!(drain_one(&mut receiver.mailbox), (Post { sender: Sender::Agent { from }, text }, _)
        if text.ends_with("]\nalready said\n[/EXARCH]") && from == sender.id())
    );
}

#[test]
fn a_panic_while_dismissing_ends_the_run_without_appending() {
    use crate::record::Unavailable;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (fleet, parent, helper) = family();
    let grandchild = helper_of(&fleet, &helper.mailbox, "grandchild");
    let sibling = helper_of(&fleet, &parent.mailbox, "sibling");
    let other = root(&fleet, "independent");
    let dir = fleet.launch.run_dir();
    let before = dir.read(crate::record::RECORD).unwrap();
    let seam = fleet.log.emitter(parent.id());
    let syncs = seam.sync_count();
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        parent.mailbox.dismiss(&helper, |accepted| {
            assert!(accepted);
            panic!("while dismissing");
        })
    }))
    .unwrap_err();
    assert_eq!(unwind.downcast_ref::<&str>(), Some(&"while dismissing"));
    for address in [&*parent, &*helper, &*grandchild, &*sibling, &*other] {
        assert!(matches!(
            address.inspect(|_| ()),
            Err(Unavailable::Failed(_))
        ));
        assert!(address.home().is_cancelled());
    }
    assert_eq!(seam.sync_count(), syncs);
    assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
    assert!(other.steer("unrelated work".into(), None).is_err());
}

#[test]
fn orderly_helper_close_withdraws_unread_mail_and_pays_on_the_same_line() {
    let (fleet, mut parent, helper) = family();
    message(&parent.mailbox, &helper, "unread");
    let pending = helper.queued_posts();
    helper.mailbox.close(Cause::Ended, None).unwrap();
    assert_eq!(helper.queued_posts(), []);
    let reader = fleet.log.emitter(helper.id()).reader();
    let commits = reader.since(None, 0, None).unwrap();
    let last = commits
        .filter_map(|commit| commit.unwrap().1)
        .last()
        .unwrap();
    let tail = last.values();
    assert!(matches!(tail.as_slice(),
        [Record::Control(Control::Status { status: Status::Failed(Cause::Ended) }),
         Record::Control(Control::Withdrawn { posts }),
         Record::Control(Control::SessionClosed)]
        if posts.iter().copied().collect::<Vec<_>>() == pending));
    assert!(
        matches!(drain_one(&mut parent.mailbox), (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Failed(Cause::Ended), .. })) if child == helper.id())
    );
}
