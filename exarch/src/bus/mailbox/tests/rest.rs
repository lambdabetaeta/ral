use super::hands::owner_log;
use super::*;
use crate::record::{LocalTranscript, Voice};
use std::time::Instant;

#[test]
fn parking_certifies_the_dirty_local_prefix_but_not_a_clean_siblings_stream() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "park-prefix");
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
    let (_dir, journal, mut root) = journaled(Admission::Free, "dirty-immediate");
    let address = root.address().clone();
    let _ = journal
        .emit(Forensic::SystemNote {
            text: "dirty".into(),
        })
        .unwrap();
    let before = journal.sync_count();
    address.ring("ready".into(), ScheduleId::new(0));
    assert!(matches!(root.next(), Next::Rung));
    assert_eq!(journal.sync_count(), before);
}

#[test]
fn a_failed_park_sync_ends_without_another_line_or_retry() {
    let (dir, journal, mut root) = journaled(Admission::Free, "park-sync-failed");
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

/// An exchange of exarch's own needs the release and the free fleet that any
/// job does.
#[test]
fn a_rest_ends_by_itself_only_where_a_job_may_open() {
    let (dir, journal, mut root) = journaled(Admission::Gated, "rested");
    let mut log = owner_log(&dir, &journal);
    let mut open = |root: &AgentMailbox| {
        let notice = NonEmpty::one(LocalTranscript::UserPrompt {
            turn: log.context().next_id(),
            text: "table".into(),
            voice: Voice::Relay,
            preface: None,
        });
        root.open_own(notice, log.context_mut()).unwrap().is_some()
    };
    root.wake_at(Some(Instant::now()));
    assert!(!open(&root), "not released");
    assert!(root.address().release());
    assert!(matches!(root.next(), Next::Rested));
    assert!(open(&root));
    assert!(!open(&root), "a job is open");
}
