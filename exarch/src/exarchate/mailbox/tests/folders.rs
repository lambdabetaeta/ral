use super::*;
use crate::exarchate::UserAction;
use crate::record::{AgentCommand, FolderChange, Survivors};

pub(super) fn ask(address: &AgentAddress) -> PostId {
    let change = FolderChange::Withdraw {
        folder: 0,
        survivors: Survivors::Spare,
    };
    address
        .act(UserAction::Command(AgentCommand::Folder(change)))
        .unwrap()
}

/// Wait for `mailbox`'s next unit on a thread, and return once that has parked.
fn parked<T: Send + 'static>(
    mut mailbox: AgentMailbox,
    take: impl FnOnce(&mut AgentMailbox) -> T + Send + 'static,
) -> std::thread::JoinHandle<(AgentMailbox, T)> {
    let exarchate = mailbox.address().exarchate().clone();
    let before = exarchate.waits();
    let waiting = std::thread::spawn(move || {
        let unit = take(&mut mailbox);
        (mailbox, unit)
    });
    assert!(wait_until(|| exarchate.waits() > before));
    waiting
}

#[test]
fn a_change_waits_for_the_open_job_without_keeping_it_open() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let exchange = start(&mut root);
    let change = ask(&address);
    address.say("behind").unwrap();
    assert!(drain(&mut root).is_empty());
    drop(exchange);
    settled(&mut root, false);
    assert_eq!(address.queued_posts()[0], change);
    assert!(matches!(next_command(&mut root), AgentCommand::Folder(_)));
    assert_eq!(take(&mut root).0.0.text, "behind");
}

#[test]
fn a_change_waits_until_every_other_agent_rests() {
    let (_dir, root) = mailbox();
    let address = root.address().clone();
    let mut helper = helper_of(&root, "task", WAIT);
    let (_, exchange) = take_with(&mut helper, FollowUp::Job);
    let change = ask(&address);
    let waiting = parked(root, next_command);
    assert_eq!(address.queued_posts(), [change]);
    drop(exchange);
    settled(&mut helper, false);
    let (_root, command) = waiting.join().unwrap();
    assert!(matches!(command, AgentCommand::Folder(_)));
}

/// It would else keep the wakeups out that hold the job open.
#[test]
fn a_helpers_change_does_not_wait_to_be_refused() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", WAIT);
    let (_, exchange) = take_with(&mut helper, FollowUp::Job);
    ask(helper.address());
    drop(exchange);
    assert!(matches!(next_command(&mut helper), AgentCommand::Folder(_)));
}

#[test]
fn a_change_in_hand_bars_everybody_until_its_owner_asks_for_more() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let helper = helper_of(&root, "task", WAIT);
    let helped = helper.address().clone();
    let pending = helped.queued_posts();
    ask(&address);
    assert!(matches!(next_command(&mut root), AgentCommand::Folder(_)));
    let waiting = parked(helper, |helper| take(helper).0.0.sender);
    assert_eq!(helped.queued_posts(), pending);
    address.say("after").unwrap();
    assert_eq!(take(&mut root).0.0.text, "after");
    let (_helper, sender) = waiting.join().unwrap();
    assert!(matches!(sender, Sender::Agent { .. }));
}

// `View::has_input` as a path is not general over the view's borrow.
#[allow(clippy::redundant_closure_for_method_calls)]
#[test]
fn a_listeners_event_is_input_that_waits_and_nothing_is_unread_once_it_is_cut() {
    let (_dir, root) = mailbox();
    let listener = listener_of(&root);
    let ear = listener.address().clone();
    ear.hear("event".into(), Some("c1".into())).unwrap();
    assert!(ear.inspect(|view| view.has_input()).unwrap());
    assert_eq!(ear.unread(), Some(true));
    cut(&ear);
    assert_eq!(ear.unread(), None);
}

#[test]
fn a_listener_hears_during_a_change_takes_it_after_and_stays() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let listener = listener_of(&root);
    let ear = listener.address().clone();
    ask(&address);
    assert!(matches!(next_command(&mut root), AgentCommand::Folder(_)));
    ear.hear("event".into(), Some("c1".into())).unwrap();
    let before = ear.exarchate().waits();
    let waiting = parked(listener, |listener| take(listener).0.0.sender);
    assert!(ear.exarchate().waits() > before && ear.queued_posts().len() == 1);
    address.say("after").unwrap();
    drop(take(&mut root));
    let (_listener, sender) = waiting.join().unwrap();
    assert!(matches!(sender, Sender::Server) && ear.is_live());
}

#[test]
fn a_cut_during_barred_park_certification_refuses_the_first_lend() {
    let (_dir, journal, mut root) = journaled("seal-barred-park");
    let address = root.address().clone();
    let exarchate = address.exarchate().clone();
    let bar = exarchate.bar(address.id());
    let post = address.say("not offered").unwrap();
    let dirty = journal.commit(rows("dirty before park")).unwrap().number();
    let cutting = address.clone();
    journal.before_sync(move || {
        cutting
            .inspect(|view| {
                let live = view.live_agent.expect("the owner is parked");
                assert!(!live.offered_posts.contains(&post));
            })
            .unwrap();
        cut(&cutting);
        drop(bar);
        Ok(())
    });
    let watchdog = address.clone();
    let _timeout = ral_core::process::Deadlines::start()
        .expect("deadlines")
        .arm(WAIT, move || cut(&watchdog));
    let boundaries = journal.sync_count();
    assert!(matches!(root.next(), Next::Ended));
    assert_eq!(address.queued_posts(), [post]);
    assert_eq!(journal.exarchate().written().unwrap().commit, dirty);
    journal.assert_synced_through(dirty);
    assert_eq!(journal.sync_count(), boundaries + 1);
}

#[test]
fn a_job_hears_the_report_that_it_is_owed_before_a_change_that_waits() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    let exchange = start(&mut root);
    let mut helper = helper_of(&root, "task", WAIT);
    let (_, helping) = take_with(&mut helper, FollowUp::Job);
    drop(exchange);
    let change = ask(&address);
    let done = crate::record::Status::Replied(ral_core::data::FOValue::Unit);
    helper.deliver_report(done).unwrap();
    drop(helping);
    settled(&mut helper, false);
    address.say("behind").unwrap();
    let (read, exchange) = take(&mut root);
    assert!(matches!(read.0.sender, Sender::Report { .. }));
    drop(exchange);
    settled(&mut root, false);
    assert_eq!(address.queued_posts()[0], change);
    assert!(matches!(next_command(&mut root), AgentCommand::Folder(_)));
}
