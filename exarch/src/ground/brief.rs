//! What the agent is told of the folders, in a machine and on the host alike.

use std::collections::BTreeSet;
use std::fmt::Write;
use vm_manager::Share;

/// The brief on every sharing so far, as (its path, itself, whether it lasts). `changes` counts
/// what was shared and withdrawn since the start, so that no two changes give the same text;
/// `restarts` says that each took a new shell.
pub(crate) fn brief(
    sharings: impl Iterator<Item = (String, Share, bool)>,
    changes: u32,
    restarts: bool,
) -> String {
    let (shared, gone): (Vec<_>, Vec<_>) = sharings.partition(|(.., lasts)| *lasts);
    let mut brief = match changes {
        0 => String::from("The folders shared with you:\n"),
        n => format!("The folders shared with you, as of change {n}:\n"),
    };
    for (path, share, _) in &shared {
        let access = if share.read_only {
            "read-only"
        } else {
            "writable"
        };
        let replaced = (gone.iter()).any(|(was, old, _)| was == path && old.folder != share.folder);
        let other = if replaced {
            " (a different folder from the one shared under this name before)"
        } else {
            ""
        };
        let _ = writeln!(brief, "- `{path}`, {access}{other}");
    }
    if shared.is_empty() {
        brief.push_str(
            "- none: no folders are currently shared. If the job needs files, ask the user to add \
             the folder that holds them.\n",
        );
    }
    let left: BTreeSet<_> = (gone.iter())
        .filter(|(path, ..)| !shared.iter().any(|(now, ..)| now == path))
        .map(|(path, ..)| format!("`{path}`"))
        .collect();
    if !left.is_empty() {
        let left = Vec::from_iter(left).join(", ");
        let _ = writeln!(brief, "No longer shared, and gone: {left}.");
    }
    if restarts && changes > 0 {
        brief.push_str(
            "Each change restarts your shell: commands left running and shell state from before it \
             did not carry over.\n",
        );
    }
    brief
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharing(path: &str, folder: &str, read_only: bool, lasts: bool) -> (String, Share, bool) {
        let folder = folder.into();
        (path.into(), Share { folder, read_only }, lasts)
    }

    #[test]
    fn what_lasts_is_listed_and_what_left_is_gone() {
        let sharings = [
            sharing("/work/Letters", "/u/Letters", false, false),
            sharing("/work/Budget", "/u/Budget", false, false),
            sharing("/work/Budget", "/u/Other/Budget", false, true),
            sharing("/work/Kept", "/u/Kept", true, true),
        ];
        let brief = brief(sharings.into_iter(), 3, false);
        for line in [
            "as of change 3:",
            "- `/work/Budget`, writable (a different folder from the one shared under this name before)",
            "- `/work/Kept`, read-only\n",
            "No longer shared, and gone: `/work/Letters`.",
        ] {
            assert!(brief.contains(line), "{line:?} in {brief}");
        }
        assert!(
            !brief.contains("/u/"),
            "no host path reaches the agent: {brief}"
        );
        assert!(!brief.contains("restarts"), "{brief}");
    }

    #[test]
    fn no_two_changes_give_the_same_text_and_a_restart_is_said_once_there_is_one() {
        let shared = || [sharing("/u/Letters", "/u/Letters", false, true)].into_iter();
        assert_ne!(brief(shared(), 2, true), brief(shared(), 4, true));
        assert!(!brief(shared(), 0, true).contains("restarts"));
        assert!(brief(shared(), 1, true).contains("restarts your shell"));
        assert!(brief([].into_iter(), 1, false).contains("none: no folders are currently shared"));
    }
}
