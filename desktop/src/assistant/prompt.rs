//! Shared-folder turn preface shared across VM and Host sessions.

use crate::product::Shared;
use vm_manager::{FolderName, Share};

/// Note ahead of a human message when shared folders changed or the shell restarted; `None`
/// for `told` says what the agent read is unknown, so every folder is told without its change.
pub(crate) fn preface(
    told: Option<&Shared>,
    shared: &Shared,
    path_for: impl Fn(&FolderName, &Share) -> String,
    shell_restarted: bool,
) -> Option<String> {
    use std::fmt::Write;
    if told == Some(shared) && !shell_restarted {
        return None;
    }
    let at = |name: &FolderName, share: &Share| format!("`{}`", path_for(name, share));
    let mut note = String::from("The folders shared with you, as of this message:\n");
    for (name, share) in shared {
        let access = if share.read_only {
            "read-only"
        } else {
            "writable"
        };
        let change = match told.map(|told| told.get(name)) {
            None => "",
            Some(None) => " (newly shared)",
            Some(Some(was)) if was.folder != share.folder => {
                " (a different folder from the one shared under this name before)"
            }
            Some(Some(was)) if was.read_only == share.read_only => "",
            Some(Some(_)) if share.read_only => " (now read-only)",
            Some(Some(_)) => " (now writable)",
        };
        let _ = writeln!(note, "- {}, {access}{change}", at(name, share));
    }
    if shared.is_empty() {
        let _ = writeln!(note, "- none: no folders are currently shared");
    }
    let gone: Vec<_> = (told.into_iter().flatten())
        .filter(|(name, _)| !shared.contains_key(*name))
        .map(|(name, was)| at(name, was))
        .collect();
    if !gone.is_empty() {
        let _ = writeln!(note, "No longer shared, and gone: {}.", gone.join(", "));
    }
    if shell_restarted {
        let _ = writeln!(
            note,
            "Note: the workspace shell restarted to apply the updated folder permissions; background commands or shell state from earlier turns did not carry over."
        );
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(folders: &[(&str, &str, bool)]) -> Shared {
        folders
            .iter()
            .map(|(name, root, read_only)| {
                let name = FolderName::new((*name).to_owned()).expect("a name");
                let folder = (*root).into();
                (
                    name,
                    Share {
                        folder,
                        read_only: *read_only,
                    },
                )
            })
            .collect()
    }

    fn vm_path(name: &FolderName, _: &Share) -> String {
        format!("/work/{}", name.as_str())
    }

    #[test]
    fn nothing_is_said_when_the_agent_was_told_what_is_shared() {
        let now = shared(&[("Letters", "/u/Letters", false)]);
        assert_eq!(preface(Some(&now), &now, vm_path, false), None);
    }

    #[test]
    fn shell_restart_note_is_emitted_only_when_restarted() {
        let now = shared(&[("Letters", "/u/Letters", false)]);
        let note = preface(
            Some(&now),
            &now,
            |_, s| ral_core::path::shown(&s.folder),
            true,
        )
        .expect("restart note");
        assert!(note.contains("workspace shell restarted"), "{note}");

        let clean = preface(
            Some(&Shared::new()),
            &now,
            |_, s| ral_core::path::shown(&s.folder),
            false,
        )
        .expect("initial folders");
        assert!(
            clean.contains("`/u/Letters`, writable (newly shared)"),
            "{clean}"
        );
        assert!(!clean.contains("shell restarted"), "{clean}");
    }

    #[test]
    fn every_change_is_named_and_every_shared_folder_listed() {
        let told = shared(&[
            ("Letters", "/u/Letters", false),
            ("Budget", "/u/Budget", false),
            ("Notes", "/u/Notes", false),
            ("Kept", "/u/Kept", true),
        ]);
        let now = shared(&[
            ("Budget", "/u/Other/Budget", false),
            ("Notes", "/u/Notes", true),
            ("Kept", "/u/Kept", true),
            ("Fees", "/u/Fees", true),
        ]);
        let note = preface(Some(&told), &now, vm_path, false).expect("a change");
        for line in [
            "- `/work/Budget`, writable (a different folder from the one shared under this name before)",
            "- `/work/Notes`, read-only (now read-only)",
            "- `/work/Kept`, read-only\n",
            "- `/work/Fees`, read-only (newly shared)",
            "No longer shared, and gone: `/work/Letters`.",
        ] {
            assert!(note.contains(line), "{line:?} in {note}");
        }
        assert!(
            !note.contains("/u/"),
            "no host path reaches the agent: {note}"
        );
    }

    #[test]
    fn withdrawing_the_last_folder_says_no_folders_shared() {
        let told = shared(&[("Letters", "/u/Letters", false)]);
        let note = preface(Some(&told), &Shared::new(), vm_path, false).expect("a change");
        assert!(
            note.contains("none: no folders are currently shared"),
            "{note}"
        );
    }
}
