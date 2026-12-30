//! In-process ral evaluation against a persistent `Shell`.
//!
//! Each tool call is a top-level run under its engine's session layers, with
//! stdout and stderr captured into buffers rather than streamed: the model
//! reads them back from history, the user sees only what the rail renders.
//! There is no source-level `grant { … }` around the model's body — the
//! boundary is the session's host-installed layers, not surface syntax the
//! model could evade.

pub mod builtins;
pub(crate) mod clip;
pub(crate) mod report;
pub mod surface;

use ral_core::Shell;
use ral_core::data::FOValue;
use ral_core::data::json::write::JsonDialect;
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::shell::runtime::{CapturePolicy, TitlePolicy};
use std::time::Duration;

/// Admission cap on live (`running` or `stopping`) workers per agent, enforced
/// by core at the spawn. A settled entry lingering under retention holds no slot.
pub(crate) const LIVE_WORKER_CAP: usize = 64;

/// Retention bound, in ral calls, on a settled worker's unclaimed result,
/// counted from the per-call sweep in `Agent::ral` that first
/// observes it settled.
pub(crate) const SETTLED_WORKER_RETENTION: u64 = 256;

/// Idle bound, in committed ral calls, on the binding-lease ledger armed on
/// every agent shell: a top-level name unused this long is pruned at the next
/// ready boundary.  Shares its figure with [`SETTLED_WORKER_RETENTION`] — one
/// ral-call clock, two ledgers reading it for their own idle policy.
pub(crate) const BINDING_IDLE_CALLS: u64 = 256;

/// Soft threshold on a session-scope install's `Value::shallow_size`: meeting
/// it queues a `LargeBindingNotice`, a nudge toward a file path over captured
/// bytes, never a fold.
pub(crate) const LARGE_BINDING_BYTES: u64 = 1024 * 1024;

pub(crate) fn arm_session_ledgers(shell: &mut Shell) {
    shell.arm_binding_lease(ral_core::shell::runtime::BindingLease {
        idle_calls: BINDING_IDLE_CALLS,
        large_binding_bytes: LARGE_BINDING_BYTES,
    });
    shell.arm_worker_retention(SETTLED_WORKER_RETENTION);
}

/// The prelude baked into this binary at build time by `build.rs`.
pub static PRELUDE: ral_core::shell::boot::BakedPrelude = ral_core::baked_prelude!();

/// A successful tool run, kept in named pieces so `agent::digest::render` can
/// clip each section against its own cap and one oversized stream cannot crowd
/// out the others.
pub struct ToolResult {
    pub printed: ral_core::Captured,
    /// What ral says of the run, after its stderr.
    pub said: String,
    pub value: Option<String>,
    pub exit: u8,
}

/// Evaluate `cmd` against `transport`, capturing stdout and
/// stderr.  Everything crosses the engine protocol: a `Source` `Run` out, a
/// stream of surface events drained to the bus, one terminal `Report` back.
///
/// `source` names the call's text wherever a position is shown — a
/// diagnostic, a trail site, a worker spawned from it. `host` handles live
/// surface events and enquiries for this dispatch. `aside` is the run's
/// ([`Run::aside`](ral_core::protocol::Run::aside)).
pub(crate) fn run_shell(
    transport: &dyn ral_core::carrier::Transport,
    source: &str,
    cmd: &str,
    timeout_secs: u64,
    host: &mut dyn ral_core::carrier::Host,
    within: Option<&ral_core::process::Scope>,
    aside: bool,
) -> Result<ral_core::protocol::Report, ral_core::carrier::DispatchLoss> {
    // Trace-only timing.
    #[cfg(debug_assertions)]
    let tool_start = std::time::Instant::now();

    use ral_core::protocol::Run;
    use ral_core::source::SourceOrigin;

    let run = Run {
        wall: Some(Duration::from_secs(timeout_secs)),
        cleanup_grace: Duration::from_secs(2),
        worker_cap: Some(LIVE_WORKER_CAP),
        worker_title: TitlePolicy::Required,
        trail: Some(CapturePolicy::Off),
        aside,
        keep_over: Some(clip::STREAM_CAP as u64),
        ..Run::captured(cmd, SourceOrigin::named(source))
    };

    let report = ral_core::carrier::dispatch_to_report(transport, run, host, within);
    #[cfg(debug_assertions)]
    ral_core::dbg_trace!("shell", "eval in {:?}", tool_start.elapsed());
    report
}

/// Print settings for the `VALUE` section: structured values print in ral
/// surface syntax rather than detouring through JSON, so variants stay variants
/// and records stay records.
///
/// `max_string: 0` — no per-string cap here, where the REPL keeps one. A
/// terminal's scarcity is the row, and 72 characters is a row; this reader's
/// scarcity is context, which `max_bytes` already bounds in its own unit, so a
/// second cap in a second unit buys only damage. And the damage is not cosmetic:
/// a nested string here is usually a payload whose *text is its identity* — a
/// `view-hash` row's line, a `grep-files` hit — which `edit-hash` and
/// `edit-replace` both match verbatim, so a line rendered in part is a line that
/// cannot be edited. Spending the byte budget instead costs whole rows, and each
/// container says how many it dropped.
const VALUE_PRINT_PARAMS: PrintParams = PrintParams {
    max_width: 120,
    max_string: 0,
    max_depth: 3,
    min_quote_hashes: 1,
    quote_bytes: true,
    max_bytes: 16 * 1024,
};

/// Render a first-order value as the text the `VALUE` section carries.  A top-level
/// string or byte string is a payload and passes through raw, so file windows,
/// markdown reports, and captured byte text keep their exact lines.
pub(crate) fn ral_value_to_text(value: &FOValue) -> Option<String> {
    let text = payload(value, &VALUE_PRINT_PARAMS)?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// `value` as [`ral_value_to_text`] has it, but whole: for a reader that no context bounds.
/// The depth has a bound still, for each level may be laid out twice.
pub(crate) fn ral_value_whole(value: &FOValue) -> Option<Vec<u8>> {
    let whole = PrintParams {
        max_depth: 16,
        max_bytes: usize::MAX,
        ..VALUE_PRINT_PARAMS
    };
    payload(value, &whole)
}

fn payload(value: &FOValue, params: &PrintParams) -> Option<Vec<u8>> {
    match value {
        FOValue::Unit => None,
        FOValue::String { value } => Some(value.clone().into_bytes()),
        FOValue::Bytes { value } => Some(value.clone()),
        other => Some(pretty_print(other, params).into_bytes()),
    }
}

/// Project a `reply`'s first-order payload to the JSON a user-facing edge (the
/// headless `result`) reads: [`JsonDialect::Conventional`], a variant keyed by
/// its label and bytes in base64.
pub(crate) fn user_json(v: &FOValue) -> String {
    ral_core::data::json::write(
        v,
        serde_json::ser::CompactFormatter,
        JsonDialect::Conventional,
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
