//! Headless frontend: wait for the staged seed's certified reply.
//!
//! The reply goes to stdout; progress, failures, and the run summary go to stderr.

use crate::SessionInfo;
use crate::card::{self, Card, Landed, Mark, Tag, observation_card};
use crate::port::{BusReceiver, Port, Signal, Sink, WORKER_PANIC_PREFIX};
use crate::provider::{Provider, Usage};
use crate::record::fault::Remedy;
use crate::record::{
    self, AgentId, Blocks, Cause, Control, Delta, Member, PostId, Record, Recorded, Status,
    Transient, Unavailable,
};
use crate::shell_eval::user_json;
use ral_core::{data::FOValue, own::OwnDir};
use serde_json::value::RawValue;
use std::io::{self, Write};
use std::time::Instant;

/// What the root agent's output looks like on stdout in headless mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    /// Write the agent's final reply as readable ral text. This is the default.
    Text,
    /// Write one JSON result object after the run ends. It contains the reply,
    /// stop reason, turn count, duration, token use and cost.
    Json,
}

/// The [`Sink`] behind [`Self::run`], accumulating the run's
/// totals for the closing `[done]` line and the deliberate reply.
pub struct Headless<'a> {
    out: &'a mut (dyn Write + Send),
    err: &'a mut (dyn Write + Send),
    /// Fleet usage is read once from the port, never added by the sink.
    usage: Usage,
    root_id: AgentId,
    started: Instant,
    /// Counted, not tracked: a `Forensic::TurnStarted { turn }` names the request's own
    /// id, and a cancelled request retaken names it twice.
    turns: u32,
    last_stop: Option<String>,
    /// The root's deliberate `reply`, kept as a value until the consuming
    /// projection chooses ral text or [`user_json`].
    reply: Option<ral_core::data::FOValue>,
    panicked: bool,
    shell_silent: bool,
    ended_with_newline: bool,
    fold: Blocks,
    seed: Option<Seed>,
    death: Option<(Cause, Vec<String>)>,
}

#[derive(Debug)]
enum Seed {
    Pending(PostId),
    Taken,
    Settled(u64, Status<FOValue>),
    Withdrawn,
}

impl<'a> Headless<'a> {
    /// Narrate `root`'s run onto `out` (the reply) and `err` (everything else).
    pub(crate) fn new(
        root_id: AgentId,
        out: &'a mut (dyn Write + Send),
        err: &'a mut (dyn Write + Send),
    ) -> Self {
        Self {
            out,
            err,
            usage: Usage::default(),
            root_id,
            started: Instant::now(),
            turns: 0,
            last_stop: None,
            reply: None,
            panicked: false,
            shell_silent: false,
            ended_with_newline: false,
            fold: Blocks::default(),
            seed: None,
            death: None,
        }
    }

    /// Follow the exact seed staged by the launcher, without submitting new input.
    ///
    /// # Errors
    /// Returns `Err` unless the seed receives a certified reply that can be written.
    #[allow(
        clippy::too_many_arguments,
        reason = "launch supplies distinct handles and the staged post's identity"
    )]
    pub(crate) fn run(
        mut self,
        port: &Port,
        feed: &BusReceiver,
        info: &SessionInfo<'_>,
        p: &Provider,
        run_dir: &OwnDir,
        seed: PostId,
        format: OutputFormat,
    ) -> Result<(), String> {
        self.seed = Some(Seed::Pending(seed));
        // The account id, not a label: a label is relative to a set this banner
        // does not have, and the id is what `--provider` takes to reproduce the run;
        // `via=` prints what `--via` takes.
        let via = p.via().map_or_default(|via| format!(" via={via}"));
        let _ = writeln!(
            self.err,
            "exarch: provider={} model={}{via} profile={}",
            p.account().id,
            p.model(),
            info.profile
        );
        let mut r = self.attend(feed, port);
        self.usage = port.usage();
        let elapsed = self.started.elapsed();
        // A write failure here (e.g. a closed pipe) must not report as the clean
        // success `r` would otherwise carry — text and JSON both project the same
        // reply the run produced, whether or not the run itself succeeded.
        let write_err = match format {
            OutputFormat::Json => {
                let result = result_json(&self, &r, elapsed);
                writeln!(self.out, "{result}").err()
            }
            OutputFormat::Text => match self.write_reply() {
                Ok(true) if !self.ended_with_newline => {
                    // So the next shell prompt lands at column 1.
                    writeln!(self.out).err()
                }
                Ok(_) => None,
                Err(e) => Some(e),
            },
        };
        if let Some(e) = write_err
            && r.is_ok()
        {
            r = Err(format!("writing reply: {e}"));
        }
        let _ = writeln!(self.err, "Run log: {run_dir}/{}", record::RECORD);
        let _ = writeln!(
            self.err,
            "[done] {} turns · {:.1}s · {}",
            self.turns,
            elapsed.as_secs_f64(),
            self.usage
        );
        r
    }

    fn attend(&mut self, feed: &BusReceiver, port: &Port) -> Result<(), String> {
        let first = feed
            .recv()
            .map_err(|_| "the event feed closed before the root's birth")?;
        match first {
            Signal::Born(id, born) if id == self.root_id && born.parent.is_none() => {}
            _ => return Err("the first signal of a run was not its root's birth".into()),
        }
        while !self.finished() {
            let signal = feed
                .recv()
                .map_err(|_| "the event feed closed before a certified reply")?;
            self.accept(signal);
        }
        self.verdict(|line| port.certify(line))
    }

    fn finished(&self) -> bool {
        matches!(self.seed, Some(Seed::Settled(..) | Seed::Withdrawn)) || self.death.is_some()
    }

    fn verdict(
        &mut self,
        certify: impl FnOnce(u64) -> Result<(), Unavailable>,
    ) -> Result<(), String> {
        let result = match self.seed.take() {
            Some(Seed::Settled(line, status)) => certify(line)
                .map_err(|why| format!("the reply was recorded but could not be certified: {why}"))
                .and_then(|()| match status {
                    Status::Replied(value) => {
                        self.reply = Some(value);
                        Ok(())
                    }
                    Status::Failed(reason) => Err(reason.to_string()),
                    Status::Stopped => Err("the agent was stopped".into()),
                }),
            Some(Seed::Withdrawn) => {
                Err("the staged prompt was withdrawn before it was taken".into())
            }
            _ => Err(self.death.as_ref().map_or_else(
                || "the agent ended without a certified reply".into(),
                |(reason, _)| reason.explain(),
            )),
        };
        let Some((_, failures)) = &self.death else {
            return result;
        };
        match result {
            Ok(()) if failures.is_empty() => Ok(()),
            Ok(()) => Err(failures.join("\n")),
            Err(reason) => Err(std::iter::once(reason.as_str())
                .chain(failures.iter().map(String::as_str).filter(|&f| f != reason))
                .collect::<Vec<_>>()
                .join("\n")),
        }
    }

    /// Write the deliberate reply as ral's existing `VALUE` projection. A
    /// unit reply has no textual projection and therefore writes nothing.
    fn write_reply(&mut self) -> io::Result<bool> {
        let Some(reply) = &self.reply else {
            return Ok(false);
        };
        let Some(text) = crate::shell_eval::ral_value_to_text(reply) else {
            return Ok(false);
        };
        self.out.write_all(text.as_bytes())?;
        self.out.flush()?;
        self.ended_with_newline = text.as_bytes().last() == Some(&b'\n');
        Ok(true)
    }
}

/// Condense a surfaced [`Card`]'s mark tree to stderr lines.  This is only a
/// rendering; the trace keeps the structural fact each card was composed from.
fn card_stderr(card: &Card) -> Vec<String> {
    let mut out = Vec::new();
    for mark in card.marks() {
        match mark {
            Mark::Text { spans } => {
                let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                out.extend(text.lines().map(|l| format!("  {l}")));
            }
            Mark::Measure(m) => out.push(format!("[{}: {}]", m.label, m.readout.plain())),
            Mark::Fields { rows } => {
                for f in rows {
                    out.push(format!("  {}: {}", f.label, f.value.plain()));
                }
            }
            Mark::Diff { path, diff } => {
                out.push(format!("[diff: {path}]"));
                for h in &diff.hunks {
                    for row in &h.rows {
                        let text = row.text();
                        out.push(match row.tag {
                            Tag::Context => format!("    {text}"),
                            Tag::Del => format!("  - {text}"),
                            Tag::Add => format!("  + {text}"),
                        });
                    }
                }
                if diff.cut() > 0 {
                    out.push(format!("  … {} more changed lines", diff.cut()));
                }
            }
            Mark::Raw { bytes } => {
                let text = String::from_utf8_lossy(bytes);
                out.extend(text.lines().map(|l| format!("  {l}")));
            }
        }
    }
    out
}

/// The `--output-format json` result object on stdout.  Field names mirror
/// Claude Code's headless result so a harness can parse either agent
/// identically; `result` diverges in *type* — `string | object | array | null`,
/// so a structured reply is not double-encoded into a JSON string.
fn result_json(h: &Headless, r: &Result<(), String>, elapsed: std::time::Duration) -> String {
    /// The line, its keys in the order harnesses already read.
    #[derive(serde::Serialize)]
    struct Line<'a> {
        r#type: &'static str,
        is_error: bool,
        result: Option<Box<RawValue>>,
        stop_reason: String,
        num_turns: u32,
        duration_ms: u64,
        total_cost_usd: Option<f64>,
        usage: TokenUsage,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<&'a str>,
    }
    #[derive(serde::Serialize)]
    struct TokenUsage {
        input_tokens: u64,
        output_tokens: u64,
        cache_creation_input_tokens: Option<u64>,
        cache_read_input_tokens: Option<u64>,
        unreported_turns: u32,
    }
    let u = &h.usage;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "elapsed-ms fits u64 for any real run"
    )]
    let duration_ms = elapsed.as_millis() as u64;
    let line = Line {
        r#type: "result",
        is_error: r.is_err() || h.panicked,
        result: h.reply.as_ref().map(|reply| {
            RawValue::from_string(user_json(reply)).expect("user JSON is one JSON value")
        }),
        stop_reason: h.last_stop.clone().unwrap_or_else(|| {
            // Neither fallback may default to "completed": a recovered panic
            // leaves no StopReason, and an error with none means the run ended
            // before producing a `reply`.  The `error` field carries the detail.
            if h.panicked {
                "panicked".into()
            } else if r.is_err() {
                "no_reply".into()
            } else {
                "completed".into()
            }
        }),
        num_turns: h.turns,
        duration_ms,
        total_cost_usd: u.exact_dollars(),
        usage: TokenUsage {
            input_tokens: u.input,
            output_tokens: u.output,
            cache_creation_input_tokens: u.cache_creation,
            cache_read_input_tokens: u.cache_read,
            unreported_turns: u.unreported,
        },
        error: r.as_ref().err().map(String::as_str),
    };
    serde_json::to_string(&line)
        .unwrap_or_else(|_| String::from(r#"{"type":"result","is_error":true}"#))
}

impl Sink for Headless<'_> {
    fn fact(&mut self, id: AgentId, rec: &Recorded<Record>) {
        if id != self.root_id {
            return;
        }
        self.step(rec);
        match (&self.seed, rec.value()) {
            (Some(Seed::Pending(seed)), Record::Control(Control::Taken { posts }))
                if posts.iter().any(|post| post == seed) =>
            {
                self.seed = Some(Seed::Taken);
            }
            (Some(Seed::Pending(seed)), Record::Control(Control::Withdrawn { posts }))
                if posts.iter().any(|post| post == seed) =>
            {
                self.seed = Some(Seed::Withdrawn);
            }
            (Some(Seed::Taken), Record::Control(Control::Status { status })) => {
                self.seed = Some(Seed::Settled(rec.locus().seq().commit(), status.clone()));
            }
            _ => {}
        }
    }

    fn transient(&mut self, id: AgentId, t: &Transient) {
        if id != self.root_id
            && !matches!(
                t,
                Transient::Fault { .. } | Transient::Elided { .. } | Transient::Died { .. }
            )
        {
            return;
        }
        match t {
            Transient::StopReason(raw) => {
                self.last_stop = Some(raw.clone());
                let _ = writeln!(self.err, "[stop: {raw}]");
            }
            Transient::Fault { text } | Transient::Elided { text } => {
                let _ = writeln!(self.err, "{text}");
            }
            Transient::Died { reason, failures } => {
                if id == self.root_id {
                    self.panicked |= matches!(reason, Cause::Panicked(_));
                    self.death = Some((reason.clone(), failures.clone()));
                }
            }
            Transient::Resources { card, .. } => {
                for line in card_stderr(card) {
                    let _ = writeln!(self.err, "{line}");
                }
            }
            Transient::ShellSilent(silent) => {
                if std::mem::replace(&mut self.shell_silent, *silent) != *silent {
                    let _ = writeln!(
                        self.err,
                        "[{}]",
                        if *silent {
                            "the agent's shell is silent; waiting for it"
                        } else {
                            "the agent's shell is heard again"
                        }
                    );
                }
            }
            // The stream boundary retires a live edge nothing here holds, and
            // the turn it closes is counted off `Forensic::TurnStarted` instead.
            Transient::Boundary
            | Transient::ExchangeEnded
            | Transient::Token(_)
            | Transient::Thinking(_)
            | Transient::State(_) => {}
        }
    }
}

impl Headless<'_> {
    /// Step the root's fold and print what the step added: a block opened, a
    /// member joined to the tail, an effect joined to its call.  A block
    /// *grown* is prose or reasoning, the two lanes this projection draws
    /// nothing for at all, and a patched call's line count reaches stderr
    /// through no line either.
    fn step(&mut self, rec: &Recorded<Record>) {
        let mut fold = std::mem::take(&mut self.fold);
        match fold.step(rec).0 {
            Delta::Opened | Delta::Joined | Delta::Cleared => {
                if let Some(block) = fold.blocks().back() {
                    self.print_block(block.kind());
                }
            }
            Delta::Observed(at) => {
                if let Some(effect) = fold.observed(at) {
                    self.print_card(&observation_card(&Landed::Effect(effect.clone())));
                }
            }
            Delta::Grew | Delta::Patched(_) | Delta::Rewound | Delta::Quiet => {}
        }
        self.fold = fold;
    }

    /// One fold block, projected onto stderr as a rendering chosen fresh
    /// each time from the block kinds this frontend's own memo holds.
    ///
    /// A burst or a run of changes reads as its last member, the one the step
    /// added.
    fn print_block(&mut self, kind: &record::BlockKind) {
        use record::BlockKind as K;
        match kind {
            K::Burst(burst) => match burst.members().last() {
                Some(Member::Call(call)) => {
                    self.print_call(call.tool(), Some(call.intent()), call.cmd());
                }
                Some(Member::Turn(turn)) => self.print_turn(*turn),
                Some(Member::Thinking(_)) | None => {}
            },
            K::Tool { tool, cmd } => self.print_call(tool, None, cmd),
            // A stderr line has no rail hue and no column budget, so an act
            // wears the same `[tool: …]` shape a call does.
            K::HarnessCall {
                verb,
                subject,
                payload,
                ..
            } => {
                let _ = writeln!(self.err, "[tool: {verb}]");
                if let Some(s) = subject {
                    let _ = writeln!(self.err, "  {s}");
                }
                for line in payload.lines() {
                    let _ = writeln!(self.err, "  {line}");
                }
            }
            // Sub-agent tokens never reach `out`.
            K::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => {
                let took =
                    crate::card::elapsed_phrase(std::time::Duration::from_millis(*elapsed_ms));
                let _ = match outcome {
                    Status::Replied(()) => {
                        writeln!(self.err, "[agent {name} replied after {took}]")
                    }
                    Status::Failed(reason) => {
                        writeln!(self.err, "[agent {name} failed after {took}: {reason}]")
                    }
                    Status::Stopped => {
                        writeln!(self.err, "[agent {name} stopped after {took}]")
                    }
                };
            }
            K::Error { text } => {
                if text.starts_with(WORKER_PANIC_PREFIX) {
                    self.panicked = true;
                }
                let _ = writeln!(self.err, "error: {text}");
            }
            K::SystemNote { text } => {
                let _ = writeln!(self.err, "{text}");
            }
            K::ProviderError { error } => self.print_readout(&record::fault::Readout::fatal(error)),
            K::Stalled { error } => self.print_readout(&record::fault::Readout::stall(error)),
            K::Observation { landed } => self.print_card(&observation_card(landed)),
            K::Changes { changes, .. } => {
                if let Some(change) = changes.last() {
                    self.print_card(&card::change_card(change));
                }
            }
            K::Card { card } => self.print_card(card),
            K::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => {
                let elapsed = elapsed_ms.map(std::time::Duration::from_millis);
                let _ = writeln!(
                    self.err,
                    "{}",
                    card::settled_text(*id, title, elapsed, outcome)
                );
            }
            K::Context { rows } => {
                self.print_card(&record::context_rows_card(rows));
            }
            K::Turn { id } => self.print_turn(*id),
            K::Copied { span } => {
                let _ = writeln!(self.err, "{}", record::copied_line(*span));
            }
            K::Rewound { anchor } => {
                let _ = writeln!(self.err, "[rewound to turn {anchor}]");
            }
            K::Cleared => {
                let _ = writeln!(self.err, "[cleared]");
            }
            K::Prompt { .. } | K::Answer { .. } | K::Cancelled | K::Aside => {}
        }
    }

    fn print_call(&mut self, tool: &str, intent: Option<&str>, cmd: &str) {
        let _ = writeln!(self.err, "[tool: {tool}]");
        for line in intent.into_iter().flat_map(str::lines).chain(cmd.lines()) {
            let _ = writeln!(self.err, "  {line}");
        }
    }

    fn print_turn(&mut self, turn: u64) {
        self.turns += 1;
        let _ = writeln!(self.err, "[turn {turn}]");
    }

    fn print_card(&mut self, card: &Card) {
        for line in card_stderr(card) {
            let _ = writeln!(self.err, "{line}");
        }
    }

    /// A provider failure's [`record::fault::Readout`] as plain stderr lines,
    /// following [`card_stderr`]'s `Mark::Fields` convention (`  label: value`).
    /// A multi-line value (`prettify` can produce one) keeps its two-space
    /// indent on continuation lines, so it never reads as a new field.
    fn print_readout(&mut self, readout: &record::fault::Readout) {
        let _ = writeln!(self.err, "error: {}", readout.headline);
        for f in &readout.fields {
            let value = match &f.datum {
                record::fault::Datum::Text(text) => text.clone(),
                record::fault::Datum::Seconds(secs) => crate::clock::hms(*secs),
            };
            let mut lines = value.split('\n');
            let first = lines.next().unwrap_or("");
            let _ = writeln!(self.err, "  {}: {first}", f.label);
            // Deeper than a label line: a `key: value` continuation from a
            // pretty-printed body must not read as the next field.
            for line in lines {
                let _ = writeln!(self.err, "    {line}");
            }
        }
        for remedy in &readout.remedies {
            let hint = match remedy {
                Remedy::Reroute => {
                    "rerun with --model to pick a model or endpoint with a larger window"
                }
                Remedy::RaiseMaxTokens => {
                    "rerun with --max-tokens N, or split the turn into smaller writes"
                }
                Remedy::SignIn => "replace the key, or run `exarch login <service>` for a sign-in",
            };
            let _ = writeln!(self.err, "  hint: {hint}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
