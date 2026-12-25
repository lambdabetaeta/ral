//! System prompt assembly for `synod` across VM and Host sessions.

use desktop::{Shared, StartOptions};
use exarch::app::SYNOD;
use guest_abi::layout::WORK;
use ral_core::authority::policy::GrantStack;
use ral_core::own::UserFile;
use ral_core::path::{CwdPath, XdgKind};

/// Trusted config, never a granted folder; instructions cannot widen authority.
const HOUSE_RULES: &str = "house-rules.md";

const VM_TOOLBOX: &str = "Everything named below is already installed, LaTeX aside, so solve the problem with it \
    first. What is missing is an `apt install NAME…` away, for this conversation only: find the name \
    with `apt search WORD`, and raise `timeout_secs` for a big one. Only ral's own `apt` installs, \
    not one started from Python or `sh`. `pip3 install --user` adds Python packages from permitted \
    package sites.";

const HOST_TOOLBOX: &str = "This is the user's own computer, not a prepared machine: of the \
    programs the grant under Host names, only those it has installed will run, and nothing can be \
    installed. Check with `which` before planning around one; when one is missing, tell the user \
    rather than working around it.";

/// Assemble the VM guest prompt.
///
/// # Errors
/// Fails if reading optional host house rules fails.
pub fn assemble_vm(_opts: &StartOptions, _shared: &Shared) -> Result<String, String> {
    let folders = format!(
        "{}\nEach folder shared with you is a directory of `{WORK}`, named as the user knows it; \
         `{WORK}` itself cannot be written, and outside its folders there is only the scratch \
         space named under Host. A folder shared read-only can be read but not changed. The user \
         may share another folder, or stop sharing one, at any time: a note of exarch's \
         own lists the folders shared from then on and those shared no longer. A folder no longer \
         shared is gone from `{WORK}`. Speak of each folder by its name, never by its mounted \
         path.\n",
        include_str!("../data/folder.md"),
    );
    assemble_spine(
        &format!("{VM_TOOLBOX}\n\n{}", include_str!("../data/toolbox.md")),
        folders,
        include_str!("../data/network.md"),
        host_section(
            "Linux (Ubuntu userland)",
            WORK,
            "this machine's own temporary space, gone when the conversation ends",
        ),
    )
}

/// Assemble the direct host-runtime prompt.
///
/// # Errors
/// Fails if reading optional host house rules fails.
pub fn assemble_host(
    _opts: &StartOptions,
    _shared: &Shared,
    _grants: &GrantStack,
    cwd: &CwdPath,
) -> Result<String, String> {
    let folders = format!(
        "{}\n{}\n",
        include_str!("../data/folder.md"),
        include_str!("../data/host.md"),
    );
    assemble_spine(
        HOST_TOOLBOX,
        folders,
        include_str!("../data/host-network.md"),
        host_section(
            std::env::consts::OS,
            &ral_core::path::shown(cwd.as_path()),
            "this session's own temporary space, gone when the conversation ends",
        ),
    )
}

fn assemble_spine(
    toolbox: &str,
    folders: String,
    network: &str,
    host: String,
) -> Result<String, String> {
    let mut sections: Vec<(Option<&str>, String)> = vec![
        (None, include_str!("../data/system.md").into()),
        (
            Some("Ral"),
            format!(
                "{}\n{}",
                exarch::prompt::RAL_REFERENCE,
                include_str!("../data/office-examples.md")
            ),
        ),
        (Some("Editing"), exarch::prompt::EDIT_REPLACE.into()),
        (Some("Toolbox"), toolbox.into()),
        (Some("The folders"), folders),
        (Some("Network"), network.into()),
        (Some("Host"), host),
    ];
    let rules = UserFile::xdg(SYNOD.name(), XdgKind::Config, HOUSE_RULES)
        .map_err(|error| error.to_string())?;
    if let Some(text) = rules.read().map_err(|error| error.to_string())? {
        sections.push((Some("House rules"), text));
    }
    sections.push((
        Some("Talking to the user"),
        include_str!("../data/surface.md").into(),
    ));
    sections.push((Some("Live pages"), include_str!("../data/live.md").into()));
    Ok(exarch::prompt::render(&sections))
}

fn host_section(os: &str, cwd: &str, scratch_note: &str) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let _ = writeln!(s, "- os: {os}");
    let _ = writeln!(s, "- cwd: {cwd}");
    format!(
        "{s}\n{}- scratch: `${}` = {}; {scratch_note}\n",
        exarch::prompt::GRANT_PLACEHOLDER,
        exarch::app::SCRATCH_VAR,
        exarch::prompt::SCRATCH_PLACEHOLDER
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use desktop::RuntimeMode;

    #[test]
    fn only_the_machine_prompt_names_the_installed_toolbox() {
        let toolbox = include_str!("../data/toolbox.md");
        let opts = |runtime| StartOptions {
            runtime,
            profile: None,
        };
        let vm = assemble_vm(&opts(RuntimeMode::Vm), &Shared::new()).expect("the VM prompt");
        let cwd = ral_core::test_helper::process_cwd();
        let host = assemble_host(
            &opts(RuntimeMode::Host),
            &Shared::new(),
            &GrantStack::default(),
            &cwd,
        )
        .expect("the host prompt");
        assert!(vm.contains(toolbox.trim()));
        assert!(!host.contains(toolbox.trim()));
        assert!(host.contains(HOST_TOOLBOX));
    }
}
