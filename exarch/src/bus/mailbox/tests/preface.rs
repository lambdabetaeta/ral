use super::*;

#[test]
fn a_preface_heads_a_run_of_its_own_and_no_human_projection_shows_it() {
    let (_dir, mut mailbox) = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("first".into(), None).unwrap();
    address
        .steer("second".into(), Some("the folders changed".into()))
        .unwrap();
    address.steer("third".into(), None).unwrap();
    assert_eq!(address.queued(), ["first", "second\nthird"]);
    assert_eq!(depth(&mailbox, Source::User), 2);
    assert!(matches!(
        take(&mut mailbox).0,
        (Post { sender: Sender::Human { preface: None }, text }, _) if text == "first"
    ));
    assert!(matches!(
        take(&mut mailbox).0,
        (Post { sender: Sender::Human { preface: Some(preface) }, text }, _)
            if text == "second\nthird" && preface == "the folders changed"
    ));
}

#[test]
fn drain_never_coalesces_across_a_preface() {
    let (_dir, mut mailbox) = mailbox(Admission::Free);
    let _exchange = start(&mut mailbox);
    let address = mailbox.address();
    address.steer("a".into(), None).unwrap();
    address.steer("b".into(), Some("p".into())).unwrap();
    address.steer("c".into(), None).unwrap();
    assert!(matches!(
        drain(&mut mailbox).as_slice(),
        [
            Taken::Input(Post { sender: Sender::Human { preface: None }, text: a }),
            Taken::Input(Post { sender: Sender::Human { preface: Some(p) }, text: bc }),
        ] if a == "a" && bc == "b\nc" && p == "p"
    ));
}

#[test]
fn recall_takes_back_human_text_without_its_preface() {
    let (_dir, mailbox) = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("a".into(), None).unwrap();
    address.steer("b".into(), Some("p".into())).unwrap();
    assert_eq!(address.recall().unwrap(), ["a", "b"]);
    assert_eq!(address.queued(), Vec::<String>::new());
    assert!(address.inspect(|view| view.report().is_none()).unwrap());
}
