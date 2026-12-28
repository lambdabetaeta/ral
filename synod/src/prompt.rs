//! System prompt assembly for `synod`.

use exarch::app::SYNOD;
use guest_abi::layout::WORK;
use ral_core::own::UserFile;
use ral_core::path::XdgKind;

/// Trusted config, never a granted folder; instructions cannot widen authority.
const HOUSE_RULES: &str = "house-rules.md";

/// The system prompt.
///
/// # Errors
/// Fails if reading optional host house rules fails.
pub fn assemble() -> Result<String, String> {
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
    let host = format!(
        "- os: Linux (Ubuntu userland)\n- cwd: {WORK}\n\n{}- scratch: `${}` = {}; this \
         machine's own temporary space, gone when the conversation ends\n",
        exarch::prompt::GRANT_PLACEHOLDER,
        exarch::app::SCRATCH_VAR,
        exarch::prompt::SCRATCH_PLACEHOLDER
    );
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
        (Some("Network"), include_str!("../data/network.md").into()),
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
