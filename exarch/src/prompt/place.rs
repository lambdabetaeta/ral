//! The Host, Workspace and Skills sections for an engine at a place, read by that engine.

use super::{host_body, render, skills_section};
use ral_core::carrier::{Transport, dispatch_to_report};
use ral_core::data::datum::Datum;
use ral_core::process::Scope;
use ral_core::protocol::{Ending, Report, Run, RunResult};
use ral_core::source::SourceOrigin;
use std::sync::Arc;
use std::time::Duration;

/// Stands in a template for what only the place can say.
pub(super) const PLACEHOLDER: &str = "@@EXARCH_PLACE@@";

const SOURCE: &str = include_str!("../../data/place.ral");
const PATIENCE: Duration = Duration::from_mins(1);

#[derive(Datum)]
struct Facts {
    os: String,
    user: String,
    home: String,
    cwd: String,
    agents: Vec<String>,
    skills: Vec<String>,
}

/// `template` with the place's sections filled in. One without the placeholder is given back
/// unchanged, and the engine is asked nothing.
///
/// # Errors
/// The place could not be read, which is also so where a program cannot start under its grants.
pub(crate) fn furnish(
    template: &str,
    transport: &dyn Transport,
    within: &Scope,
) -> Result<Arc<str>, String> {
    if !template.contains(PLACEHOLDER) {
        return Ok(template.into());
    }
    let sections = sections(read(transport, within)?);
    let filled = template.replace(PLACEHOLDER, render(&sections).trim_end());
    Ok(filled.into())
}

fn read(transport: &dyn Transport, within: &Scope) -> Result<Facts, String> {
    let run = Run {
        wall: Some(PATIENCE),
        ..Run::captured(SOURCE, SourceOrigin::named("place"))
    };
    let unread = |why: &str| format!("the agent's place could not be read: {}", why.trim_end());
    let ran = match dispatch_to_report(transport, run, &mut (), within) {
        Ok(Report::Ran(ran)) => ran,
        Ok(Report::Static { rendered, .. } | Report::Faulted { rendered, .. }) => {
            return Err(unread(&rendered));
        }
        Ok(Report::Checked { .. }) => return Err(unread("the engine only checked the source")),
        Err(lost) => return Err(unread(&lost.into_disconnect().to_string())),
    };
    let RunResult {
        ending,
        rendered,
        captured,
        ..
    } = ran;
    match ending {
        Ending::Ok(facts) => {
            let warned = captured.map(|captured| captured.stderr.bytes);
            for line in String::from_utf8_lossy(&warned.unwrap_or_default()).lines() {
                ral_core::errln!("exarch: {}", crate::failure::one_line(line));
            }
            Facts::decode(&facts).map_err(|why| unread(&why.to_string()))
        }
        Ending::Err(why) => {
            let advice = if why.reason().cannot_confine() {
                NO_SANDBOX
            } else {
                ""
            };
            Err(format!("{}{advice}", unread(&why.reason().to_string())))
        }
        _ => Err(unread(&rendered)),
    }
}

const NO_SANDBOX: &str = ".\nSo it cannot confine a program, which this `--base` asks for. A \
    container needs `bwrap` in its image, and `--user 1000 --security-opt=unmask=ALL` when it is \
    made; it needs no added capability. Or give `--base dangerous`, where the place itself is \
    the only wall";

fn sections(facts: Facts) -> Vec<(Option<&'static str>, String)> {
    let Facts {
        os,
        user,
        home,
        cwd,
        agents,
        skills,
    } = facts;
    let known = [
        ("os", os),
        ("started in", cwd),
        ("user", user),
        ("home", home),
    ];
    let known: Vec<String> = known
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("- {name}: {value}\n"))
        .collect();
    let mut sections = vec![(Some("Host"), host_body(&known.concat()))];
    if !agents.is_empty() {
        sections.push((Some("Workspace"), agents.join("\n\n")));
    }
    if !skills.is_empty() {
        sections.push((Some("Skills"), skills_section(&skills)));
    }
    sections
}
