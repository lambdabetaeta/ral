//! Non-interactive execution for script, stdin, and `-c` modes.

use ral_core::carrier::{DispatchLoss, IdentityTransport, Transport as _, dispatch_to_report};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::data::json::{self, write::JsonDialect};
use ral_core::fact::OWN_FAILURE;
use ral_core::io::terminal;
use ral_core::own;
use ral_core::protocol::{Program, Report, Run, RunResult};
use ral_core::shell::runtime::{CapturePolicy, DeferredSink, Surfaced};
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{err, errln};
use serde_json::ser::{CompactFormatter, PrettyFormatter};
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use crate::cli::{BatchOpts, CheckAgainst, RunOpts};
use crate::engine::ENGINE_DEFINITIONS;
use crate::own_failure;
use crate::platform::{local_attach, probe_terminal};
use crate::protocol::boot::{BATCH, Boot, REPL, settle};
use crate::site::{Silent, site};

/// Batch's session sink: a watched worker's lines on stdout.
struct Stdout;

impl DeferredSink for Stdout {
    fn deliver(&self, batch: Vec<Surfaced>) -> std::io::Result<()> {
        // A script's workers are its own: they deliver only a `watch`'s lines.
        for line in batch.iter().filter_map(crate::surface::watch_line) {
            writeln!(std::io::stdout(), "{line}")?;
        }
        Ok(())
    }
}

/// Run the script at `path`.
pub(crate) fn run_file(path: &Path, script_args: Vec<String>, opts: BatchOpts) -> ExitCode {
    let (real, source) = match site!(Silent::CliArgument, own::read_named_source(path)) {
        Ok(source) => source,
        Err(e) => {
            terminal::cmd_error("ral", &e.to_string());
            return own_failure();
        }
    };
    let file = match SourceFile::new(real.as_path().to_path_buf()) {
        Ok(file) => file,
        Err(e) => {
            terminal::cmd_error("ral", &e.to_string());
            return own_failure();
        }
    };
    run_source(&SourceOrigin::File(file), source, script_args, opts)
}

/// Run the script arriving on stdin.
pub(crate) fn run_stdin(run: RunOpts) -> ExitCode {
    use std::io::Read as _;

    let mut source = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut source) {
        terminal::cmd_error("ral", &format!("<stdin>: {e}"));
        return own_failure();
    }
    let batch = BatchOpts {
        run,
        ..BatchOpts::default()
    };
    run_source(&SourceOrigin::named("<stdin>"), source, Vec::new(), batch)
}

/// The `--audit` envelope over an outcome and its unchanged protocol trail
/// (SPEC §21.4).
fn audit_report(outcome: FOValue, trail: Vec<FOValue>, pretty: bool) -> String {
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
    if pretty {
        json::write(&report, PrettyFormatter::new(), JsonDialect::Legible)
    } else {
        json::write(&report, CompactFormatter, JsonDialect::Legible)
    }
}

fn emit_audit_report(outcome: FOValue, trail: Vec<FOValue>, pretty: bool) {
    errln!("{}", audit_report(outcome, trail, pretty));
}

/// Execute `source`, read from `origin`, non-interactively: a script file, or
/// the virtual `<stdin>` or `-c`.
///
/// Boots a `batch` engine, or under `-i --check` a `repl` one, dispatches its
/// boot builtin, then the script; when `--audit` is active, reports the
/// script's run as one report envelope on stderr. `--check` checks without
/// evaluating.
pub(crate) fn run_source(
    origin: &SourceOrigin,
    source: String,
    script_args: Vec<String>,
    opts: BatchOpts,
) -> ExitCode {
    let BatchOpts {
        audit,
        pretty,
        check,
        run: RunOpts {
            recursion_limit,
            capabilities,
        },
    } = opts;
    let capabilities = match Boot::profiles(&capabilities) {
        Ok(capabilities) => capabilities,
        Err(e) => {
            errln!("{e}");
            return own_failure();
        }
    };
    if let Err(e) = ral_core::process::install_handlers() {
        errln!("ral: could not start the thread that hears signals and ended children: {e}");
        return own_failure();
    }
    // Seeds the ANSI color gate, so `_ansi-ok` and the prelude ansi-*
    // constants work in batch too.
    let (_, terminal) = probe_terminal(false);

    let timing = ral_core::host::var_os("RAL_TIMING").is_some();
    let t0 = std::time::Instant::now();
    let tick = |label: &str| {
        if timing {
            errln!(
                "[timing] {label:12} {:.3}ms",
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
    };

    let definition = match check {
        Some(CheckAgainst::Interactive) => REPL,
        Some(CheckAgainst::Batch) | None => BATCH,
    };
    let attach = match local_attach(definition, terminal) {
        Ok(attach) => attach,
        Err(why) => {
            errln!("ral: {why}");
            return own_failure();
        }
    };
    let transport = match IdentityTransport::boot(&ENGINE_DEFINITIONS, attach) {
        Ok(transport) => transport,
        Err(cause) => {
            errln!("ral: {cause}");
            return own_failure();
        }
    };
    let _signals = match transport.control().forward_signals() {
        Ok(signals) => signals,
        Err(e) => {
            errln!("ral: could not start the thread that hears signals: {e}");
            return own_failure();
        }
    };
    transport.set_deferred_sink(Arc::new(Stdout));
    let run = |program, trail| Run {
        trail,
        ..Run::foreground(program, origin.clone())
    };
    let boot = Boot {
        args: script_args,
        no_rc: true,
        recursion_limit,
        capabilities,
    };
    let booted = run(boot.program(), None);
    if let Err(status) = settle(
        dispatch_to_report(&transport, booted, &mut (), None)
            .map_err(DispatchLoss::into_disconnect),
    ) {
        return ExitCode::from(status);
    }
    tick("boot");

    let script = Run {
        last: true,
        ..run(
            if check.is_some() {
                Program::Check(source)
            } else {
                Program::Source(source)
            },
            audit.then_some(CapturePolicy::Bytes),
        )
    };
    let status = dispatch(&transport, script, audit.then_some(pretty));
    tick(if check.is_some() { "check" } else { "evaluate" });
    ExitCode::from(status)
}

/// Dispatch `run` under the mute host and print what it rendered — or, under
/// `--audit` (`Some(pretty)`), its report envelope instead of diagnostics.
/// The run's status.
fn dispatch(transport: &IdentityTransport, run: Run, audit: Option<bool>) -> u8 {
    let report = match dispatch_to_report(transport, run, &mut (), None) {
        Ok(report) => report,
        Err(lost) => {
            errln!("ral: {}", lost.into_disconnect());
            return OWN_FAILURE.get();
        }
    };
    let code = report.code();
    match report {
        Report::Static { rendered, trail } => {
            if let Some(pretty) = audit {
                emit_audit_report(
                    FOValue::Variant {
                        label: "static".into(),
                        payload: Some(
                            FOValue::Map {
                                entries: vec![
                                    ("rendered".into(), rendered.encode()),
                                    ("status".into(), i64::from(code).encode()),
                                ]
                                .into(),
                            }
                            .into(),
                        ),
                    },
                    trail,
                    pretty,
                );
            } else {
                err!("{rendered}");
            }
        }
        Report::Checked { trail } => {
            if let Some(pretty) = audit {
                emit_audit_report(
                    FOValue::Variant {
                        label: "checked".into(),
                        payload: None,
                    },
                    trail,
                    pretty,
                );
            }
        }
        Report::Faulted { rendered, .. } => err!("{rendered}"),
        Report::Ran(RunResult {
            ending,
            rendered,
            trail,
            ..
        }) => {
            if let Some(pretty) = audit {
                // A program reads the record of a failure, not the facts behind it.
                let outcome = ending.map(|v| v, |fact| fact.record(), |cause| cause);
                emit_audit_report(outcome.encode(), trail, pretty);
            } else if !rendered.is_empty() {
                err!("{rendered}");
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::data::datum::tag;
    use ral_core::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};

    #[test]
    fn a_unit_outcome_reads_as_its_tag_alone() {
        let report = |pretty| audit_report(tag("ok", None), Vec::new(), pretty);
        assert_eq!(report(false), r#"{"outcome":{"tag":"ok"},"trail":[]}"#);
        assert_eq!(
            report(true),
            "{\n  \"outcome\": {\n    \"tag\": \"ok\"\n  },\n  \"trail\": []\n}"
        );
    }

    #[test]
    fn a_deep_outcome_renders_on_a_small_stack() {
        on_a_small_stack(|| {
            let report = audit_report(tag("ok", Some(deep_mixed(DEPTH))), Vec::new(), false);
            assert!(report.starts_with(r#"{"outcome":{"tag":"ok","payload":{"duplicate":1,"#));
        });
    }
}
