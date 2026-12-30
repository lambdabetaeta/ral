use super::*;
use crate::failure::AgentFailure;
use crate::record::SeedKind;

#[test]
fn a_helper_pays_its_parent_in_the_same_line_and_syncs_once() {
    let (_dir, mut parent) = mailbox();
    let actor = parent.address().clone();
    let mut helper = helper_of(&parent, "do the work", WAIT);
    let address = helper.address().clone();
    assert!(owes(&address));
    assert!(
        matches!(take_with(&mut helper, FollowUp::Job).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text == "do the work")
    );
    let syncs = journal_of(&address).sync_count();
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert_eq!(journal_of(&address).sync_count(), syncs + 1);
    let status = address
        .inspect(|view| {
            view.status_at()
                .map(|(line, status)| (line, status.clone()))
        })
        .unwrap();
    let (line, status) = status.unwrap();
    assert_eq!(status, Status::Replied(FOValue::Unit));
    let parent_slices = commits(&journal_of(&actor));
    let posted = parent_slices.last().unwrap();
    assert_eq!(posted.number(), line);
    assert_eq!(actor.queued_posts(), [PostId::of(posted)]);
    assert!(!owes(&address));
    assert!(
        matches!(take(&mut parent).0, (Post { sender: Sender::Report { child }, .. }, Some(PostDetail::Ended { outcome: Status::Replied(FOValue::Unit), .. })) if child == address.id())
    );
}

#[test]
fn a_second_parent_post_remains_owed_after_the_first_reply() {
    let (_dir, mut parent) = mailbox();
    let mut helper = helper_of(&parent, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    parent
        .message(&address, "follow up", |_| row("message"))
        .unwrap();
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(owes(&address));
    assert!(
        matches!(take(&mut helper).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with("]\nfollow up\n[/EXARCH]"))
    );
    helper.deliver_report(Status::Stopped).unwrap();
    assert!(!owes(&address));
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(PostDetail::Ended {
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
            Some(PostDetail::Ended {
                outcome: Status::Stopped,
                ..
            })
        )
    ));
}

#[test]
fn one_report_answers_every_parent_post_taken_up() {
    let (_dir, parent) = mailbox();
    let actor = parent.address();
    let mut helper = helper_of(&parent, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    parent
        .message(&address, "second", |_| row("message"))
        .unwrap();
    let _second = take(&mut helper);
    let sibling = helper_of(&parent, "other", WAIT);
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(!owes(&address));
    assert_eq!(actor.queued_posts().len(), 1);
    helper.close(Cause::Ended, None).unwrap();
    assert_eq!(actor.queued_posts().len(), 1, "nothing is owed");
    assert!(actor.is_live() && sibling.address().is_live());
}

#[test]
fn close_pays_a_taken_task_and_does_not_accept_an_extra_report() {
    let (_dir, mut parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", WAIT);
    let _task = take(&mut helper);
    helper.close(Cause::Ended, None).unwrap();
    assert!(matches!(
        helper.deliver_report(Status::Stopped),
        Err(Unavailable::Ended)
    ));
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(PostDetail::Ended {
                outcome: Status::Failed(Cause::Ended),
                ..
            })
        )
    ));
}

#[test]
fn a_root_reply_requires_a_taken_seed_but_never_creates_helper_debt() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let written = || address.run().written().unwrap().commit;
    let before = written();
    root.deliver_report(Status::Stopped).unwrap();
    assert_eq!(written(), before);
    address
        .stage_for_test(SeedKind::Prompt, "answer me".into())
        .unwrap();
    assert!(matches!(
        take_with(&mut root, FollowUp::Job).0,
        (
            Post {
                sender: Sender::Seed(SeedKind::Prompt),
                ..
            },
            _
        )
    ));
    assert!(!owes(&address));
    root.deliver_report(Status::Stopped).unwrap();
    assert!(
        address
            .inspect(|view| matches!(view.report(), Some(Status::Stopped)))
            .unwrap()
    );
}

#[test]
fn a_cut_leaves_reply_debt_on_disk_without_a_fallback_report() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "left unanswered", WAIT);
    let address = helper.address().clone();
    let _task = take(&mut helper);
    let before = address.run().written().unwrap();
    cut(parent.address());
    assert!(matches!(
        helper.deliver_report(Status::Stopped),
        Err(Unavailable::Ended)
    ));
    assert_eq!(address.run().written().unwrap(), before);
    assert!(owes(&address));
    assert_eq!(parent.address().queued_posts(), []);
}

#[test]
fn a_stopped_helpers_settlement_and_report_are_one_line() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "owed", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    assert!(address.stop_current());
    settled(&mut helper, true);
    let line = commits(&journal_of(&address)).pop().unwrap();
    assert!(matches!(
        line.values().as_slice(),
        [
            Record::Control(Control::JobSettled { stopped: true, .. }),
            Record::Control(Control::Status {
                status: Status::Stopped
            }),
            ..
        ]
    ));
    let posted = commits(&journal_of(parent.address())).pop().unwrap();
    assert_eq!(posted.number(), line.number());
}

#[test]
fn a_reply_is_refused_once_the_parent_asks_again_or_the_job_is_stopped() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    let reply = || helper.reply(FOValue::Unit, row("reply")).unwrap();
    parent
        .message(&address, "again", |_| row("message"))
        .unwrap();
    assert_eq!(reply(), Ok(()));
    assert_eq!(reply(), Err(AgentFailure::AskedAgain));
    assert!(address.stop_current());
    assert_eq!(
        reply(),
        Err(AgentFailure::NotStarted(CancelCause::Interrupted))
    );
}
