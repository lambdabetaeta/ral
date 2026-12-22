use super::*;
use crate::bus::AgentLog;
use crate::record::SeedKind;

#[test]
fn recall_preserves_peer_and_command_posts_in_order() {
    let mut root = mailbox(Admission::Free);
    let address = root.address().clone();
    address.steer("one".into(), None).unwrap();
    address.steer("two".into(), None).unwrap();
    let _peer = peer_message(&address, "peer");
    address.steer("three".into(), None).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    assert_eq!(address.queued(), ["one\ntwo", "three", "/resources"]);
    assert_eq!(address.recall().unwrap(), ["one\ntwo", "three"]);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\npeer\n[/EXARCH]"))
    );
    assert!(matches!(
        next_command(&mut root),
        Command::Read(Read::Resources)
    ));
}

#[test]
fn the_initial_task_is_not_a_human_prompt_and_cannot_be_recalled() {
    let parent = mailbox(Admission::Free);
    let mut child = helper_of(parent.address(), "first line\nsecond line", WAIT);
    assert_eq!(child.address().queued(), [] as [std::string::String; 0]);
    assert_eq!(
        child.address().recall().unwrap(),
        [] as [std::string::String; 0]
    );
    assert!(child.address().owes());
    assert!(
        matches!(take(&mut child).0, (Post { sender: Sender::Agent { .. }, text }, _) if text == "first line\nsecond line")
    );
}

#[test]
fn a_seed_occupies_its_own_slot_and_is_not_recallable() {
    let mut root = mailbox(Admission::Free);
    let address = root.address().clone();
    address
        .stage_for_test(SeedKind::Prompt, "initial".into())
        .unwrap();
    address.steer("manual".into(), None).unwrap();
    assert_eq!(depth(&root, Source::User), 2);
    assert_eq!(address.recall().unwrap(), ["manual"]);
    assert_eq!(depth(&root, Source::User), 1);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Seed(SeedKind::Prompt), text }, _) if text == "initial")
    );
}

#[test]
fn a_repair_fences_surface_delivery_without_withdrawing_human_input() {
    let mut root = mailbox(Admission::Free);
    let address = root.address().clone();
    address.post_surface(0, None, Vec::new());
    assert_eq!(depth(&root, Source::Surface), 1);
    let human = address.steer("keep".into(), None).unwrap();
    let (_, generation) = root.fence(rows("engine replacing")).unwrap().unwrap();
    assert_eq!(address.queued_posts(), [human]);
    address.post_surface(0, None, Vec::new());
    assert_eq!(address.queued_posts(), [human]);
    address.post_surface(generation, None, Vec::new());
    assert_eq!(depth(&root, Source::Surface), 1);
    assert!(
        matches!(take(&mut root).0, (Post { sender: Sender::Human { .. }, text }, _) if text == "keep")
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
    let (dir, journal, mut root) = journaled(Admission::Gated, "clear-cell");
    let address = root.address().clone();
    let mut log = AgentLog::born(
        journal.clone(),
        &dir,
        &started("root"),
        &commits(&journal)[0],
        None,
    );
    let child = helper_of(&address, "never taken", WAIT);
    let child_address = child.address().clone();
    address.post_surface(0, None, Vec::new());
    address.steer("human".into(), None).unwrap();
    let clear = address.command(Command::Rewrite(Rewrite::Clear)).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    let Next::Hand(hand) = next(&mut root, false) else {
        panic!("expected clear")
    };
    assert!(
        matches!(hand.front(), Some(Unit::Command(id, Command::Rewrite(Rewrite::Clear))) if *id == clear)
    );
    let generation = address.clear(clear, &mut log).unwrap();
    assert_eq!(generation, Some(1));
    drop(hand);
    assert!(child_address.home().is_cancelled());
    assert_eq!(address.queued(), ["human", "/resources"]);
    assert_eq!(depth(&root, Source::Surface), 0);
}

#[test]
fn a_cut_refuses_pending_work_and_releases_a_parked_owner() {
    let mut root = mailbox(Admission::Gated);
    let address = root.address().clone();
    address.steer("held".into(), None).unwrap();
    let worker = std::thread::spawn(move || matches!(next(&mut root, false), Next::Ended));
    cut(&address);
    assert!(worker.join().unwrap());
    assert!(matches!(
        address.steer("too late".into(), None),
        Err(Refused::Ended)
    ));
    assert!(!address.release());
}

#[test]
fn a_cancelled_exchange_does_not_take_steering() {
    let mut root = mailbox(Admission::Free);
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
