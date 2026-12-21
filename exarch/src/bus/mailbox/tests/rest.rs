use super::*;

#[test]
fn parking_certifies_the_dirty_local_prefix_but_not_a_clean_siblings_stream() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "park-prefix");
    let address = root.address().clone();
    let child = helper_of(&address, "sibling", WAIT);
    let local = journal
        .emit(Forensic::SystemNote {
            text: "last local row".into(),
        })
        .unwrap();
    let local_line = local.locus().seq().commit();
    let before = journal.sync_count();
    let worker = std::thread::spawn(move || matches!(next(&mut root, false), Next::Ended));
    assert!(wait_until(|| journal.is_synced()));
    assert_eq!(journal.sync_count(), before + 1);
    journal.assert_synced_through(local_line);
    let _ = child
        .address()
        .0
        .journal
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
    assert!(matches!(next(&mut root, false), Next::Rung));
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
    assert!(matches!(next(&mut root, false), Next::Ended));
    assert_eq!(journal.sync_count(), syncs + 1);
    assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
}
