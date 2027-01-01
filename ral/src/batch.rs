//! Non-interactive execution for script, stdin, and `-c` modes.

use ral_core::carrier::{Disconnect, DispatchLoss, dispatch_to_report};
use ral_core::data::FOValue;
use ral_core::data::datum::{Datum as _, tag};
use ral_core::data::json::{self, write::JsonDialect};
use ral_core::errln;
use ral_core::fact::OWN_FAILURE;
use ral_core::io::{Sink, say, write_stdout};
use ral_core::own;
use ral_core::process::{
    Ambient, IfIgnored, RootCause, Scope, ScopeNode, SessionScope, hear_signals,
};
use ral_core::protocol::{Ending, Program, Report, Run, RunResult};
use ral_core::shell::runtime::{CapturePolicy, SessionHost, Surfaced};
use ral_core::source::{SourceFile, SourceOrigin};
use serde_json::ser::{CompactFormatter, PrettyFormatter};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use crate::cli::{Audit, BatchOpts, CheckAgainst, Script};
use crate::own_failure;
use crate::platform::{boot_engine, probe_terminal};
use crate::protocol::boot::{BATCH, Boot, REPL, settle};
use crate::site::{Silent, site};

/// Batch's session sink: a watched worker's lines on stdout.
struct Stdout;

impl SessionHost for Stdout {
    fn deliver(&self, scope: &Scope, ev: Surfaced) -> std::io::Result<()> {
        // A script's workers are its own: they deliver only a `watch`'s lines.
        crate::surface::watch_line(&ev)
            .map_or(Ok(()), |line| write_stdout(scope, (line + "\n").as_bytes()))
    }
}

/// Run a script with nobody to converse with: its status.
///
/// Boots a `batch` engine, or under `-i --check` a `repl` one, dispatches its
/// boot hook, then the script, and says on stderr what came of it.
pub(crate) fn run(opts: BatchOpts) -> Result<ExitCode, ExitCode> {
    let (origin, source) = read(opts.script)?;
    let capabilities = Boot::profiles(&opts.run.capabilities).map_err(own_failure)?;
    let start = hear_signals(&ENDING, IfIgnored::Leave)
        .map_err(|e| own_failure(format!("could not take over the signals: {e}")))?;
    // Seeds the ANSI color gate, so `_ansi-ok` and the prelude ansi-*
    // constants work in batch too.
    let (_, terminal) = probe_terminal(false);
    let tick = phase_timer();

    let definition = match opts.check {
        Some(CheckAgainst::Interactive) => REPL,
        Some(CheckAgainst::Batch) | None => BATCH,
    };
    let root = SessionScope::of_process();
    let engine = boot_engine(definition, terminal, root, Arc::new(Stdout))?;
    let dispatch = |run| {
        dispatch_to_report(&engine, run, &mut (), &start).map_err(DispatchLoss::into_disconnect)
    };

    let boot = Boot {
        args: opts.args,
        no_rc: true,
        recursion_limit: opts.run.recursion_limit,
        capabilities,
    };
    let boot = Run::foreground(boot.program(), origin.clone());
    settle(dispatch(boot), &start)?;
    tick("boot");

    let (phase, program) = match opts.check {
        Some(_) => ("check", Program::Check(source)),
        None => ("evaluate", Program::Source(source)),
    };
    let report = dispatch(Run {
        last: true,
        trail: opts.audit.map(|_| CapturePolicy::Bytes),
        ..Run::foreground(program, origin)
    });
    let status = conclude(report, opts.audit, &start);
    tick(phase);
    Ok(ExitCode::from(status))
}

/// What ends a script: its Ctrl-C does, and a signal its parent ignored stays so.
const ENDING: [Ambient; 3] = [
    Ambient::Interrupt,
    Ambient::Root(RootCause::Aborted),
    Ambient::Root(RootCause::Terminated),
];

/// The script's text, and the origin its diagnostics name.
fn read(script: Script) -> Result<(SourceOrigin, String), ExitCode> {
    match script {
        Script::File(path) => {
            let (real, source) =
                site!(Silent::CliArgument, own::read_named_source(&path)).map_err(own_failure)?;
            let file = SourceFile::new(real.as_path().to_path_buf()).map_err(own_failure)?;
            Ok((SourceOrigin::File(file), source))
        }
        Script::Code(code) => Ok((SourceOrigin::named("-c"), code)),
        Script::Stdin => {
            let source = std::io::read_to_string(std::io::stdin())
                .map_err(|e| own_failure(format!("<stdin>: {e}")))?;
            Ok((SourceOrigin::named("<stdin>"), source))
        }
    }
}

/// What tells, under `RAL_TIMING`, how long after this call each phase ended.
fn phase_timer() -> impl Fn(&str) {
    let start = ral_core::host::var_os("RAL_TIMING").map(|_| Instant::now());
    move |phase| {
        if let Some(start) = start {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            errln!("[timing] {phase:12} {ms:.3}ms");
        }
    }
}

/// Say on stderr what came of the script: its status.
fn conclude(report: Result<Report, Disconnect>, audit: Option<Audit>, start: &ScopeNode) -> u8 {
    let (status, said) = match report {
        Ok(report) => {
            // A program may have heard the key that ral did not: the last words
            // are under a stop either way.
            if let Report::Ran(RunResult {
                ending: Ending::Stopped(cause),
                ..
            }) = &report
            {
                start.cancel(*cause);
            }
            (report.code(), told(report, audit))
        }
        Err(cause) => (OWN_FAILURE.get(), format!("ral: {cause}\n")),
    };
    say(start, Sink::Stderr, &said);
    status
}

/// `report`'s diagnostics, or under `--audit` the envelope in their place.
fn told(report: Report, audit: Option<Audit>) -> String {
    let status = i64::from(report.code());
    match (report, audit) {
        (Report::Static { rendered, trail }, Some(layout)) => {
            let refusal = FOValue::Map {
                entries: vec![
                    ("rendered".into(), rendered.encode()),
                    ("status".into(), status.encode()),
                ]
                .into(),
            };
            audit_report(tag("static", Some(refusal)), trail, layout)
        }
        (Report::Checked { trail }, Some(layout)) => {
            audit_report(tag("checked", None), trail, layout)
        }
        (Report::Ran(RunResult { ending, trail, .. }), Some(layout)) => {
            // A program reads the record of a failure, not the facts behind it.
            let outcome = ending.map(|v| v, |fact| fact.record(), |cause| cause);
            audit_report(outcome.encode(), trail, layout)
        }
        (Report::Checked { .. }, None) => String::new(),
        (
            Report::Static { rendered, .. }
            | Report::Faulted { rendered }
            | Report::Ran(RunResult { rendered, .. }),
            _,
        ) => rendered,
    }
}

/// The `--audit` envelope over an outcome and its unchanged protocol trail
/// (SPEC §21.4).
fn audit_report(outcome: FOValue, trail: Vec<FOValue>, layout: Audit) -> String {
    let report = FOValue::Map {
        entries: vec![
            ("outcome".into(), outcome),
            (
                "trail".into(),
                FOValue::List {
                    items: trail.into(),
                },
            ),
        ]
        .into(),
    };
    let written = match layout {
        Audit::Compact => json::write(&report, CompactFormatter, JsonDialect::Legible),
        Audit::Pretty => json::write(&report, PrettyFormatter::new(), JsonDialect::Legible),
    };
    written + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};

    #[test]
    fn a_unit_outcome_reads_as_its_tag_alone() {
        let report = |layout| audit_report(tag("ok", None), Vec::new(), layout);
        assert_eq!(
            report(Audit::Compact),
            concat!(r#"{"outcome":{"tag":"ok"},"trail":[]}"#, "\n")
        );
        assert_eq!(
            report(Audit::Pretty),
            "{\n  \"outcome\": {\n    \"tag\": \"ok\"\n  },\n  \"trail\": []\n}\n"
        );
    }

    #[test]
    fn a_deep_outcome_renders_on_a_small_stack() {
        on_a_small_stack(|| {
            let report = audit_report(
                tag("ok", Some(deep_mixed(DEPTH))),
                Vec::new(),
                Audit::Compact,
            );
            assert!(report.starts_with(r#"{"outcome":{"tag":"ok","payload":{"duplicate":1,"#));
        });
    }
}
