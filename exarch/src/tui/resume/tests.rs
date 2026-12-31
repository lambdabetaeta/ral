use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::time::{Duration, SystemTime};

pub(in crate::tui) fn entry(name: &str, words: Option<&str>, age: u64) -> Summary {
    Summary {
        name: name.into(),
        run: name.into(),
        machine: false,
        profile: None,
        words: words.map(str::to_owned),
        used: SystemTime::now() - Duration::from_secs(age),
        folders: None,
        lives: false,
        unfit: None,
    }
}

fn menu() -> ResumeOverlay {
    let mut open = entry("a", Some("\nplease tidy the notes\nof chapter 3"), 0);
    open.lives = true;
    open.unfit = Some("not shown of one that lives".into());
    let mut jailed = entry("c", Some("build the image again"), 12 * 86400 + 20 * 3600);
    jailed.unfit = Some("its shells were at the place 'jail'".into());
    let silent = Summary {
        lives: true,
        ..entry("b", None, 0)
    };
    ResumeOverlay::new(vec![open, silent, jailed], "gone").expect("three entries")
}

fn drawn(menu: &ResumeOverlay, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
    terminal
        .draw(|f| menu.render(f, f.area()))
        .expect("it draws");
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .chunks(usize::from(width))
        .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
        .collect()
}

#[test]
fn a_list_clamps_and_keeps_the_choice_in_view() {
    assert!(List::new(Vec::<usize>::new(), 0, 8).is_none());
    let mut list = List::new((0..20).collect(), 99, 8).expect("twenty rows");
    assert_eq!(*list.selected(), 19);
    assert!(!list.key(KeyCode::Down));
    assert_eq!(list.visible(8), 12..20);
    assert!(list.key(KeyCode::Home));
    assert!(!list.key(KeyCode::PageUp));
    assert_eq!(list.visible(8), 0..8);
    list.key(KeyCode::PageDown);
    assert!(list.visible(8).contains(list.selected()));
    assert!(list.visible(1).contains(list.selected()));
    assert!(list.visible(0).is_empty());
    list.key(KeyCode::End);
    assert_eq!(*list.selected(), 19);
}

#[test]
fn the_menu_shows_each_row_and_survives_any_size() {
    let menu = menu();
    let screen = drawn(&menu, 100, 30).join("\n");
    let line = |needle: &str| {
        screen
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?} in\n{screen}"))
    };
    assert!(line("RESUME 1/3").contains('═'));
    let open = line("please tidy the notes; of chapter 3");
    assert!(open.contains("  open  ") && !screen.contains("not shown"));
    line("nothing said yet");
    let jailed = line("build the image again");
    assert!(jailed.contains("12d 20h") && jailed.contains("the place 'jail'"));
    for (w, h) in [(1, 1), (2, 40), (100, 3), (20, 10), (14, 12), (30, 14)] {
        drawn(&menu, w, h);
    }
}

#[test]
fn d_is_offered_and_obeyed_on_one_that_lives_only() {
    let mut menu = menu();
    let dissolve = Input::Key(KeyCode::Char('d'));
    let offered = |menu: &ResumeOverlay| drawn(menu, 100, 30).join("\n").contains("d dissolve");
    assert!(offered(&menu));
    assert_eq!(
        input(&mut menu, &dissolve),
        ControlFlow::Continue(Some(Handoff::Dissolve("a".into())))
    );
    let _ = input(&mut menu, &Input::Key(KeyCode::End));
    assert!(!offered(&menu));
    assert_eq!(input(&mut menu, &dissolve), ControlFlow::Continue(None));
}

#[test]
fn enter_asks_and_stays_and_a_refusal_lasts_until_the_highlight_moves() {
    let mut menu = menu();
    let press = |menu: &mut ResumeOverlay, code| input(menu, &Input::Key(code));
    assert_eq!(press(&mut menu, KeyCode::Down), ControlFlow::Continue(None));
    assert_eq!(
        press(&mut menu, KeyCode::Enter),
        ControlFlow::Continue(Some(Handoff::Take("b".into())))
    );
    menu.note = "its last session was closed".into();
    let says = |menu: &ResumeOverlay| drawn(menu, 100, 30).join("\n").contains("was closed");
    assert!(says(&menu));
    assert_eq!(
        press(&mut menu, KeyCode::Char('x')),
        ControlFlow::Continue(None)
    );
    assert!(says(&menu));
    assert_eq!(press(&mut menu, KeyCode::Up), ControlFlow::Continue(None));
    assert!(!says(&menu));
    assert_eq!(input(&mut menu, &Input::Cancel), ControlFlow::Break(()));
}
