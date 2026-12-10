use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgentSpec, test_agent};
use crossterm::event::{KeyEvent, KeyModifiers};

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
        let agent = test_agent(&fleet, TestAgentSpec::new("main")).expect("a fresh root");
        agent.steer("one".into(), None).unwrap();
        agent.steer("two\n\n界\n".into(), None).unwrap();
        let expected = "one\ntwo\n\n界\n";
        assert!(prompt.edit_queued_prompt(|| agent.recall().unwrap()));
        assert_eq!(prompt.prompt_text(), expected);
        key(&mut prompt, KeyCode::Char('_'), KeyModifiers::CONTROL);
        assert_eq!(prompt.prompt_text(), expected);
        assert_eq!(prompt.submit().as_deref(), Some(expected));
    }
}

#[test]
fn search_cancel_restores_the_draft() {
    let mut prompt = with_history(false, &["old match", "new match"]);
    prompt.set_prompt("draft");
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    prompt.paste("match");
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    search_key(&mut prompt, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(prompt.prompt_text(), "draft");
}

#[test]
fn search_acceptance_never_submits() {
    let mut prompt = with_history(false, &["first\nsecond"]);
    prompt.set_prompt("draft");
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    prompt.paste("first\r\nsecond");
    search_key(&mut prompt, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!prompt.is_searching());
    assert_eq!(prompt.prompt_text(), "first\nsecond");
    assert_eq!(prompt.history.entries().len(), 1);
}

#[test]
fn failed_search_and_escape_leave_original_draft() {
    let mut prompt = with_history(false, &["old"]);
    prompt.set_prompt("draft");
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    prompt.paste("missing");
    search_key(&mut prompt, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(prompt.prompt_text(), "draft");
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    search_key(&mut prompt, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(prompt.prompt_text(), "draft");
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
    prompt.paste(&"a".repeat(LARGE_PASTE_BYTES));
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
fn search_backspace_removes_whole_graphemes() {
    let mut prompt = with_history(false, &["old", "new"]);
    search_key(&mut prompt, KeyCode::Char('r'), KeyModifiers::CONTROL);
    prompt.paste("e\u{301}👨‍👩‍👧‍👦");
    search_key(&mut prompt, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(prompt.search.as_ref().unwrap().query, "e\u{301}");
    search_key(&mut prompt, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(prompt.search.as_ref().unwrap().query, "");
}
