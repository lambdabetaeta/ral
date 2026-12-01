//! System prompt assembly for `synod` across VM and Host sessions.

use desktop::{Shared, StartOptions};
use exarch::app::SYNOD;
use guest_abi::layout::WORK;
use ral_core::authority::policy::GrantStack;
use ral_core::own::UserFile;
use ral_core::path::{CwdPath, XdgKind};

/// Trusted config, never a granted folder; instructions cannot widen authority.
const HOUSE_RULES: &str = "house-rules.md";

/// Assemble the VM guest prompt.
///
/// # Errors
/// Fails if reading optional host house rules fails.
pub fn assemble_vm(_opts: &StartOptions, _shared: &Shared) -> Result<String, String> {
    let folders = format!(
        "{}\nEach folder shared with you is a directory of `{WORK}`, named as the user knows it; \
         `{WORK}` itself cannot be written, and outside its folders there is only the scratch \
         space named under Host. A folder shared read-only can be read but not changed. The user \
         may share another folder, or stop sharing one, at any time: a note ahead of the user's \
         message lists the folders shared from then on and what changed. A folder no longer shared \
         is gone from `{WORK}`. Speak of each folder by its name, never by its mounted path.\n",
        include_str!("../data/folder.md"),
    );
    assemble_spine(
        folders,
        include_str!("../data/network.md").into(),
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
    let network = "Networking is offline in host mode (`net: `offline`); no outbound network calls are permitted.\n".to_string();
    assemble_spine(
        folders,
        network,
        host_section(
            std::env::consts::OS,
            &ral_core::path::shown(cwd.as_path()),
            "this session's own temporary space, gone when the conversation ends",
        ),
    )
}

fn assemble_spine(folders: String, network: String, host: String) -> Result<String, String> {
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
        (Some("Toolbox"), include_str!("../data/toolbox.md").into()),
        (Some("The folders"), folders),
        (Some("Network"), network),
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
    if let Some(now) = exarch::prompt::host::now() {
        let _ = writeln!(s, "- now: {now}");
    }
    let _ = writeln!(s, "- cwd: {cwd}");
    format!(
        "{s}\n{}- scratch: `${}` = {}; {scratch_note}\n",
        exarch::prompt::GRANT_PLACEHOLDER,
        exarch::app::SCRATCH_VAR,
        exarch::prompt::SCRATCH_PLACEHOLDER
    )
}
