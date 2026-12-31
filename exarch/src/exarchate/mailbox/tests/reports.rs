use super::*;
use crate::failure::{AgentFailure, ExarchFailure};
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
        matches!(take(&mut parent).0, (Post { sender: Sender::Report { child }, .. }, Some(PostDetail::Ended(ViewEvent::SubagentDone { outcome: Status::Replied(()), .. }))) if child == address.id())
    );
}

#[test]
fn a_second_parent_post_remains_owed_after_the_first_reply() {
    let (_dir, mut parent) = mailbox();
    let mut helper = helper_of(&parent, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    post(&parent, &address, "follow up");
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(owes(&address));
    assert!(
        matches!(take(&mut helper).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with(" follow up"))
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
            Some(PostDetail::Ended(ViewEvent::SubagentDone {
                outcome: Status::Replied(()),
                ..
            }))
        )
    ));
    assert!(matches!(
        take(&mut parent).0,
        (
            Post {
                sender: Sender::Report { .. },
                ..
            },
            Some(PostDetail::Ended(ViewEvent::SubagentDone {
                outcome: Status::Stopped,
                ..
            }))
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
    post(&parent, &address, "second");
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
            Some(PostDetail::Ended(ViewEvent::SubagentDone {
                outcome: Status::Failed(Cause::Ended),
                ..
            }))
        )
    ));
}

#[test]
fn a_root_reply_requires_a_taken_seed_but_never_creates_helper_debt() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let written = || address.exarchate().written().unwrap().commit;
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
    let before = address.exarchate().written().unwrap();
    cut(parent.address());
    assert!(matches!(
        helper.deliver_report(Status::Stopped),
        Err(Unavailable::Ended)
    ));
    assert_eq!(address.exarchate().written().unwrap(), before);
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
    let last = |of: &AgentAddress| commits(&journal_of(of)).pop().unwrap();
    assert_eq!(last(parent.address()).number(), last(&address).number());
    let settlement = last(&address);
    let first = settlement.values()[0];
    assert!(matches!(first, Record::Control(Control::JobSettled { .. })));
}

#[test]
fn a_reply_is_refused_once_the_parent_asks_again_or_the_job_is_stopped() {
    let (_dir, parent) = mailbox();
    let mut helper = helper_of(&parent, "first", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    let reply = || helper.reply(FOValue::Unit, row("reply"));
    post(&parent, &address, "again");
    assert_eq!(reply(), Ok(()));
    assert_eq!(reply(), Err(ExarchFailure::Agent(AgentFailure::AskedAgain)));
    assert!(address.stop_current());
    assert_eq!(
        reply(),
        Err(ExarchFailure::Agent(AgentFailure::OverFirst(
            CancelCause::Interrupted
        )))
    );
}

impl AgentAddress {
    /// How many waits there are for its helpers.
    pub(crate) fn awaited(&self) -> usize {
        self.inspect(|view| view.live_agent.map_or(0, |live| live.awaited.len()))
            .unwrap()
    }
}

#[test]
fn a_worker_of_an_agent_that_returns_leaves_it_the_notice() {
    let (_dir, root) = mailbox();
    let mid = helper_of(&root, "task", WAIT);
    let mut helper = helper_of(&mid, "task", WAIT);
    let _ = drain(&mut helper);
    let (id, scope) = (helper.address().id(), SessionScope::default());
    helper.deliver_report(Status::Stopped).unwrap();
    let posts = mid.address().queued_posts().len();
    let worker = mid.address().worker(0);
    assert!(worker.settled(id, &scope).unwrap().unwrap().is_some());
    assert_eq!(mid.address().queued_posts().len(), posts);
    assert!(mid.settled(id, &scope).unwrap().unwrap().is_some());
    assert_eq!(mid.address().queued_posts().len(), posts - 1);
}

#[test]
fn a_cancelled_wait_leaves_the_notice_to_whoever_still_waits() {
    let (_dir, parent) = mailbox();
    let of = parent.address().clone();
    let mut helper = helper_of(&parent, "task", WAIT);
    let id = helper.address().id();
    let _task = take_with(&mut helper, FollowUp::Job);
    let change = super::folders::ask(&of); // the reply is taken from behind it
    let worker = of.worker(0);
    let (cut, stays) = (SessionScope::default().child(), SessionScope::default());
    let reply = || helper.deliver_report(Status::Replied(FOValue::Unit));
    std::thread::scope(|threads| {
        let first = threads.spawn(|| worker.settled(id, &cut));
        let second = threads.spawn(|| worker.settled(id, &stays));
        assert!(wait_until(|| of.awaited() == 2));
        cut.cancel(CancelCause::Interrupted);
        assert!(first.join().unwrap().unwrap().is_err());
        assert_eq!(of.awaited(), 1);
        reply().unwrap();
        assert!(second.join().unwrap().unwrap().unwrap().is_some());
    });
    assert_eq!(of.queued_posts(), [change]);
    // Nobody waits any more, so the agent is told.
    post(&parent, helper.address(), "more");
    assert!(worker.settled(id, &cut).unwrap().is_err());
    reply().unwrap();
    assert_eq!((of.awaited(), of.queued_posts().len()), (0, 2));
}

#[test]
fn a_reply_tells_the_parent_once_with_its_post_and_is_paid_without_a_board() {
    for (shut, long) in [(false, false), (true, false), (false, true)] {
        let (_dir, parent) = mailbox();
        let mut helper = helper_of(&parent, "task", WAIT);
        let _task = take_with(&mut helper, FollowUp::Job);
        if shut {
            parent.address().exarchate().board().shut();
        }
        let word = if long {
            "x".repeat((1 << 20) + 1)
        } else {
            "found".into()
        };
        for value in [FOValue::Unit, FOValue::String { value: word }] {
            helper.reply(value.clone(), row("reply")).unwrap();
            let paid = Status::Replied(value);
            assert!(
                (helper
                    .address()
                    .inspect(|view| view.report() == Some(&paid)))
                .unwrap()
            );
        }
        let told = parent.address().inspect(|view| {
            let posts = view.mail().pending().map(|(_, post)| post.text.clone());
            posts.collect::<Vec<_>>()
        });
        let told = told.unwrap();
        assert_eq!(told.len(), 2);
        assert_eq!(told[1].ends_with("> found"), !shut && !long);
        let noted = commits(&journal_of(helper.address())).iter().any(|line| {
            (line.values().iter()).any(|row| format!("{row:?}").contains("not on the board"))
        });
        assert_eq!(noted, shut || long);
    }
}

#[test]
fn what_comes_between_a_replys_post_and_its_line_may_leave_a_mere_post() {
    for (change, paid) in [
        ("stop", false),
        ("dismiss", false),
        ("ask", true),
        ("late", false),
    ] {
        let (_dir, parent) = mailbox();
        let mut helper = helper_of(&parent, "task", WAIT);
        let _task = take_with(&mut helper, FollowUp::Job);
        if change == "late" {
            helper.reply(FOValue::Unit, row("reply")).unwrap();
        }
        let before = parent.address().queued_posts().len();
        let answers = helper
            .may_reply(&helper.exarchate().lock().unwrap())
            .unwrap();
        match change {
            "stop" => assert!(helper.address().stop_current()),
            "dismiss" => assert!(parent.dismiss(helper.id(), |_| row("dismiss")).unwrap()),
            _ => drop(post(&parent, helper.address(), "again")),
        }
        let sent = helper.send_reply(answers, FOValue::Unit, row("reply"));
        assert_eq!(sent.is_ok(), paid, "{change}");
        assert_eq!(
            parent.address().queued_posts().len() - before,
            1,
            "{change}"
        );
    }
}
