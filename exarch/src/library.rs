//! The embedded agent library, `data/agent.ral`, and the docs it carries.

use crate::failure::{ExarchFailure, PolicyFailure};
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::io::terminal::TerminalState;
use ral_core::path::CwdPath;
use ral_core::shell::boot::{BakedPrelude, boot_runtime};
use ral_core::shell::load::{LoadError, unheard_shell};
use ral_core::shell::runtime::{Break, Mooring};
use ral_core::source::SourceOrigin;
use ral_core::{Builtins, Shell, Value};

/// The prelude baked into this binary at build time by `build.rs`.
pub static PRELUDE: BakedPrelude = ral_core::baked_prelude!();

const AGENT_SOURCE: &str = include_str!("../data/agent.ral");

/// Source the embedded agent helper library into `shell`. Its docs
/// ([`agent_library_docs`]) are the runtime's, installed by
/// `boot::engine_runtime`.
///
/// # Errors
/// If sourcing fails to compile, raises a ral error, or escapes.
pub fn install_agent_library(mooring: &Mooring, shell: &mut Shell) -> Result<Value, LoadError> {
    let origin = SourceOrigin::named("<exarch:agent>");
    ral_core::shell::load::extend_session(mooring, shell, AGENT_SOURCE, &origin, None)
        .map_err(|e| e.with_context("exarch agent library"))
}

/// A shell for a file that shapes a launch: it has the prelude, and what it prints is thrown away.
///
/// # Errors
/// The host's system reads cannot be resolved.
pub(crate) fn reader(cwd: &CwdPath) -> Result<Shell, Error> {
    let runtime = boot_runtime(TerminalState::default(), &PRELUDE, &Builtins::default())?;
    unheard_shell(runtime, cwd.clone())
}

/// Why a text of exarch's own did not load: its compiler may have had no thread.
pub(crate) fn unloaded(why: LoadError) -> Error {
    match why {
        LoadError::Run(Break::Error(error)) => error,
        other => Error::new(Reason::host(&ExarchFailure::Policy(
            PolicyFailure::Unloaded(other.plain()),
        ))),
    }
}

/// One-line docs for `agent.ral`'s helpers.  They are ral closures, not
/// registered builtins, so `help` cannot find them unaided;
/// `boot::engine_runtime` plants these in the runtime.
pub(crate) fn agent_library_docs() -> Vec<(String, String)> {
    [
        ("view-text-around", "view-text-around PATH LINE PEEK  — show the 2*PEEK+1 lines of PATH centred on LINE, in `view-text`'s records, clamped at the top of the file."),
        ("view-hash-around", "view-hash-around PATH LINE PEEK  — the same window in `view-hash`'s records, each carrying its witness."),
        ("exarch-tasks", "exarch-tasks <tag>  — your task list. Every tag returns the updated list, one record per task (id, desc, status, tags, notes).\n\nexarch-tasks `add <desc>  — append an `open task.\nexarch-tasks `remove <id>  — drop a task; an id is a number, as in `exarch-tasks `remove $[1]`.\nexarch-tasks `clear  — empty the list; `done tasks stay until you do.\nexarch-tasks `list  — read the list.\nexarch-tasks `status [id: <Int>, status: `open|`doing|`blocked|`done]  — set a status.\nexarch-tasks `tag [id: <Int>, tag: <Str>]  — add a tag.\nexarch-tasks `untag [id: <Int>, tag: <Str>]  — remove a tag.\nexarch-tasks `note [id: <Int>, note: <Str>]  — set the notes.\nexarch-tasks `retag [id: <Int>, tags: [<Str>]]  — replace all tags."),
        ("exarch-goal", "exarch-goal <tag>  — your current goal.\n\nexarch-goal `set <text>  — replace it.\nexarch-goal `clear  — drop it; a no-op when none is set."),
    ]
    .into_iter()
    .map(|(n, d)| (n.to_string(), d.to_string()))
    .collect()
}
