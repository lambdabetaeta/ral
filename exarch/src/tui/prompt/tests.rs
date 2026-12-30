use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::test_agent;
use crate::picture::tests::pictured;
use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend, layout::Position, layout::Rect};

/// A key routed as `App::key` routes it past searches to the draft.
fn key(prompt: &mut PromptState, code: KeyCode, modifiers: KeyModifiers) {
    let k = KeyEvent::new(code, modifiers);
    if !prompt.search_key(k) {
        prompt.edit_input(k);
    }
}

fn new(vi: bool) -> PromptState {
    PromptState::new(vi, History::default())
}

/// A prompt whose unstored history holds `entries`, oldest first.
fn with_history(vi: bool, entries: &[&str]) -> PromptState {
    let mut history = History::default();
    for entry in entries {
        history.record(entry).unwrap();
    }
    PromptState::new(vi, history)
}

fn undo(prompt: &mut PromptState) {
    key(prompt, KeyCode::Esc, KeyModifiers::NONE);
    key(prompt, KeyCode::Char('u'), KeyModifiers::NONE);
}

fn search_key(prompt: &mut PromptState, code: KeyCode, modifiers: KeyModifiers) {
    assert!(prompt.search_key(KeyEvent::new(code, modifiers)));
}

#[test]
fn an_identity_accept_declines_the_submit_key() {
    let mut prompt = new(true);
    prompt.set_prompt("/thinking");
    assert!(!prompt.menu_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    assert_eq!(prompt.submit().as_deref(), Some("/thinking"));
}

#[test]
fn external_editor_adoption_survives_undo_and_history_keys() {
    let mut prompt = new(true);
    prompt.paste("history");
    prompt.submit();
    assert!(prompt.history_prev());
    prompt.adopt_draft("external\n界\n");
    assert!(!prompt.history_next());
    undo(&mut prompt);
    assert!(!prompt.history_prev());
    assert!(!prompt.history_next());
    assert_eq!(prompt.prompt_text(), "external\n界\n");
}

#[test]
fn queued_recall_preserves_coalesced_text() {
    for vi in [false, true] {
        let mut prompt = new(vi);
        let fleet = Fleet::for_test();
        let agent = test_agent(&fleet, "main", None).expect("a fresh root");
        agent.say("one").unwrap();
        agent.say("two\n\n界\n").unwrap();
        let expected = "one\ntwo\n\n界\n";
        assert!(prompt.takes_recall());
        let recalled = agent.recall().unwrap().into_iter();
        prompt.restore_stopped_prompts(recalled.map(Into::into).collect());
        assert_eq!(prompt.prompt_text(), expected);
        key(&mut prompt, KeyCode::Char('_'), KeyModifiers::CONTROL);
        assert_eq!(prompt.prompt_text(), expected);
        assert_eq!(prompt.submit().as_deref(), Some(expected));
    }
}

#[test]
fn a_search_accepts_a_match_and_else_restores_the_draft() {
    let none = KeyModifiers::NONE;
    for (query, finish, expected) in [
        ("first\r\nsecond", (KeyCode::Enter, none), "first\nsecond"),
        ("missing", (KeyCode::Enter, none), "draft"),
        ("first", (KeyCode::Esc, none), "draft"),
        (
            "first",
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
            "draft",
        ),
    ] {
        let mut prompt = with_history(false, &["first\nsecond", "first other"]);
        prompt.set_prompt("draft");
        search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
        prompt.paste(query);
        search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
        search_key(&mut prompt, finish.0, finish.1);
        assert!(!prompt.is_searching());
        assert_eq!(prompt.prompt_text(), expected, "{query}");
        assert_eq!(prompt.history.entries().len(), 2, "nothing was submitted");
    }
}

#[test]
fn recall_cannot_overwrite_an_edited_draft() {
    let mut prompt = with_history(false, &["one", "two"]);
    assert!(prompt.history_prev());
    prompt.paste("!");
    key(&mut prompt, KeyCode::Home, KeyModifiers::CONTROL);
    assert!(!prompt.history_prev());
    key(&mut prompt, KeyCode::End, KeyModifiers::CONTROL);
    assert!(!prompt.history_next());
    assert_eq!(prompt.prompt_text(), "two!");
    // Nothing is written in an empty one.
    prompt.set_prompt("");
    assert!(prompt.takes_recall() && prompt.history_prev());
    assert_eq!(prompt.prompt_text(), "one");
    for draft in ["draft", "\n", "\n\n"] {
        prompt.adopt_draft(draft);
        key(&mut prompt, KeyCode::Home, KeyModifiers::CONTROL);
        assert!(!prompt.history_prev());
        assert_eq!(prompt.prompt_text(), draft);
    }
}

#[test]
fn a_large_paste_submits_its_text_not_its_preview() {
    let mut prompt = new(false);
    let source = format!("[Pasted text #1]\r\n{}", "界".repeat(2000));
    prompt.paste(&source);
    assert!(prompt.paste_preview().is_some());
    let actual = source.replace("\r\n", "\n");
    assert_eq!(prompt.prompt_text(), actual);
    assert_eq!(prompt.submit(), Some(actual));
    prompt.paste("[Pasted text #1]");
    assert_eq!(prompt.submit().as_deref(), Some("[Pasted text #1]"));
}

#[test]
fn paste_into_vi_search_leaves_the_draft() {
    let mut prompt = new(true);
    prompt.set_prompt("draft");
    key(&mut prompt, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut prompt, KeyCode::Char('/'), KeyModifiers::NONE);
    assert!(prompt.editor_is_searching());
    for text in ["b", &"a".repeat(LARGE_PASTE_BYTES)] {
        prompt.paste(text);
    }
    assert_eq!(prompt.prompt_text(), "draft");
}

#[test]
fn persistence_failure_is_reportable_without_losing_submission() {
    let dir = ral_core::own::OwnDir::for_test("prompt-save-error").unwrap();
    let history = History::at(ral_core::own::OwnDir::clone(&dir)).unwrap();
    let mut prompt = PromptState::new(false, history);
    dir.make_dir("prompt-history.json").unwrap();
    prompt.paste("keep me");
    assert_eq!(prompt.submit().as_deref(), Some("keep me"));
    assert!(prompt.take_notice().is_some());
    assert_eq!(prompt.history.entries(), ["keep me"]);
}

#[test]
fn a_draft_without_a_store_is_given_back() {
    let mut prompt = new(false);
    prompt.set_prompt("unsent");
    assert!(prompt.keep_draft().unwrap_err().ends_with("\nunsent"));
}

#[test]
fn search_backspace_removes_whole_graphemes() {
    let mut prompt = with_history(false, &["old", "new"]);
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    prompt.paste("e\u{301}👨‍👩‍👧‍👦");
    search_key(&mut prompt, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(prompt.search.as_ref().unwrap().query, "e\u{301}");
    search_key(&mut prompt, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(prompt.search.as_ref().unwrap().query, "");
}

#[test]
fn backspace_takes_a_picture_only_where_it_has_nothing_to_delete() {
    let mut prompt = new(true);
    let back = |prompt: &mut PromptState| key(prompt, KeyCode::Backspace, KeyModifiers::NONE);
    prompt.pictures = pictured("", &[1, 2]).pictures;
    prompt.set_prompt("ab");
    back(&mut prompt);
    assert_eq!(
        (prompt.prompt_text().as_str(), prompt.pictures.len()),
        ("a", 2)
    );
    let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
    terminal.draw(|f| prompt.render(f, f.area())).unwrap();
    let at = |kind, column| MouseEvent {
        kind,
        column,
        row: 2,
        modifiers: KeyModifiers::NONE,
    };
    let drag = prompt
        .press(at(MouseEventKind::Down(MouseButton::Left), 1))
        .unwrap();
    prompt.drag(drag, at(MouseEventKind::Drag(MouseButton::Left), 0));
    assert!(prompt.selection_text().is_some());
    back(&mut prompt);
    assert_eq!(prompt.pictures.len(), 2);
    prompt.set_prompt("");
    key(&mut prompt, KeyCode::Esc, KeyModifiers::NONE);
    back(&mut prompt);
    assert_eq!(prompt.pictures.len(), 2);
    prompt.set_prompt("");
    back(&mut prompt);
    assert_eq!(prompt.pictures, pictured("", &[1]).pictures);
}

#[test]
fn pictures_draw_above_the_draft_at_any_size() {
    let mut prompt = new(false);
    prompt.pictures = pictured("", &[1, 2, 3, 4]).pictures;
    let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
    for (width, height) in (0..=40).flat_map(|w| (0..=8).map(move |h| (w, h))) {
        assert!(prompt.height_hint(width, height) <= height);
        terminal
            .draw(|f| prompt.render(f, Rect::new(0, 0, width, height)))
            .unwrap();
        let above = height.saturating_sub(1).min(4);
        if width > 0 && height > 0 {
            assert_eq!(
                prompt.cursor_screen_position(),
                Some(Position::new(0, above))
            );
        }
    }
}
