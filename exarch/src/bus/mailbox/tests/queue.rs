use super::*;
use crate::bus::AgentLog;
use crate::bus::UserAction;
use crate::record::SeedKind;

#[test]
fn recall_preserves_peer_and_command_posts_in_order() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("one").unwrap();
    address.say("two").unwrap();
    let _peer = peer_message(&root, "peer");
    address.say("three").unwrap();
    address
        .act(UserAction::Command(Command::ContextRead(
            ContextRead::Resources,
        )))
        .unwrap();
    assert_eq!(address.queued(), ["one\ntwo", "three", "/resources"]);
    assert_eq!(address.recall().unwrap(), ["one\ntwo", "three"]);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\npeer\n[/EXARCH]"))
    );
    assert!(matches!(
        next_command(&mut root),
        Command::ContextRead(ContextRead::Resources)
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
        matches!(take(&mut child).0, (Post { sender: Sender::Agent { .. }, text }, _) if text == "first line\nsecond line")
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
        matches!(take(&mut root).0, (Post { sender: Sender::Seed(SeedKind::Prompt), text }, _) if text == "initial")
    );
}

#[test]
fn a_repair_fences_surface_delivery_without_withdrawing_human_input() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.post_surface(0, None, Vec::new());
    assert_eq!(depth(&root, Source::Surface), 1);
    let human = address.say("keep").unwrap();
    let (_, generation) = root.fence(rows("engine replacing")).unwrap().unwrap();
    assert_eq!(address.queued_posts(), [human]);
    address.post_surface(0, None, Vec::new());
    assert_eq!(address.queued_posts(), [human]);
    address.post_surface(generation, None, Vec::new());
    assert_eq!(depth(&root, Source::Surface), 1);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Human, text }, _) if text == "keep")
    );
    assert!(matches!(
        take(&mut root).0,
        (
            Post {
                sender: Sender::Surface,
                ..
            },
            None
        )
    ));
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
        .act(UserAction::Command(Command::ContextRewrite(
            ContextRewrite::Clear,
        )))
        .unwrap();
    address.post_surface(0, None, Vec::new());
    address.say("human").unwrap();
    address
        .act(UserAction::Command(Command::ContextRead(
            ContextRead::Resources,
        )))
        .unwrap();
    let Next::Command { mut offered, .. } = root.next() else {
        panic!("expected clear")
    };
    assert!(
        matches!(offered.front(), Some(OfferedItem::Command(id, Command::ContextRewrite(ContextRewrite::Clear))) if *id == clear)
    );
    let generation = offered
        .take_by(|owner, post| owner.clear(post, &mut log, &SessionScope::default()))
        .unwrap();
    assert_eq!(generation, Some(1));
    drop(offered);
    assert!(child_address.home().is_cancelled());
    assert_eq!(address.queued(), ["human", "/resources"]);
    assert_eq!(depth(&root, Source::Surface), 0);
}

#[test]
fn a_cancelled_exchange_does_not_take_steering() {
    let (_dir, mut root) = mailbox();
    let exchange = start(&mut root);
    let address = root.address().clone();
    address.post_surface(0, None, Vec::new());
    assert!(address.stop_current());
    assert!(root.drain().front().is_none());
    assert!(exchange.is_cancelled());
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

/// Excess unread output is dropped with one notice. Worker completions still arrive.
#[test]
fn unread_surfaces_are_bounded_but_never_an_ending() {
    use crate::record::{Forensic, Record, SideRow};
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};

    let (_dir, journal, mut root) = journaled("unread");
    let address = root.address().clone();
    let row = |text: String| -> Vec<SideRow> { vec![Forensic::SystemNote { text }.into()] };
    let small = || row("small".into());
    let done = DoneEvent {
        id: WorkerId(1),
        title: "build".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    };
    // With nothing unread, a delivery over the limit is kept whole.
    address.post_surface(0, None, row("x".repeat(64 << 20)));
    address.post_surface(0, None, small());
    address.post_surface(0, None, small());
    address.post_surface(0, Some(done.clone()), small());
    let long = DoneEvent {
        title: "t".repeat(1 << 20),
        ..done.clone()
    };
    address.post_surface(0, Some(long), small());

    let posts: Vec<_> = (0..depth(&root, Source::Surface))
        .map(|_| take(&mut root).0)
        .collect();
    let [
        _,
        (notice, None),
        (_, Some(PostDetail::Done(ended))),
        (long, _),
    ] = &posts[..]
    else {
        panic!(
            "the delivery, the notice and two endings, not {}",
            posts.len()
        );
    };
    assert!(long.text.len() < 8 << 10, "an ending's words are cut too");
    assert!(notice.text.contains("dropped"), "{}", notice.text);
    assert_eq!(*ended, done);
    let written = crate::bus::commits(&journal)
        .iter()
        .flat_map(|commit| commit.records().iter())
        .any(|row| {
            matches!(row.value(), Record::Forensic(Forensic::SystemNote { text }) if text == "small")
        });
    assert!(!written, "nothing past the limit is written");

    // Once read, it is bounded afresh.
    address.post_surface(0, None, small());
    assert_eq!(depth(&root, Source::Surface), 1);
}
