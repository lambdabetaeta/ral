use super::*;
use crate::bus::AgentLog;
use crate::bus::UserAction;
use crate::record::{LocalTranscript, Transcript, Voice};

pub(super) fn owner_log(dir: &OwnDir, journal: &Recorder) -> AgentLog {
    let slices = commits(journal);
    AgentLog::born(journal.clone(), dir, &started("root"), &slices[0], None)
}
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn recall_during_steering_preparation_leaves_only_the_peers_line() {
    let (dir, journal, mut mailbox) = journaled("recall-lent-steering");
    let mut log = owner_log(&dir, &journal);
    let address = mailbox.address().clone();
    let exchange = start(&mut mailbox);
    log.append_user("start".into(), Voice::Human).unwrap();
    address.say("A").unwrap();
    let _peer1 = peer_message(&mailbox, "B");
    address.say("C").unwrap();
    let [a, b, c]: [_; 3] = address.queued_posts().try_into().unwrap();
    let before = commits(&journal).len();
    let syncs = journal.sync_count();

    let mut taken_items = mailbox.drain();
    let mut prepared = Vec::new();
    let steering = taken_items
        .take_steering(log.context_mut(), |unit| {
            let Unit::Input { posts, .. } = unit else {
                panic!("expected a steering input");
            };
            let (id, post) = &posts.first;
            prepared.push(*id);
            let voice = match post.sender {
                Sender::Human => Voice::Human,
                Sender::Agent { .. } => Voice::Peer,
                _ => panic!("expected human or peer steering"),
            };
            if *id == a {
                assert_eq!(address.recall().unwrap(), ["A", "C"]);
                assert_eq!(address.queued_posts(), [b]);
            }
            vec![
                LocalTranscript::Steering {
                    text: post.text.clone(),
                    voice,
                }
                .into(),
            ]
        })
        .unwrap()
        .expect("the peer still has a lent slot");
    assert_eq!(prepared, [a, b, c]);
    assert!(taken_items.front().is_none());
    assert!(!exchange.is_cancelled());
    assert_eq!(address.queued_posts(), [] as [PostId; 0]);
    assert_eq!(journal.sync_count() - syncs, 1);

    let lines = commits(&journal).split_off(before);
    let [withdrawal, taken] = lines.as_slice() else {
        panic!("expected exactly the recall and steering lines");
    };
    assert!(
        matches!(withdrawal.values().as_slice(), [Record::Control(Control::Asked { .. }),
        Record::Control(Control::Withdrawn { posts })] if posts.iter().copied().eq([a, c]))
    );
    assert_eq!(taken.number(), steering.number());
    assert!(
        matches!(taken.values().as_slice(), [Record::Control(Control::Taken { posts }),
        Record::Transcript(Transcript::Steering { text, voice: Voice::Peer })]
        if posts == &NonEmpty::one(b) && text.ends_with("]\nB\n[/EXARCH]"))
    );
    journal.assert_synced_through(withdrawal.number());
}

#[test]
fn stop_during_steering_preparation_returns_the_peer_input_without_taking_it() {
    let (dir, journal, mut mailbox) = journaled("stop-lent-steering");
    let mut log = owner_log(&dir, &journal);
    let address = mailbox.address().clone();
    let exchange = start(&mut mailbox);
    log.append_user("start".into(), Voice::Human).unwrap();
    let job = address.inspect(|view| view.mail().job()).unwrap().unwrap();
    let peer = peer_message(&mailbox, "peer");
    let pending = address.queued_posts();
    let before = commits(&journal).len();
    let syncs = journal.sync_count();

    let mut taken_items = mailbox.drain();
    let steering = taken_items
        .take_steering(log.context_mut(), |unit| {
            let Unit::Input { posts, .. } = unit else {
                panic!("expected a steering input");
            };
            let Sender::Agent { .. } = posts.first.1.sender else {
                panic!("expected peer steering");
            };
            assert_eq!(address.stop(job).unwrap(), Some(Vec::new()));
            assert_eq!(journal.sync_count(), syncs + 1, "a Stop certifies its act");
            vec![
                LocalTranscript::Steering {
                    text: posts.first.1.text.clone(),
                    voice: Voice::Peer,
                }
                .into(),
            ]
        })
        .unwrap();
    assert!(steering.is_none());
    assert!(taken_items.front().is_none());
    drop(taken_items);
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert_eq!(address.queued_posts(), pending);
    let lines = commits(&journal).split_off(before);
    let [stop] = lines.as_slice() else {
        panic!("a Stop with nothing to take back writes its act alone");
    };
    assert!(matches!(
        stop.values().as_slice(),
        [Record::Control(Control::Asked { .. })]
    ));
    assert_eq!(journal.sync_count(), syncs + 1);

    let (input, resumed) = take(&mut mailbox);
    assert!(
        matches!(input, (Post { sender: Sender::Agent { .. }, text }, _) if text.ends_with("]\npeer\n[/EXARCH]"))
    );
    assert!(!resumed.is_cancelled());
    peer.close(Cause::Ended, None).unwrap();
    drop(take(&mut mailbox));
    settled(&mut mailbox, true);
}

#[test]
fn dropping_or_unwinding_after_a_partial_take_restores_only_pending_payloads_in_place() {
    for unwind in [false, true] {
        let (_dir, journal, mut mailbox) = journaled("partial-hand");
        let address = mailbox.address().clone();
        let _exchange = start(&mut mailbox);
        address.say("taken").unwrap();
        let join = AgentId::new(8);
        address.queue_join(join);
        let command = address
            .act(UserAction::Command(Command::ContextRead(
                ContextRead::Context,
            )))
            .unwrap();
        address.say("withdrawn").unwrap();
        let _peer3 = peer_message(&mailbox, "keep");
        let rewrite = address
            .act(UserAction::Command(Command::ContextRewrite(
                ContextRewrite::Clear,
            )))
            .unwrap();
        let [taken, _, withdrawn, kept, _]: [_; 5] = address.queued_posts().try_into().unwrap();
        let before = commits(&journal).len();
        let syncs = journal.sync_count();
        assert!(matches!(mailbox.drain().front(), Some(Unit::Join(id)) if *id == join));

        let walked = catch_unwind(AssertUnwindSafe(|| {
            let mut taken_items = mailbox.drain();
            assert_eq!(taken_items.join().unwrap(), Some(join));
            let _taken = taken_items
                .take(FollowUp::Nothing, Vec::new(), None)
                .unwrap()
                .unwrap();
            assert_eq!(address.recall().unwrap(), ["withdrawn"]);
            assert!(!unwind, "unwind the partial hand");
        }));
        if unwind {
            let panic = walked.unwrap_err();
            assert_eq!(
                panic.downcast_ref::<&str>(),
                Some(&"unwind the partial hand")
            );
        } else {
            walked.unwrap();
        }
        assert_eq!(address.queued_posts(), [command, kept, rewrite]);
        assert_eq!(journal.sync_count() - syncs, 1);
        let lines = commits(&journal).split_off(before);
        let [take, recall] = lines.as_slice() else {
            panic!("dropping the hand must not write another line");
        };
        assert!(
            matches!(take.values().as_slice(), [Record::Control(Control::Taken { posts })]
            if posts == &NonEmpty::one(taken))
        );
        assert!(
            matches!(recall.values().as_slice(), [Record::Control(Control::Asked { .. }),
            Record::Control(Control::Withdrawn { posts })] if posts == &NonEmpty::one(withdrawn))
        );
        assert!(matches!(drain(&mut mailbox).as_slice(),
            [Taken::Command(Command::ContextRead(ContextRead::Context)),
             Taken::Input(Post { sender: Sender::Agent { .. }, text })] if text.ends_with("]\nkeep\n[/EXARCH]")));
    }
}
