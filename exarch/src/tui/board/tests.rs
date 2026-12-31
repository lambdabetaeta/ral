use super::super::app::input_of;
use super::*;
use crate::board::Board;
use crate::record::posting::draft;
use crate::record::{AgentId, Audience, PostId};
use ral_core::data::FOValue;
use ral_core::own::{OwnDir, TestDir};
use ral_core::syntax::is_hidden;
use ratatui::{Terminal, backend::TestBackend};

const SMALL: (u16, u16) = (80, 20);

/// A dialog over a board of its own.
struct Desk {
    board: Board,
    _dir: TestDir,
    newest: u64,
    dialog: BoardOverlay,
    asked: Vec<Question>,
}

impl Desk {
    fn new(asked: &str) -> Self {
        let dir = OwnDir::for_test("board-dialog").unwrap();
        Self {
            board: Board::new(dir.clone()),
            _dir: dir,
            newest: 0,
            dialog: BoardOverlay::open(asked).unwrap(),
            asked: Vec::new(),
        }
    }

    fn post(&mut self, new: Posting) {
        self.newest = self.board.post(new, |made| made.id.0).unwrap();
    }

    fn say(&mut self, author: u64, text: &str, to: Option<u64>) {
        self.post(Posting {
            author: AgentId::new(author),
            answers: to.map(|id| (PostId::at(id), Some(PostingId(id)))),
            ..draft(Audience::Public, text)
        });
    }

    fn drawn(&mut self, (width, height): (u16, u16)) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let draw = |f: &mut Frame| self.dialog.render(9_000, f, f.area());
        terminal.draw(draw).unwrap();
        terminal.backend().to_string()
    }

    /// The number of the next question, if there is one.
    fn asks(&mut self) -> Option<u64> {
        let number = self.asked.len() as u64;
        let asked = (self.dialog).question(number, PostingId(self.newest))?;
        self.asked.push(asked);
        Some(number)
    }

    /// The screen once all that it lacks was read.
    fn screen(&mut self) -> String {
        let mut screen = self.drawn(SMALL);
        while let Some(number) = self.asks() {
            let Some(Question::Board { of, page }) = self.asked.last() else {
                panic!("a board asks for posts");
            };
            let answer = self.board.read(of, page).map_err(|why| why.to_string());
            self.dialog.take(number, answer);
            screen = self.drawn(SMALL);
        }
        screen
    }

    fn press(&mut self, code: KeyCode) -> String {
        assert!(self.dialog.input(&input_of(&code.into())));
        self.screen()
    }
}

#[test]
fn nothing_he_reads_moves_as_posts_come_and_older_ones_come_by_scrolling() {
    let mut desk = Desk::new("");
    (1..=45).for_each(|id| desk.say(1, &format!("[{id}]"), None));
    desk.screen();
    let before = (0..10).map(|_| desk.press(KeyCode::Down)).last().unwrap();
    (46..=48).for_each(|id| desk.say(1, &format!("[{id}]"), None));
    let after = desk.screen();
    let rows = before.lines().zip(after.lines());
    let changed: Vec<_> = rows.filter(|(old, new)| old != new).collect();
    assert!(matches!(changed[..], [(_, title)] if title.contains("BOARD · 3 new")));

    // The bar stands beside the chosen one.
    let chosen = |screen: &str| {
        let row = screen.lines().find(|row| row.contains("▌ [")).unwrap();
        let id = row.split(['[', ']']).nth(1).unwrap();
        id.parse::<u64>().unwrap()
    };
    let met: Vec<_> = (0..35)
        .map(|_| chosen(&desk.press(KeyCode::Down)))
        .collect();
    assert_eq!(met, Vec::from_iter((1..=34).rev().chain([1])));
    let again = |i: usize| desk.asked[..i].contains(&desk.asked[i]);
    assert!(!(0..desk.asked.len()).any(again), "{:?}", desk.asked);
    let top = desk.press(KeyCode::Home);
    assert!(chosen(&top) == 48 && !top.contains("new"), "{top}");

    // An older page that was refused is asked for again by Home, which goes nowhere for it.
    let mut desk = Desk::new("");
    (1..=25).for_each(|id| desk.say(1, &format!("[{id}]"), None));
    desk.screen();
    let refused = iter::repeat_with(|| {
        assert!(desk.dialog.input(&Input::Key(KeyCode::PageDown)));
        desk.drawn(SMALL);
        desk.asks()
    });
    let refused = refused.flatten().next().unwrap();
    desk.dialog.take(refused, Err("no disk".into()));
    let at = chosen(&desk.drawn(SMALL));
    assert_eq!(chosen(&desk.press(KeyCode::Home)), at);
    assert_eq!(desk.asked.pop(), desk.asked.pop());
    assert_eq!(chosen(&desk.press(KeyCode::Home)), 25);
}

#[test]
fn enter_opens_the_thread_and_esc_gives_back_the_same_rows() {
    let mut desk = Desk::new("");
    desk.say(1, "the task", None);
    desk.say(2, "a note #parser", None);
    desk.say(2, "the answer #parser", Some(1));
    desk.say(1, "the thanks", Some(3));
    desk.screen();
    let first = desk.press(KeyCode::Down);
    let shows = |screen: &str, those: [bool; 4]| {
        let posts = ["the task", "a note", "the answer", "the thanks"];
        assert_eq!(posts.map(|post| screen.contains(post)), those, "{screen}");
    };
    let thread = desk.press(KeyCode::Enter);
    shows(&thread, [true, false, true, true]);
    assert!(thread.contains("thread of 3") && thread.contains("▌ the answer"));
    shows(&desk.press(KeyCode::Char('#')), [false, true, true, false]);
    shows(&desk.press(KeyCode::Char('@')), [false, true, true, false]);
    desk.press(KeyCode::Esc);
    assert_eq!(desk.press(KeyCode::Esc), thread);
    assert_eq!(desk.press(KeyCode::Esc), first);

    // The answer to a thread that was left comes once it is open again.
    let open = |desk: &mut Desk| {
        assert!(desk.dialog.input(&Input::Key(KeyCode::Enter)));
        desk.asks().unwrap()
    };
    let late = open(&mut desk);
    desk.press(KeyCode::Esc);
    let number = open(&mut desk);
    desk.dialog.take(late, Ok(Vec::new()));
    assert!(desk.drawn(SMALL).contains("reading the board"));
    desk.dialog.take(number, Err("no disk".into()));
    assert!(desk.drawn(SMALL).contains("no disk") && desk.asks().is_none());
    assert_eq!(desk.press(KeyCode::Home), thread);

    assert!(Desk::new("99").screen().contains("there is no post 99"));
    for asked in ["#", "x", "1 2", "#a b"] {
        assert!(BoardOverlay::open(asked).is_err(), "{asked}");
    }
}

#[test]
fn a_post_paints_nothing_that_acts_and_no_row_is_cut_without_a_mark() {
    let nasty = "\u{1b}[2J\u{202e}\t&#27;[2J&#x202E; ".to_owned() + &"long ".repeat(60) + "END";
    let value = FOValue::String {
        value: nasty.clone(),
    };
    let new = || Posting {
        name: nasty.clone(),
        value: Some(value.clone()),
        ..draft(Audience::Private, &nasty)
    };
    // What is cut is marked, and what is not is there to its end.
    let paints = |desk: &mut Desk, ends: [usize; 2]| {
        for (size, ends) in [SMALL, (200, 50)].into_iter().zip(ends) {
            let screen = desk.drawn(size);
            assert!(!screen.contains(|c| c != '\n' && is_hidden(c)), "{screen}");
            for whole in ["● \\u{1B}[2J\\u{202E}", "…  private", "1 · 8s"] {
                assert!(screen.contains(whole), "no {whole} in\n{screen}");
            }
            assert_eq!(screen.matches("END").count(), ends, "{screen}");
        }
    };
    let mut desk = Desk::new("");
    desk.post(new());
    desk.screen();
    paints(&mut desk, [1, 1]);
    desk.press(KeyCode::Enter);
    paints(&mut desk, [2, 2]);
    desk.press(KeyCode::Esc);
    desk.post(new());
    let number = desk.asks().unwrap();
    desk.dialog.take(number, Err(nasty.clone()));
    paints(&mut desk, [1, 2]);
}
