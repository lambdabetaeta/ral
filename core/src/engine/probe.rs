//! The engine's answers: each [`Probe`] read off the shell, at a run boundary.
//!
//! Every answer is data, rendered here and never a live handle.

use super::Engine;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::{FailureCode as _, Probe};
use crate::process::domain::{self, Session};
use crate::protocol::probe::{BindingRow, CompletionNames, Grants, HandleRow, HandleStatus};
use crate::shell::concurrency::Handle;
use crate::shell::runtime::{Shell, Value, View};

mod fs;

impl Engine {
    /// Read one probe, at a run boundary.
    pub(crate) fn probe(&self, probe: &Probe) -> FOValue {
        answer(&self.shell, probe)
    }
}

/// Answer one probe against `shell`.
pub(crate) fn answer(shell: &Shell, probe: &Probe) -> FOValue {
    match probe {
        Probe::BindingCount => shell.binding_count().encode(),
        Probe::LeasedBindingCount => shell.leased_binding_count().encode(),
        Probe::LargestBindingBytes => shell.largest_binding_shallow_size().encode(),
        Probe::EnvVar(name) => shell.env_var(name).encode(),
        Probe::Cwd => crate::path::utf8(&shell.cwd())
            .ok()
            .map(str::to_owned)
            .encode(),
        Probe::Home => shell.context.home().encode(),
        Probe::BuiltinNames => shell
            .builtin_names()
            .map(str::to_string)
            .collect::<Vec<_>>()
            .encode(),
        Probe::PathBytes(path) => fs::bytes(shell, path).encode(),
        Probe::Workers => shell
            .workers()
            .iter()
            .filter_map(|entry| shell.worker_row(entry))
            .collect::<Vec<_>>()
            .encode(),
        Probe::SessionEnded => shell
            .cancel_handle()
            .cause()
            .map(|cause| cause.failure_code().get())
            .encode(),
        Probe::CompletionNames => completion_names(shell).encode(),
        Probe::Bindings => binding_rows(shell).encode(),
        Probe::PathEntries(dir) => fs::entries(shell, dir).encode(),
        Probe::Grants => Grants::of(&shell.context.grants).encode(),
        Probe::Remnants => domain::session()
            .map_or_else(Vec::new, Session::remnants)
            .encode(),
        Probe::WorkerCount => shell.worker_count().encode(),
        Probe::GrantDepth => (shell.context.grants.len() as u64).encode(),
        Probe::GrantStack => crate::protocol::SealedGrants::seal(&shell.recorded_grants()).encode(),
    }
}

/// Every binding in scope, a shadowed name once.
fn binding_rows(shell: &Shell) -> Vec<BindingRow> {
    shell
        .env
        .fold_union(shell.sig(), |b| {
            let handle = match b.value.view() {
                View::Handle(Handle::Live(h)) => Some(HandleRow {
                    state: h.sample().into(),
                    title: h.title.clone(),
                }),
                View::Handle(Handle::Withheld(title)) => Some(HandleRow {
                    state: HandleStatus::Withheld,
                    title: title.to_string(),
                }),
                _ => None,
            };
            (
                b.scheme.as_deref().map(ToString::to_string),
                preview(&b.value),
                handle,
            )
        })
        .into_iter()
        .map(|(name, (scheme, preview, handle))| BindingRow {
            name,
            scheme,
            preview,
            handle,
        })
        .collect()
}

fn preview(v: &Value) -> String {
    const CAP: usize = 40;
    let s = v.to_string().replace('\n', " ");
    if s.chars().count() <= CAP {
        return s;
    }
    s.chars().take(CAP - 1).chain(['…']).collect()
}

fn completion_names(shell: &Shell) -> CompletionNames {
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names.dedup();
        names
    };
    CompletionNames {
        bindings: sorted(
            shell
                .env
                .fold_union(shell.sig(), |_| ())
                .into_iter()
                .map(|(n, ())| n)
                .collect(),
        ),
        handlers: sorted(shell.handler_names().map(str::to_string).collect()),
    }
}
