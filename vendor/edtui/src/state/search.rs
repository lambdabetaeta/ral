// LOCAL PATCH: no match is remembered; the text is searched as it now is.
use jagged::Index2;

use crate::Lines;

/// What a search looks for, and where it began.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SearchState {
    pub(crate) start_cursor: Index2,
    pub(crate) pattern: String,
}

impl SearchState {
    /// Where the pattern now starts in `lines`, in order.
    pub(crate) fn matches(&self, lines: &Lines) -> Vec<Index2> {
        let pattern: Vec<char> = self.pattern.chars().collect();
        lines.match_indices(&pattern).map(|(_, at)| at).collect()
    }
}
