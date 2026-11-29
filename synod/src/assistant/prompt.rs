//! The prompt contains only guest truths and uses exarch's shared renderer.

use exarch::app::SYNOD;
use guest_abi::layout::WORK;
use guest_abi::mounts::FolderName;
use ral_core::own::UserFile;
use ral_core::path::XdgKind;
use std::collections::BTreeMap;
use vm_manager::Share;

/// Trusted config, never the granted folder; instructions cannot widen authority.
const HOUSE_RULES: &str = "house-rules.md";

/// Names no folder: the first human message's preface does.
pub(crate) fn assemble() -> Result<String, String> {
    let mut sections: Vec<(Option<&str>, String)> = Vec::new();
    sections.push((None, include_str!("../../data/system.md").into()));
    sections.push((
        Some("Ral"),
        format!(
            "{}\n{}",
            exarch::prompt::RAL_REFERENCE,
            include_str!("../../data/office-examples.md")
        ),
    ));
    sections.push((Some("Editing"), exarch::prompt::EDIT_REPLACE.into()));
    sections.push((
        Some("Toolbox"),
        include_str!("../../data/toolbox.md").into(),
    ));
    sections.push((
        Some("The folders"),
        format!(
            "{}\nEach folder shared with you is a directory of `{WORK}`, named as the user knows it; `{WORK}` itself cannot be written, and outside its folders there is only the scratch space named under Host. A folder shared read-only can be read but not changed. The user may share another folder, or stop sharing one, at any time: a note from synod ahead of the user's message lists the folders shared from then on and what changed. A folder no longer shared is gone from `{WORK}`. Speak of each folder by its name, never by its mounted path.\n",
            include_str!("../../data/folder.md"),
        ),
    ));
    sections.push((
        Some("Network"),
        include_str!("../../data/network.md").into(),
    ));
    sections.push((Some("Host"), host_section()));
    let rules = UserFile::xdg(SYNOD.name(), XdgKind::Config, HOUSE_RULES)
        .map_err(|error| error.to_string())?;
    if let Some(text) = rules.read().map_err(|error| error.to_string())? {
        sections.push((Some("House rules"), text));
    }
    sections.push((
        Some("Talking to the user"),
        include_str!("../../data/surface.md").into(),
    ));
    sections.push((
        Some("Live pages"),
        include_str!("../../data/live.md").into(),
    ));
    Ok(exarch::prompt::render(&sections))
}

fn host_section() -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let _ = writeln!(s, "- os: Linux (Ubuntu userland)");
    if let Some(now) = exarch::prompt::host::now() {
        let _ = writeln!(s, "- now: {now}");
    }
    let _ = writeln!(s, "- cwd: {WORK}");
    format!(
        "{s}\n{}- scratch: `${}` = {}; this machine's own temporary space, gone when the conversation ends\n",
        exarch::prompt::GRANT_PLACEHOLDER,
        exarch::app::SCRATCH_VAR,
        exarch::prompt::SCRATCH_PLACEHOLDER
    )
}

/// The folders shared, by name: a root identifies a folder and is never shown.
pub(crate) type Shared = BTreeMap<FolderName, Share>;

/// The harness's note ahead of a human message, when `shared` is not what the agent was `told`.
pub(crate) fn preface(told: &Shared, shared: &Shared) -> Option<String> {
    use std::fmt::Write;
    if told == shared {
        return None;
    }
    let at = |name: &FolderName| format!("`{WORK}/{}`", name.as_str());
    let mut note = String::from("The folders shared with you, as of this message:\n");
    for (name, share) in shared {
        let access = if share.read_only {
            "read-only"
        } else {
            "writable"
        };
        let change = match told.get(name) {
            None => " (newly shared)",
            Some(was) if was.folder != share.folder => {
                " (a different folder from the one shared under this name before)"
            }
            Some(was) if was.read_only == share.read_only => "",
            Some(_) if share.read_only => " (now read-only)",
            Some(_) => " (now writable)",
        };
        let _ = writeln!(note, "- {}, {access}{change}", at(name));
    }
    if shared.is_empty() {
        let _ = writeln!(note, "- none: `{WORK}` is empty");
    }
    let gone: Vec<_> = (told.keys())
        .filter(|name| !shared.contains_key(*name))
        .map(at)
        .collect();
    if !gone.is_empty() {
        let _ = writeln!(note, "No longer shared, and gone: {}.", gone.join(", "));
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(folders: &[(&str, &str, bool)]) -> Shared {
        (folders.iter())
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

    #[test]
    fn nothing_is_said_when_the_agent_was_told_what_is_shared() {
        let now = shared(&[("Letters", "/u/Letters", false)]);
        assert_eq!(preface(&now, &now), None);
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
        let note = preface(&told, &now).expect("a change");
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
    fn withdrawing_the_last_folder_says_work_is_empty() {
        let told = shared(&[("Letters", "/u/Letters", false)]);
        let note = preface(&told, &Shared::new()).expect("a change");
        assert!(note.contains("none: `/work` is empty"), "{note}");
    }
}
