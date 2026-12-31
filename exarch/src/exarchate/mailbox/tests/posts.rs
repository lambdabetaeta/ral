use super::*;
use crate::failure::{BoardFailure, ExarchFailure};
use crate::record::Audience;

#[test]
fn posts_made_at_once_are_told_once_each_in_the_order_of_their_ids() {
    let (_dir, root) = mailbox();
    let peers = [(); 2].map(|()| helper_of(&root, "task", WAIT));
    std::thread::scope(|threads| {
        for peer in &peers {
            threads.spawn(|| {
                for _ in 0..10 {
                    post(peer, root.address(), "again");
                }
            });
        }
    });
    let ids = root.address().inspect(|view| {
        (view.mail().pending())
            .filter_map(|(_, post)| post.text.strip_prefix("[EXARCH // post "))
            .map(|rest| rest.split_once(',').unwrap().0.parse().unwrap())
            .collect::<Vec<u64>>()
    });
    assert_eq!(ids.unwrap(), Vec::from_iter(1..=20));
}

#[test]
fn an_author_closed_between_its_post_and_its_line_still_tells_whom_it_tags() {
    let (_dir, root) = mailbox();
    let author = helper_of(&root, "task", WAIT);
    let said = said(Audience::Private, "@root bye".into());
    let mentions = [("root".into(), root.id())].into();
    author
        .publish(said, mentions, [].into(), None, |guard, posting| {
            let _ = guard.write_close(author.address(), Cause::Ended, None)?;
            author.tell(guard, posting)
        })
        .unwrap();
    let line = commits(&journal_of(root.address())).pop().unwrap();
    assert!(matches!(
        line.values().as_slice(),
        [Record::Control(Control::Posted(post))] if post.text.ends_with("> @root bye")
    ));
}

#[test]
fn whom_a_post_may_tag_and_who_may_post() {
    let (_dir, root) = mailbox();
    let peer = helper_of(&root, "task", WAIT);
    let born = unattached(&root, "task", WAIT);
    let refused = peer.post(said(Audience::Public, format!("@{} hi", born.name())), true);
    assert!(matches!(
        refused,
        Err(ExarchFailure::Board(BoardFailure::NotTaggable { .. }))
    ));
    let worker = root.address().worker(0);
    let posts = || (worker.post(said(Audience::Public, "#note".into()), false)).is_ok();
    assert!(posts());
    let _ = root.fence(rows("clear")).unwrap();
    assert!(!posts());
}

#[test]
fn only_a_private_post_of_the_parent_is_owed_a_reply() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", WAIT);
    let address = helper.address().clone();
    let _task = take_with(&mut helper, FollowUp::Job);
    helper.deliver_report(Status::Stopped).unwrap();
    let text = format!("@{} more", address.name());
    for (audience, owed) in [(Audience::Public, false), (Audience::Private, true)] {
        let _ = root.post(said(audience, text.clone()), true).unwrap();
        assert_eq!(owes(&address), owed, "{audience}");
    }
}

#[test]
fn a_post_answers_the_request_that_its_authors_own_turn_had_taken() {
    let (_dir, root) = mailbox();
    let mut helper = helper_of(&root, "task", WAIT);
    let answers = |from: &Actor, turn| {
        let said = said(Audience::Public, "@root x".into());
        from.post(said, turn).unwrap().answers
    };
    assert_eq!(answers(&helper, true), None, "the request waits unread");
    let task = take_with(&mut helper, FollowUp::Job);
    assert!(matches!(answers(&helper, true), Some((_, None))), "a birth");
    assert_eq!(answers(&helper, false), None);
    helper.deliver_report(Status::Stopped).unwrap();
    let more = format!("@{} more", helper.address().name());
    let asked = root.post(said(Audience::Private, more), true).unwrap();
    drop(task);
    let _task = take_with(&mut helper, FollowUp::Job);
    assert_eq!(answers(&helper, true).unwrap().1, Some(asked.id));
}
