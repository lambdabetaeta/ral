use super::*;
use crate::record::Transcript;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn recall_during_steering_preparation_leaves_only_the_peers_line() {
    let dir = OwnDir::for_test("recall-lent-steering").unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
    let address = mailbox.address();
    let exchange = start(&mut mailbox);
    address.steer("A".into(), None).unwrap();
    address.post(message("B", false)).unwrap();
    address.steer("C".into(), None).unwrap();
    let [a, b, c]: [_; 3] = address.queued_posts().try_into().unwrap();
    let before = commits(&journal).count();
    let syncs = journal.sync_count();

    let mut hand = mailbox.drain();
    let mut prepared = Vec::new();
    let steering = hand
        .take_steering(|unit| {
            let Unit::Input(inputs) = unit else {
                panic!("expected a steering input");
            };
            let (id, input) = &inputs.first;
            prepared.push(*id);
            let (text, voice) = match input {
                Input::Human { text, .. } => (text, Voice::Human),
                Input::Message(peer) => (&peer.text, Voice::Peer),
                _ => panic!("expected human or peer steering"),
            };
            if *id == a {
                assert_eq!(address.recall().unwrap(), ["A", "C"]);
                assert_eq!(address.queued_posts(), [b]);
            }
            vec![
                Transcript::Steering {
                    text: text.clone(),
                    voice,
                    preface: None,
                }
                .into(),
            ]
        })
        .unwrap()
        .expect("the peer still has a lent slot");
    assert_eq!(prepared, [a, b, c]);
    assert!(hand.front().is_none());
    assert!(!exchange.is_cancelled());
    assert_eq!(address.queued_posts(), [] as [PostId; 0]);
    assert_eq!(journal.sync_count() - syncs, 1);

    let lines: Vec<_> = commits(&journal).skip(before).collect();
    let [withdrawal, taken] = lines.as_slice() else {
        panic!("expected exactly the recall and steering lines");
    };
    assert!(
        matches!(values(withdrawal).as_slice(), [Record::Control(Control::Withdrawn { posts })]
        if posts.iter().copied().eq([a, c]))
    );
    assert_eq!(taken.number(), steering.number());
    assert!(
        matches!(values(taken).as_slice(), [Record::Control(Control::Taken { posts }),
        Record::Transcript(Transcript::Steering { text, voice: Voice::Peer, preface: None })]
        if posts == &NonEmpty::one(b) && text == "B")
    );
    journal.assert_synced_through(withdrawal.number());
}

#[test]
fn stop_during_steering_preparation_returns_the_peer_input_without_taking_it() {
    let dir = OwnDir::for_test("stop-lent-steering").unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
    let address = mailbox.address();
    let exchange = start(&mut mailbox);
    let job = address.status().unwrap().job.unwrap();
    address.post(message("peer", false)).unwrap();
    let pending = address.queued_posts();
    let before = commits(&journal).count();
    let syncs = journal.sync_count();

    let mut hand = mailbox.drain();
    let steering = hand
        .take_steering(|unit| {
            let Unit::Input(inputs) = unit else {
                panic!("expected a steering input");
            };
            let Input::Message(peer) = &inputs.first.1 else {
                panic!("expected peer steering");
            };
            assert_eq!(address.stop(job).unwrap(), Some(Vec::new()));
            assert_eq!(journal.sync_count() - syncs, 1, "Stop syncs once");
            vec![
                Transcript::Steering {
                    text: peer.text.clone(),
                    voice: Voice::Peer,
                    preface: None,
                }
                .into(),
            ]
        })
        .unwrap();
    assert!(steering.is_none());
    assert!(hand.front().is_none());
    drop(hand);
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert_eq!(address.queued_posts(), pending);
    assert_eq!(commits(&journal).count(), before);
    assert_eq!(journal.sync_count() - syncs, 1, "only Stop syncs");

    let (input, resumed) = take(&mut mailbox);
    assert!(matches!(input, Input::Message(peer) if peer.text == "peer"));
    assert!(!resumed.is_cancelled());
    settled(&mut mailbox, true);
}

#[test]
fn dropping_or_unwinding_a_partial_hand_restores_only_pending_payloads_in_place() {
    for unwind in [false, true] {
        let dir = OwnDir::for_test("partial-hand").unwrap();
        let journal = Recorder::create(&dir).unwrap();
        let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
        let address = mailbox.address();
        let _exchange = start(&mut mailbox);
        address.steer("taken".into(), None).unwrap();
        let join = AgentId::new(8);
        address.queue_join(join);
        let command = address.command(Command::Read(Read::Context)).unwrap();
        address.steer("withdrawn".into(), None).unwrap();
        address.post(message("keep", false)).unwrap();
        let rewrite = address.command(Command::Rewrite(Rewrite::Clear)).unwrap();
        let [taken, _, withdrawn, kept, _]: [_; 5] = address.queued_posts().try_into().unwrap();
        let before = commits(&journal).count();
        let syncs = journal.sync_count();

        let walked = catch_unwind(AssertUnwindSafe(|| {
            let mut hand = mailbox.drain();
            let _taken = hand.take(Then::Nothing, Vec::new()).unwrap().unwrap();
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
        let lines: Vec<_> = commits(&journal).skip(before).collect();
        let [take, recall] = lines.as_slice() else {
            panic!("dropping the hand must not write another line");
        };
        assert!(
            matches!(values(take).as_slice(), [Record::Control(Control::Taken { posts })]
            if posts == &NonEmpty::one(taken))
        );
        assert!(
            matches!(values(recall).as_slice(), [Record::Control(Control::Withdrawn { posts })]
            if posts == &NonEmpty::one(withdrawn))
        );
        assert!(matches!(drain(&mut mailbox).as_slice(),
            [Taken::Join(id), Taken::Command(Command::Read(Read::Context)),
             Taken::Input(Input::Message(peer))] if *id == join && peer.text == "keep"));
    }
}
