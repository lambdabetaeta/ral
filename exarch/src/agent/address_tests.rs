use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, drain_one, helper_of, post, test_agent};
use crate::exarchate::PostDetail;
use crate::record::{Cause, Control, Post, Record, Sender, SideRow, Status, ViewEvent};
use ral_core::process::SessionScope;

fn root(fleet: &Arc<Fleet>, name: &str) -> TestAgent {
    test_agent(fleet, name, None).unwrap()
}

fn family() -> (Arc<Fleet>, TestAgent, TestAgent) {
    let fleet = Fleet::for_test();
    let parent = root(&fleet, "parent");
    let helper = helper_of(&fleet, &parent.mailbox, "helper");
    (fleet, parent, helper)
}

#[test]
fn an_accepted_post_survives_its_authors_end() {
    let (fleet, parent, sender) = family();
    let mut receiver = root(&fleet, "receiver");
    post(&sender.mailbox, &receiver, "already said");
    fleet.exarchate.exit_root(parent.id(), Cause::Cancelled);
    assert!(!sender.is_live());
    assert!(
        matches!(drain_one(&mut receiver.mailbox), (Post { sender: Sender::Agent { from, .. }, text, .. }, _)
        if text.ends_with(" already said") && from == sender.id())
    );
}

#[test]
fn a_panic_while_dismissing_ends_the_exarchate_without_appending() {
    use crate::record::Unavailable;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (fleet, parent, helper) = family();
    let grandchild = helper_of(&fleet, &helper.mailbox, "grandchild");
    let sibling = helper_of(&fleet, &parent.mailbox, "sibling");
    let other = root(&fleet, "independent");
    let dir = fleet.launch.dir();
    let before = dir.read(crate::record::RECORD).unwrap();
    let emitter = fleet.exarchate.emitter(parent.id());
    let syncs = emitter.sync_count();
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        let row = |accepted: bool| -> SideRow {
            assert!(accepted);
            panic!("while dismissing");
        };
        (parent.mailbox).dismiss(helper.id(), row, &SessionScope::default())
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
    assert_eq!(emitter.sync_count(), syncs);
    assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
    assert!(other.say("unrelated work").is_err());
}

#[test]
fn orderly_helper_close_withdraws_unread_mail_and_pays_on_the_same_line() {
    let (fleet, mut parent, helper) = family();
    post(&parent.mailbox, &helper, "unread");
    helper.mailbox.close(Cause::Ended).unwrap();
    assert_eq!(helper.queued_posts(), []);
    let commits = crate::exarchate::commits(&fleet.exarchate.emitter(helper.id()));
    let last = commits.last().unwrap();
    let tail = last.values();
    assert!(matches!(
        tail.as_slice(),
        [
            Record::Control(Control::Status {
                status: Status::Failed(Cause::Ended)
            }),
            Record::Control(Control::SessionClosed)
        ]
    ));
    assert!(
        matches!(drain_one(&mut parent.mailbox), (Post { sender: Sender::Report { child }, .. }, Some(PostDetail::Ended(ViewEvent::SubagentDone { outcome: Status::Failed(Cause::Ended), .. }))) if child == helper.id())
    );
}
