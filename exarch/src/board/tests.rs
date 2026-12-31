use super::*;
use crate::record::Audience;
use crate::record::posting::draft;
use ral_core::data::FOValue;

fn post(board: &Board, new: Posting) -> Result<u64, BoardFailure> {
    board.post(new, |made| made.id.0)
}

fn ids(posts: Result<Vec<Posting>, BoardFailure>) -> Vec<u64> {
    posts.unwrap().iter().map(|post| post.id.0).collect()
}

fn all(board: &Board) -> Vec<u64> {
    ids(board.read(&Posts::All, &Page::Before(None)))
}

/// Run `sql` on the board's own connection.
fn run(board: &Board, sql: &str) {
    let db = board.db.lock_ignore_poison();
    db.as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

#[test]
fn a_private_post_is_in_every_view_of_whom_it_names_and_in_no_other() {
    let dir = OwnDir::for_test("board").unwrap();
    let board = Board::new(dir.clone());
    post(&board, draft(Audience::Public, "#parser")).unwrap();
    let mut private = draft(Audience::Private, "#parser");
    private.mentions = [("b".into(), AgentId::new(2))].into();
    private.answers = Some((PostId::at(7), Some(PostingId(1))));
    post(&board, private).unwrap();
    let mut born = draft(Audience::Public, "of a birth");
    born.answers = Some((PostId::at(8), None));
    post(&board, born).unwrap();
    let topics = [
        Topic::Of(Of::All),
        Topic::Id(PostingId(2)),
        Topic::Of(Of::Mentions),
        Topic::Of(Of::Tag("#Parser".into())),
        Topic::Answers(PostId::at(7)),
    ];
    // Agent 3 is a later namesake of agent 2.
    let readers: [(u64, [&[u64]; 5]); 3] = [
        (1, [&[3, 2, 1], &[2], &[], &[2, 1], &[2]]),
        (2, [&[3, 2, 1], &[2], &[2], &[2, 1], &[]]),
        (3, [&[3, 1], &[], &[], &[1], &[]]),
    ];
    for (reader, seen) in readers {
        let found = topics
            .each_ref()
            .map(|topic| ids(board.find(AgentId::new(reader), topic, None)));
        assert_eq!(found, seen, "{reader}");
    }
    let thread = |id| Posts::Thread(PostingId(id));
    for (of, seen) in [
        (Posts::All, &[3, 2, 1][..]),
        (Posts::Tag("parser".into()), &[2, 1]),
        (Posts::By(AgentId::new(1)), &[3, 2, 1]),
        (thread(1), &[2, 1]),
        (thread(2), &[2, 1]),
        (thread(3), &[3]),
    ] {
        assert_eq!(ids(board.read(&of, &Page::Before(None))), seen, "{of:?}");
    }
}

#[test]
fn pages_go_back_as_posts_arrive_and_an_id_is_never_below_the_one_given() {
    let dir = OwnDir::for_test("board").unwrap();
    let board = Board::new(dir.clone());
    let more = || post(&board, draft(Audience::Public, "x")).unwrap();
    for _ in 0..45 {
        more();
    }
    let after = |id| ids(board.read(&Posts::All, &Page::After(PostingId(id))));
    assert_eq!(after(3), Vec::from_iter(4..=23));
    let mut before = None;
    for (high, low) in [(45, 26), (25, 6), (5, 1)] {
        let page = ids(board.read(&Posts::All, &Page::Before(before)));
        assert_eq!(page, Vec::from_iter((low..=high).rev()));
        before = Some(PostingId(low));
        more();
    }
    assert_eq!(ids(board.read(&Posts::All, &Page::Before(before))), [0; 0]);
    assert_eq!(ids(board.since(PostingId(46))), [47, 48]);
    for (least, id) in [(60, 60), (0, 61), (5, 62)] {
        let mut new = draft(Audience::Public, "x");
        new.id = PostingId(least);
        assert_eq!(post(&board, new), Ok(id));
    }
}

#[test]
fn the_first_post_makes_the_file_and_the_largest_can_be_read() {
    let dir = OwnDir::for_test("board").unwrap();
    let board = Board::new(dir.clone());
    let value = FOValue::String { value: "v".into() };
    let largest = |over| {
        let mut new = draft(
            Audience::Public,
            &"x".repeat(LARGEST - serialize_structural(&value, JsonFormat::Compact).len() + over),
        );
        new.value = Some(value.clone());
        new
    };
    assert_eq!(all(&board), [0; 0]);
    assert!(matches!(
        post(&board, largest(1)),
        Err(BoardFailure::TooLong)
    ));
    assert!(dir.try_stat(BOARD).unwrap().is_none());

    drop(dir.append(BOARD).unwrap());
    assert_eq!(all(&board), [0; 0]);
    post(&board, largest(0)).unwrap();
    let read = board.read(&Posts::All, &Page::Before(None)).unwrap();
    assert_eq!(read[0].value, Some(value.clone()));
}

#[test]
fn a_reader_holds_up_no_post_and_only_a_failed_commit_shuts_the_board() {
    let dir = OwnDir::for_test("board").unwrap();
    let board = Board::new(dir.clone());
    let new = |text| post(&board, draft(Audience::Public, text));
    new("one").unwrap();

    run(
        &board,
        "CREATE TRIGGER no BEFORE INSERT ON post BEGIN SELECT RAISE(ABORT, 'no'); END",
    );
    assert!(new("refused").is_err());
    run(&board, "DROP TRIGGER no");

    let reader = Connection::open(dir.position().as_path().join(BOARD)).unwrap();
    reader.busy_timeout(std::time::Duration::ZERO).unwrap();
    assert!(reader.execute_batch("SELECT * FROM post").is_err());
    drop(reader);
    assert_eq!(new("two"), Ok(2));

    run(
        &board,
        "CREATE TABLE p (x INTEGER PRIMARY KEY);
         CREATE TABLE c (x REFERENCES p DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER late AFTER INSERT ON post BEGIN INSERT INTO c VALUES (1); END",
    );
    let shut = new("lost").unwrap_err();
    assert_eq!(new("after"), Err(shut.clone()));
    assert_eq!(board.since(PostingId::default()).err(), Some(shut));
}
