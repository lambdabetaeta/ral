use super::*;
use crate::exarchate::AgentLog;
use crate::exarchate::UserAction;
use crate::record::AgentCommand;
use crate::record::SeedKind;

#[test]
fn recall_preserves_peer_and_command_posts_in_order() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("one").unwrap();
    address.say("two").unwrap();
    let _peer = peer_post(&root, "peer");
    address.say("three").unwrap();
    address
        .act(UserAction::Command(AgentCommand::Status { window: None }))
        .unwrap();
    assert_eq!(address.queued(), ["one\ntwo", "three", "/status"]);
    assert_eq!(address.recall().unwrap(), ["one\ntwo", "three"]);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text.ends_with(" peer"))
    );
    assert!(matches!(
        next_command(&mut root),
        AgentCommand::Status { .. }
    ));
}

#[test]
fn the_initial_task_is_not_a_human_prompt_and_cannot_be_recalled() {
    let (_dir, parent) = mailbox();
    let mut child = helper_of(&parent, "first line\nsecond line", WAIT);
    assert_eq!(child.address().queued(), [] as [std::string::String; 0]);
    assert_eq!(
        child.address().recall().unwrap(),
        [] as [std::string::String; 0]
    );
    assert!(owes(child.address()));
    assert!(
        matches!(take(&mut child).0, (Post { sender: Sender::Agent { .. }, text, .. }, _) if text == "first line\nsecond line")
    );
}

#[test]
fn a_seed_occupies_its_own_slot_and_is_not_recallable() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address
        .stage_for_test(SeedKind::Prompt, "initial".into())
        .unwrap();
    address.say("manual").unwrap();
    assert_eq!(depth(&root, Source::User), 2);
    assert_eq!(address.recall().unwrap(), ["manual"]);
    assert_eq!(depth(&root, Source::User), 1);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Seed(SeedKind::Prompt), text, .. }, _) if text == "initial")
    );
}

#[test]
fn a_clear_closes_descendants_and_preserves_human_input_and_later_commands() {
    let (dir, journal, mut root) = journaled("clear-cell");
    let address = root.address().clone();
    let mut log = AgentLog::born(
        journal.clone(),
        &dir,
        &started("root"),
        &commits(&journal)[0],
        None,
    );
    let child = helper_of(&root, "never taken", WAIT);
    let child_address = child.address().clone();
    let clear = address
        .act(UserAction::Command(AgentCommand::Clear))
        .unwrap();
    address.post_note();
    address.say("human").unwrap();
    address
        .act(UserAction::Command(AgentCommand::Status { window: None }))
        .unwrap();
    let Next::Command { mut offered, .. } = root.next() else {
        panic!("expected clear")
    };
    assert!(
        matches!(offered.front(), Some(OfferedItem::Command(id, AgentCommand::Clear)) if *id == clear)
    );
    let generation = offered
        .take_by(|owner, post| owner.clear(post, &mut log, &SessionScope::default()))
        .unwrap();
    assert_eq!(generation, Some(1));
    drop(offered);
    assert!(child_address.home().is_cancelled());
    assert_eq!(address.queued(), ["human", "/status"]);
    assert_eq!(depth(&root, Source::Surface), 0);
}

#[test]
fn a_cancelled_exchange_does_not_take_steering() {
    let (_dir, mut root) = mailbox();
    let exchange = start(&mut root);
    let address = root.address().clone();
    address.post_note();
    assert!(address.stop_current());
    assert!(root.drain().unwrap().front().is_none());
    assert!(exchange.is_cancelled());
    settled(&mut root, true);
    assert!(matches!(
        take(&mut root).0,
        (
            Post {
                sender: Sender::Surface,
                ..
            },
            _
        )
    ));
}

/// Unread endings are bounded: past the limit each is cut short, and none is lost.
#[test]
fn unread_endings_are_cut_but_never_dropped() {
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};

    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let done = DoneEvent {
        id: WorkerId(1),
        title: "build".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    };
    let titled = |bytes: usize| DoneEvent {
        title: "t".repeat(bytes),
        ..done.clone()
    };
    // With nothing unread, an ending over the limit is kept whole.
    address
        .worker(0)
        .post_ending(titled(crate::exarchate::mailbox::ops::UNREAD_SURFACE));
    address.worker(0).post_ending(titled(1 << 20));
    address.worker(0).post_ending(done.clone());

    let posts: Vec<_> = (0..depth(&root, Source::Surface))
        .map(|_| take(&mut root).0)
        .collect();
    let [
        (whole, _),
        (notice, None),
        (long, _),
        (_, Some(PostDetail::Done(ended))),
    ] = &posts[..]
    else {
        panic!("the notice and three endings, not {}", posts.len());
    };
    assert!(whole.text.len() > crate::exarchate::mailbox::ops::UNREAD_SURFACE);
    assert!(notice.text.contains("cut short"), "{}", notice.text);
    assert!(long.text.len() < 8 << 10, "an ending's words are cut");
    assert_eq!(*ended, done);

    // Once read, they are bounded afresh.
    address.worker(0).post_ending(titled(1 << 20));
    let (post, _) = take(&mut root).0;
    assert!(post.text.len() > 1 << 20);
}
