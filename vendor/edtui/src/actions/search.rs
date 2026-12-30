// LOCAL PATCH: every move searches the text anew from a position.
use crate::{state::search::SearchState, EditorState};

use super::Execute;

/// Moves to the first match from where the search began, else to the first of
/// all; with none, back to where it began.
fn seek(state: &mut EditorState) {
    let matches = state.search.matches(&state.lines);
    let from = state.search.start_cursor;
    let found = matches.iter().find(|&&at| at >= from).or(matches.first());
    state.cursor = found.copied().unwrap_or(from);
}

/// Command to append a single character to the search buffer and trigger a search.
#[derive(Clone, Debug, Copy)]
pub struct AppendCharToSearch(pub char);

impl Execute for AppendCharToSearch {
    /// Executes the command, appending the specified character to the search buffer
    /// and triggering a search based on the updated buffer.
    fn execute(&mut self, state: &mut EditorState) {
        state.search.pattern.push(self.0);
        seek(state);
    }
}

/// Command to remove the last character from the search buffer and trigger a search.
#[derive(Clone, Debug, Copy)]
pub struct RemoveCharFromSearch;

impl Execute for RemoveCharFromSearch {
    /// Executes the command, removing the last character from the search buffer
    /// and triggering a search based on the updated buffer.
    fn execute(&mut self, state: &mut EditorState) {
        state.search.pattern.pop();
        seek(state);
    }
}

/// Command to find the next search match and update the cursor position.
#[derive(Clone, Debug)]
pub struct FindNext;

impl Execute for FindNext {
    /// Executes the command, finding the next search match and updating the cursor position.
    /// Switches to normal mode.
    fn execute(&mut self, state: &mut EditorState) {
        let matches = state.search.matches(&state.lines);
        let after = matches.iter().find(|&&at| at > state.cursor);
        if let Some(&at) = after.or(matches.first()) {
            state.cursor = at;
        }
    }
}

/// Command to find the previous search match and update the cursor position.
#[derive(Clone, Debug)]
pub struct FindPrevious;

impl Execute for FindPrevious {
    /// Executes the command, finding the previous search match and updating the cursor position.
    /// Switches to normal mode.
    fn execute(&mut self, state: &mut EditorState) {
        let matches = state.search.matches(&state.lines);
        let before = matches.iter().rev().find(|&&at| at < state.cursor);
        if let Some(&at) = before.or(matches.last()) {
            state.cursor = at;
        }
    }
}

/// Command to clear to start of the search and switch into search mode.
#[derive(Clone, Debug)]
pub struct StartSearch;

impl Execute for StartSearch {
    /// Executes the command, starting the search state.
    fn execute(&mut self, state: &mut EditorState) {
        state.search = SearchState {
            start_cursor: state.cursor,
            pattern: String::new(),
        };
    }
}
/// Command to clear the search state.
#[derive(Clone, Debug)]
pub struct StopSearch;

impl Execute for StopSearch {
    /// Executes the command, clearing the search state.
    fn execute(&mut self, state: &mut EditorState) {
        state.search.pattern.clear();
        state.cursor = state.search.start_cursor;
    }
}
