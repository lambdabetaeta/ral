use super::super::app::tests::ctx;
use super::*;
use ratatui::{Terminal, backend::TestBackend};
use std::time::{Duration, SystemTime};

fn entry(name: &str, words: Option<&str>, age: u64) -> Entry {
    Entry {
        name: name.into(),
        words: words.map(str::to_owned),
        used: SystemTime::now() - Duration::from_secs(age),
        agents: 1,
        folders: None,
        lives: false,
        unfit: None,
    }
}

fn menu() -> RunsOverlay {
    let mut open = entry("a", Some("\nplease tidy the notes\nof chapter 3"), 0);
    open.lives = true;
    open.agents = 3;
    open.unfit = Some("not shown of one that lives".into());
    let mut jailed = entry(
        "c",
        Some("build the image again"),
        12 * 86400 + 20 * 3600 + 9,
    );
    jailed.unfit = Some("its shell is at 'jail'".into());
    RunsOverlay::new(vec![open, entry("b", None, 2 * 3600 + 5 * 60 + 9), jailed])
        .expect("three entries")
}

fn drawn(menu: &RunsOverlay, width: u16, height: u16) -> Vec<String> {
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
    assert!(List::new(0, 0).is_none());
    let mut list = List::new(20, 99).expect("twenty rows");
    assert_eq!(list.selected(), 19);
    assert!(!list.key(KeyCode::Down, 8));
    assert_eq!(list.visible(8), 12..20);
    assert!(list.key(KeyCode::Home, 8));
    assert!(!list.key(KeyCode::PageUp, 8));
    assert_eq!(list.visible(8), 0..8);
    list.key(KeyCode::PageDown, 8);
    assert!(list.visible(8).contains(&list.selected()));
    assert!(list.visible(1).contains(&list.selected()));
    assert!(list.visible(0).is_empty());
    list.key(KeyCode::End, 8);
    assert_eq!(list.selected(), 19);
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
    assert!(open.contains("▌ open") && open.contains("3 agents"));
    assert!(!screen.contains("not shown"));
    assert!(line("nothing said yet").contains("2h 05m"));
    let jailed = line("build the image again");
    assert!(jailed.contains("12d 20h") && jailed.contains("its shell is at 'jail'"));
    assert!(!jailed.contains("agents"));
    for (w, h) in [(1, 1), (2, 40), (100, 3), (20, 10), (14, 12), (30, 14)] {
        drawn(&menu, w, h);
    }
}

#[test]
fn enter_asks_and_stays_and_a_refusal_lasts_until_the_highlight_moves() {
    let mut menu = menu();
    let press = |menu: &mut RunsOverlay, code| input(menu, &Input::Key(code));
    assert_eq!(press(&mut menu, KeyCode::Down), ControlFlow::Continue(None));
    assert_eq!(
        press(&mut menu, KeyCode::Enter),
        ControlFlow::Continue(Some(Handoff::Take("b".into())))
    );
    menu.refuse("its last session was closed".into());
    let says = |menu: &RunsOverlay| drawn(menu, 100, 30).join("\n").contains("was closed");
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

#[test]
fn resume_in_a_folder_with_none_opens_no_menu() {
    let agent = crate::agent::testkit::trunk(false);
    let (mut app, _served) = super::super::app::tests::app_of(&agent);
    resume(&mut app, &ctx());
    assert!(app.overlay.is_none());
    assert!(
        super::super::app::tests::text(&mut app, agent.id())
            .contains("no earlier exarchate of this folder")
    );
}
