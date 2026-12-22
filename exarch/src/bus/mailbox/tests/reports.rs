use super::*;
use crate::record::SeedKind;

#[test]
fn a_helper_pays_its_parent_in_the_same_line_and_syncs_once() {
    let (_dir, mut parent) = mailbox(Admission::Free);
    let actor = parent.address().clone();
    let mut helper = helper_of(&actor, "do the work", WAIT);
    let address = helper.address().clone();
    assert!(address.owes());
    assert!(
        matches!(take_with(&mut helper, Then::Job).0, (Post { sender: Sender::Agent { .. }, text }, _) if text == "do the work")
    );
    let syncs = address.0.journal.sync_count();
    address
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert_eq!(address.0.journal.sync_count(), syncs + 1);
    let status = address
        .inspect(|view| {
            view.status_at()
                .map(|(line, status)| (line, status.clone()))
        })
        .unwrap();
    let (line, status) = status.unwrap();
    assert_eq!(status, Status::Replied(FOValue::Unit));
    let parent_slices = commits(&actor.0.journal);
    let posted = parent_slices.last().unwrap();
    assert_eq!(posted.number(), line);
    assert_eq!(actor.queued_posts(), [PostId::of(posted)]);
    assert!(!address.owes());
    assert!(
        matches!(take(&mut parent).0, (Post { sender: Sender::Report { child }, .. }, Some(Extra::Ended { outcome: Status::Replied(FOValue::Unit), .. })) if child == address.id())
    );
}

#[test]
fn a_second_parent_post_remains_owed_after_the_first_reply() {
    let (_dir, mut parent) = mailbox(Admission::Free);
    let actor = parent.address().clone();
    let mut helper = helper_of(&actor, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, Then::Job);
    actor
        .message(&address, "follow up", |_| rows("message"))
        .unwrap();
    address
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(address.owes());
    assert!(
        matches!(take(&mut helper).0, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\nfollow up\n[/EXARCH]"))
    );
    address.deliver_report(Status::Stopped).unwrap();
    assert!(!address.owes());
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(Extra::Ended {
                outcome: Status::Replied(_),
                ..
            })
        )
    ));
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(Extra::Ended {
                outcome: Status::Stopped,
                ..
            })
        )
    ));
}

#[test]
fn one_report_answers_every_parent_post_taken_up() {
    let (_dir, parent) = mailbox(Admission::Free);
    let actor = parent.address();
    let mut helper = helper_of(actor, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, Then::Job);
    actor
        .message(&address, "second", |_| rows("message"))
        .unwrap();
    let _second = take(&mut helper);
    let sibling = helper_of(actor, "other", WAIT);
    address
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(!address.owes());
    assert_eq!(actor.queued_posts().len(), 1);
    address.close(Cause::Ended, None).unwrap();
    assert_eq!(actor.queued_posts().len(), 1, "nothing is owed");
    assert!(actor.is_live() && sibling.address().is_live());
}

#[test]
fn close_pays_a_taken_task_and_does_not_accept_an_extra_report() {
    let (_dir, mut parent) = mailbox(Admission::Free);
    let mut helper = helper_of(parent.address(), "owed", WAIT);
    let address = helper.address().clone();
    let _task = take(&mut helper);
    address.close(Cause::Ended, None).unwrap();
    assert!(matches!(
        address.deliver_report(Status::Stopped),
        Err(Unavailable::Ended)
    ));
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(Extra::Ended {
                outcome: Status::Failed(Cause::Ended),
                ..
            })
        )
    ));
}

#[test]
fn a_root_reply_requires_a_taken_seed_but_never_creates_helper_debt() {
    let (_dir, mut root) = mailbox(Admission::Free);
    let address = root.address().clone();
    let written = || address.0.journal.run().written().unwrap().commit;
    let before = written();
    address.deliver_report(Status::Stopped).unwrap();
    assert_eq!(written(), before);
    address
        .stage_for_test(SeedKind::Prompt, "answer me".into())
        .unwrap();
    assert!(matches!(
        take_with(&mut root, Then::Job).0,
        (
            Post {
                sender: Sender::Seed(SeedKind::Prompt),
                ..
            },
            _
        )
    ));
    assert!(!address.owes());
    address.deliver_report(Status::Stopped).unwrap();
    assert!(
        address
            .inspect(|view| matches!(view.report(), Some(Status::Stopped)))
            .unwrap()
    );
}

#[test]
fn a_cut_leaves_reply_debt_on_disk_without_a_fallback_report() {
    let (_dir, parent) = mailbox(Admission::Free);
    let mut helper = helper_of(parent.address(), "left unanswered", WAIT);
    let address = helper.address().clone();
    let _task = take(&mut helper);
    let before = address.0.journal.run().written().unwrap();
    cut(parent.address());
    assert!(matches!(
        address.deliver_report(Status::Stopped),
        Err(Unavailable::Ended)
    ));
    assert_eq!(address.0.journal.run().written().unwrap(), before);
    assert!(address.owes());
    assert_eq!(parent.address().queued_posts(), []);
}
