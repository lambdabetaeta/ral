use super::offered::owner_log;
use super::*;
use crate::record::{LocalTranscript, Voice};
use std::time::Instant;

#[test]
fn parking_certifies_the_dirty_local_prefix_but_not_a_clean_siblings_stream() {
    let (_dir, journal, mut root) = journaled("park-prefix");
    let address = root.address().clone();
    let child = helper_of(&root, "sibling", WAIT);
    let local = journal
        .emit(Forensic::SystemNote {
            text: "last local row".into(),
        })
        .unwrap();
    let local_line = local.locus().seq().commit();
    let before = journal.sync_count();
    let worker = std::thread::spawn(move || matches!(root.next(), Next::Ended));
    assert!(wait_until(|| journal.is_synced()));
    assert_eq!(journal.sync_count(), before + 1);
    journal.assert_synced_through(local_line);
    let _ = journal_of(child.address())
        .emit(Forensic::SystemNote {
            text: "only the sibling is dirty".into(),
        })
        .unwrap();
    assert!(journal.is_synced());
    cut(&address);
    assert!(worker.join().unwrap());
    assert_eq!(journal.sync_count(), before + 1);
}

#[test]
fn pending_immediate_work_does_not_pay_a_park_boundary() {
    let (_dir, journal, mut root) = journaled("dirty-immediate");
    let _ = journal
        .emit(Forensic::SystemNote {
            text: "dirty".into(),
        })
        .unwrap();
    let now = crate::schedule::Trigger::After(Duration::ZERO);
    let origin = crate::record::ScheduleOrigin::Agent;
    crate::agent::testkit::book(&root, &now, "wake".into(), "ready", origin).unwrap();
    let before = journal.sync_count();
    assert!(matches!(root.next(), Next::Take { .. }));
    assert_eq!(journal.sync_count(), before);
}

#[test]
fn a_failed_park_sync_ends_without_another_line_or_retry() {
    let (dir, journal, mut root) = journaled("park-sync-failed");
    let _ = journal
        .emit(Forensic::SystemNote {
            text: "dirty".into(),
        })
        .unwrap();
    let before = dir.read(crate::record::RECORD).unwrap();
    let syncs = journal.sync_count();
    journal.before_sync(|| Err(std::io::Error::other("injected park sync failure")));
    assert!(matches!(root.next(), Next::Ended));
    assert_eq!(journal.sync_count(), syncs + 1);
    assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
}

/// A worker's rows alone call for no sync, however many; a line before them still does.
#[test]
fn a_workers_rows_call_for_no_sync_of_their_own() {
    let (_dir, journal, root) = journaled("loose-rows");
    let address = root.address().clone();
    let worker = address.worker(0);
    let note = || Forensic::SystemNote { text: "x".into() }.into();
    let parked = || {
        address.park_for().expect("nothing to do");
        journal.sync_count()
    };
    let syncs = parked();
    for _ in 0..2 {
        worker.surfaced_row(note()).unwrap();
        assert_eq!(parked(), syncs);
    }
    worker.surfaced_row(note()).unwrap();
    journal
        .exarchate()
        .emitter(address.id())
        .emit_or_end(note());
    worker.surfaced_row(note()).unwrap();
    assert_eq!(parked(), syncs + 1);
}

/// An exchange of exarch's own needs what any job does.
#[test]
fn quiescence_ends_by_itself_only_where_a_job_may_open() {
    let (dir, journal, mut root) = journaled("quiesced");
    let mut log = owner_log(&dir, &journal);
    let mut open = |root: &AgentMailbox| {
        let notice = NonEmpty::one(LocalTranscript::UserPrompt {
            turn: log.context().next_id(),
            text: "table".into(),
            voice: Voice::Relay,
        });
        root.open_own(notice, log.context_mut()).unwrap().is_some()
    };
    root.quiesced_with(Some(Instant::now()), false);
    let bar = root.address().exarchate().bar(root.id());
    assert!(!open(&root), "barred");
    drop(bar);
    assert!(matches!(root.next(), Next::Wake));
    assert!(open(&root));
    assert!(!open(&root), "a job is open");
}

const LIMIT: Duration = Duration::from_millis(100);

#[test]
fn a_helpers_clock_stands_still_while_its_shell_runs_a_job() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LIMIT);
    drop(drain(&mut helper));
    let began = Instant::now();
    for _ in 0..2 {
        helper.quiesced_with(None, true);
        assert!(matches!(helper.next(), Next::Look));
    }
    assert!(began.elapsed() >= LIMIT * 2);
    helper.quiesced_with(None, false);
    assert!(matches!(helper.next(), Next::Ended));
}

#[test]
fn a_helpers_clock_stands_still_while_a_helper_of_its_own_works() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LIMIT);
    drop(drain(&mut helper));
    let mut below = helper_of(&helper, "errand", WAIT);
    drop(take_with(&mut below, FollowUp::Job));
    below
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    drop(drain(&mut helper));
    std::thread::sleep(LIMIT);
    assert_eq!(helper.address().park_for(), Some(Duration::MAX));
    let over = Instant::now();
    settled(&mut below, false);
    assert!(matches!(helper.next(), Next::Ended));
    assert!(over.elapsed() >= LIMIT);
}

/// Its booking, and then the wakeup until that is taken up.
#[test]
fn a_helper_stays_while_one_below_it_has_a_timer() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LIMIT);
    drop(drain(&mut helper));
    let mut errand = helper_of(&helper, "errand", WAIT);
    drop(take_with(&mut errand, FollowUp::Job));
    errand.deliver_report(Status::Stopped).unwrap();
    settled(&mut errand, false);
    drop(drain(&mut helper));
    let stays = || {
        std::thread::sleep(LIMIT);
        assert_eq!(helper.address().park_for(), Some(Duration::MAX));
    };
    let trigger = crate::schedule::Trigger::After(Duration::ZERO);
    let origin = crate::record::ScheduleOrigin::Agent;
    crate::agent::testkit::book(&errand, &trigger, "look".into(), "ci", origin).unwrap();
    stays();
    errand.fire_at(jiff::Timestamp::now()).unwrap();
    stays();
    drop(drain(&mut errand));
    assert!(matches!(helper.next(), Next::Ended));
}

/// And its limit counts from the listener's end.
#[test]
fn a_helper_stays_while_one_below_it_listens() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", LIMIT);
    drop(drain(&mut helper));
    let ear = listener_of(&helper);
    std::thread::sleep(LIMIT);
    assert_eq!(helper.address().park_for(), Some(Duration::MAX));
    let over = Instant::now();
    ear.close(Cause::Ended, None).unwrap();
    assert!(matches!(helper.next(), Next::Ended));
    assert!(over.elapsed() >= LIMIT);
}
