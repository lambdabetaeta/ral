//! The session card, which opens a view of a run.

use super::{Card, Field, FieldVal, Mark, Role, Span as CardSpan};
use crate::SessionInfo;
use ral_core::path::shown_at_home;
use std::path::PathBuf;

const VERSION: &str = env!("RAL_VERSION");

/// The startup metadata matrix.  Hue is spent only where it names something:
/// paths carry Path, a `dangerous` profile alarms, quantities stay plain ink.
pub(crate) fn session_card(s: &SessionInfo<'_>, not_given: &[String]) -> Card {
    let mut rows = vec![
        meta_field("version", vec![CardSpan::new(Role::Strong, VERSION)]),
        meta_field(
            "cwd",
            vec![CardSpan::new(Role::Path, shown_at_home(s.folder))],
        ),
    ];
    if let Some(at) = s.at {
        rows.push(meta_field("at", vec![CardSpan::new(Role::Strong, at)]));
    }

    // Provider, model and context window are absent by design: the status bar
    // carries them live and repaints on `/model` (`render::draw`).
    let profile_role = if s.sandbox.base == "dangerous" {
        Role::Bad
    } else {
        Role::Strong
    };
    rows.push(meta_field(
        "profile",
        vec![CardSpan::new(profile_role, &s.sandbox.base)],
    ));

    rows.push(meta_field(
        "extend",
        match &s.sandbox.extend {
            Some(read) => vec![CardSpan::new(Role::Path, shown_at_home(&read.path))],
            None => vec![CardSpan::new(Role::Muted, "none")],
        },
    ));

    rows.push(meta_field(
        "restrict",
        if s.sandbox.restrict.is_empty() {
            vec![CardSpan::new(Role::Muted, "none")]
        } else {
            vec![CardSpan::new(
                Role::Path,
                join_paths(s.sandbox.restrict.iter().map(|read| &read.path)),
            )]
        },
    ));

    // Under `dangerous` neither file's grant holds.
    let held = (s.sandbox.base != "dangerous" && !s.config.is_empty())
        .then(|| join_paths(s.config.iter().map(|read| &read.path)));
    // The warning takes a line of its own, clear of the paths.
    let newline = if held.is_some() { "\n" } else { "" };
    let config: Vec<_> = (held
        .map(|paths| CardSpan::new(Role::Path, paths))
        .into_iter())
    .chain((s.differs.as_ref()).map(|why| CardSpan::plain(format!("{newline}{why}"))))
    .collect();
    if !config.is_empty() {
        rows.push(meta_field("config", config));
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "byte count of system prompt; display only"
    )]
    let system_size = s.system_size as f64;
    let sz = format!("{:.1} KiB", system_size / 1024.0);
    let mut sys_val = vec![CardSpan::plain(sz), CardSpan::new(Role::Muted, " · ")];
    if s.system_files.is_empty() {
        sys_val.push(CardSpan::new(Role::Muted, "default"));
    } else {
        sys_val.push(CardSpan::new(Role::Path, join_paths(s.system_files)));
    }
    rows.push(meta_field("system prompt", sys_val));
    if !not_given.is_empty() {
        let names = CardSpan::plain(not_given.join(", "));
        rows.push(meta_field("not given", vec![names]));
    }

    Card(vec![Mark::Fields { rows }])
}

fn meta_field(label: &str, value: Vec<CardSpan>) -> Field {
    Field {
        label: label.to_string(),
        value: FieldVal::inline(value),
    }
}

fn join_paths<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> String {
    paths
        .into_iter()
        .map(shown_at_home)
        .collect::<Vec<_>>()
        .join(", ")
}
