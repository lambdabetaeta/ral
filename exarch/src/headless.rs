//! Headless frontend: wait for the staged seed's certified reply.
//!
//! The reply goes to stdout; the answers, progress, failures, and the run
//! summary go to stderr.

use crate::SessionInfo;
use crate::agent_directory::{AgentDirectory, LiveUpdate, SentStates, WORKER_PANIC_PREFIX};
use crate::card::{self, FileDiff, Mark, Tag, observation_card};
use crate::provider::{ModelSelection, StopReason, Usage, notable_stop};
use crate::record::fault::Remedy;
use crate::record::{
    self, AgentId, Blocks, Cause, Commit, Control, Delta, Event, Forensic, Ledger, Member, PostId,
    Record, Recorded, Status, Transcript, Unavailable,
};
use crate::shell_eval::user_json;
use ral_core::{data::FOValue, own::OwnDir};
use serde_json::value::RawValue;
use std::io::{self, BufRead as _, BufReader, Write};
use std::time::Instant;

/// Stdout format for the root agent's reply in headless mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    /// The agent's final reply, as readable ral text.
    Text,
    /// One JSON object once the agent has replied: the reply, stop reason,
    /// turn count, duration, token use and cost.
    Json,
}

/// What [`Self::run`] has printed of the run, its totals for the closing `[done]` line, and the
/// deliberate reply.
pub struct Headless<'a> {
    out: &'a mut (dyn Write + Send),
    err: &'a mut (dyn Write + Send),
    /// The answer prefix printed to stderr. Without a terminal, print only whole answers.
    printed: Option<String>,
    /// Whether `err` stands inside a line.
    mid_line: bool,
    /// Fleet usage is read once from the agent directory, never added up here.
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
    fold: Blocks,
    seed: Seed,
}

/// What has become of the seed.
#[derive(Debug)]
enum Seed {
    Pending(PostId),
    Taken,
    /// The line, the status, and whether the run is over: a reply's batch goes on after it.
    Settled(u64, Status<FOValue>, bool),
    Withdrawn,
    /// The root died first: why, and what went wrong in that.
    Orphaned(Cause, Vec<String>),
}

impl<'a> Headless<'a> {
    /// Narrate the root's run onto `out` (the reply) and `err` (everything else), until it has
    /// answered the staged `seed`.
    pub(crate) fn new(
        root_id: AgentId,
        seed: PostId,
        out: &'a mut (dyn Write + Send),
        err: &'a mut (dyn Write + Send),
        terminal: bool,
    ) -> Self {
        Self {
            out,
            err,
            printed: terminal.then(String::new),
            mid_line: false,
            usage: Usage::default(),
            root_id,
            started: Instant::now(),
            turns: 0,
            last_stop: None,
            reply: None,
            panicked: false,
            shell_silent: false,
            fold: Blocks::default(),
            seed: Seed::Pending(seed),
        }
    }

    /// Follow the exact seed staged by the launcher, without submitting new input.
    ///
    /// # Errors
    /// Returns `Err` unless the seed receives a certified reply that can be written.
    pub(crate) fn run(
        mut self,
        directory: &AgentDirectory,
        info: &SessionInfo<'_>,
        selected: Option<&ModelSelection>,
        not_given: &[String],
        run_dir: &OwnDir,
        format: OutputFormat,
    ) -> Result<(), String> {
        // The account id, not a label: a label is relative to a set this banner
        // does not have, and the id is what `--provider` takes to reproduce the run;
        // `via=` prints what `--via` takes.
        if let Some(selected) = selected {
            let via = (selected.via.as_ref()).map_or_default(|via| format!(" via={via}"));
            self.note(format_args!(
                "exarch: provider={} model={}{via} profile={}",
                selected.account, selected.model, info.sandbox.base
            ));
        }
        if !not_given.is_empty() {
            let names = not_given.join(", ");
            self.note(format_args!("exarch: not given: {names}"));
        }
        let mut r = self.attend(directory);
        self.usage = directory.usage();
        let elapsed = self.started.elapsed();
        // stderr and stdout may be one screen.
        self.end_line();
        // A write failure here (e.g. a closed pipe) must not report as the clean
        // success `r` would otherwise carry — text and JSON both project the same
        // reply the run produced, whether or not the run itself succeeded.
        let write_err = match format {
            OutputFormat::Json => {
                let result = result_json(&self, &r, elapsed);
                writeln!(self.out, "{result}").err()
            }
            OutputFormat::Text => match self.write_reply() {
                Ok(true) => {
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
        self.note(format_args!("Record: {run_dir}/{}", record::RECORD));
        self.note(format!(
            "[done] {} turns · {:.1}s · {}",
            self.turns,
            elapsed.as_secs_f64(),
            self.usage
        ));
        r
    }

    /// Print the root's lines since the run began, and what its agents do meanwhile, until the
    /// seed's fate is known.
    fn attend(&mut self, directory: &AgentDirectory) -> Result<(), String> {
        let live = directory.live();
        let begun = live.begun().commit;
        let unread = |why: io::Error| format!("the run's log cannot be read: {why}");
        let mut log = BufReader::new(directory.record().map_err(unread)?);
        let (mut ledger, mut sent) = (Ledger::new(), SentStates::default());
        while !self.finished() {
            let (written, updates, death) = live
                .wait(None, |state| {
                    let updates = state.agents.changed(&mut sent);
                    let death = state.agents.death(self.root_id);
                    let news = state.reach.written > ledger.written() || !updates.is_empty();
                    news.then_some((state.reach.written, updates, death))
                })
                .expect("a wait without a deadline ends only in a find");
            // Lines first: what streams at this look follows all of them.
            while !self.finished() && ledger.written() < written {
                let mut line = Vec::new();
                log.read_until(b'\n', &mut line).map_err(unread)?;
                let commits = ledger.read(&line, |_, _| {}).map_err(unread)?;
                for commit in commits.iter().filter(|commit| commit.number() > begun) {
                    self.commit(commit);
                }
            }
            for update in updates {
                self.hear(update);
            }
            if let Some(death) = death {
                self.die(death);
            }
        }
        self.verdict(|line| directory.certify(line))
    }

    /// Step over the rows of `commit`, if it is the root's.
    fn commit(&mut self, commit: &Commit) {
        if commit.agent() == self.root_id {
            for rec in commit.records() {
                self.fact(rec);
            }
        }
    }

    fn fact(&mut self, rec: &Recorded<Record>) {
        self.step(rec);
        match (&self.seed, rec.value()) {
            (Seed::Pending(seed), Record::Control(Control::Taken { posts }))
                if posts.iter().any(|post| post == seed) =>
            {
                self.seed = Seed::Taken;
            }
            (Seed::Pending(seed), Record::Control(Control::Withdrawn { posts }))
                if posts.iter().any(|post| post == seed) =>
            {
                self.seed = Seed::Withdrawn;
            }
            (Seed::Taken, Record::Control(Control::Status { status })) => {
                let over = !matches!(status, Status::Replied(_));
                self.seed = Seed::Settled(rec.locus().seq().commit(), status.clone(), over);
            }
            _ => {}
        }
        match rec.value() {
            Record::Transcript(Transcript::AssistantMessage { stop_reason, .. }) => {
                let notable = |raw: &String| notable_stop(&StopReason::from(raw.clone()));
                self.last_stop = stop_reason.clone().filter(notable);
                self.over();
            }
            Record::Control(Control::JobSettled { .. }) => self.over(),
            Record::Forensic(Forensic::Error { text }) if text.starts_with(WORKER_PANIC_PREFIX) => {
                self.panicked = true;
                self.over();
            }
            // Text printed until now is of an attempt that broke.
            Record::Forensic(Forensic::TurnStarted { .. } | Forensic::Retried { .. }) => {
                if let Some(printed) = &mut self.printed {
                    printed.clear();
                }
            }
            _ => {}
        }
    }

    /// Print what an agent does that no line says.
    fn hear(&mut self, update: LiveUpdate) {
        let (answer, vitals) = (update.answer, update.vitals);
        // What the root does once the seed's fate is known is of another job.
        if update.agent == self.root_id && !self.finished() {
            if let Some(mut printed) = self.printed.take() {
                // What is not kept is of an attempt that broke.
                if answer.keep < printed.len() {
                    printed.clear();
                    self.end_line();
                }
                printed.push_str(&answer.add);
                self.put(&answer.add);
                self.printed = Some(printed);
            }
            let silent = vitals.silent.is_some();
            if std::mem::replace(&mut self.shell_silent, silent) != silent {
                self.note(if silent {
                    "[the agent's shell is silent; waiting for it]"
                } else {
                    "[the agent's shell is heard again]"
                });
            }
        }
        // Told but once, for it comes with its agent's death, the last that is heard of it.
        if let Some(fault) = vitals.fault {
            self.note(fault);
        }
    }

    /// Once the seed's fate is known, the root's death is no part of the verdict.
    fn die(&mut self, (reason, failures): (Cause, Vec<String>)) {
        match self.seed {
            Seed::Pending(_) | Seed::Taken => self.seed = Seed::Orphaned(reason, failures),
            _ => self.over(),
        }
    }

    fn over(&mut self) {
        if let Seed::Settled(.., over) = &mut self.seed {
            *over = true;
        }
    }

    fn finished(&self) -> bool {
        !matches!(
            self.seed,
            Seed::Pending(_) | Seed::Taken | Seed::Settled(.., false)
        )
    }

    fn verdict(
        &mut self,
        certify: impl FnOnce(u64) -> Result<(), Unavailable>,
    ) -> Result<(), String> {
        match &self.seed {
            Seed::Settled(line, status, _) => {
                certify(*line).map_err(|why| {
                    format!("the reply was recorded but could not be certified: {why}")
                })?;
                match status {
                    Status::Replied(value) => {
                        self.reply = Some(value.clone());
                        Ok(())
                    }
                    Status::Failed(reason) => Err(reason.to_string()),
                    Status::Stopped => Err("the agent was stopped".into()),
                }
            }
            Seed::Withdrawn => Err("the staged prompt was withdrawn before it was taken".into()),
            Seed::Orphaned(reason, failures) => {
                self.panicked |= matches!(reason, Cause::Panicked(_));
                let reason = reason.explain();
                let mut lines = failures.clone();
                lines.retain(|line| *line != reason);
                lines.insert(0, reason);
                Err(lines.join("\n"))
            }
            Seed::Pending(_) | Seed::Taken => unreachable!("the seed is attended to its fate"),
        }
    }

    /// Write the deliberate reply whole, a string or bytes as they are, and
    /// report whether it still owes a newline, as text does.  A unit reply writes nothing.
    fn write_reply(&mut self) -> io::Result<bool> {
        let Some(reply) = &self.reply else {
            return Ok(false);
        };
        let Some(text) = crate::shell_eval::ral_value_whole(reply) else {
            return Ok(false);
        };
        self.out.write_all(&text)?;
        self.out.flush()?;
        Ok(!matches!(reply, FOValue::Bytes { .. }) && !text.ends_with(b"\n"))
    }
}

/// Condense a card's mark tree to stderr lines.  This is only a rendering; the
/// trace keeps the structural fact each card was composed from.
fn card_stderr(marks: &[Mark]) -> Vec<String> {
    let mut out = Vec::new();
    for mark in marks {
        match mark {
            Mark::Text { spans } => {
                let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                out.extend(text.lines().map(|l| format!("  {l}")));
            }
            Mark::Measure(m) => out.push(format!("[{}: {}]", m.label, m.readout.plain())),
            Mark::Fields { rows } => {
                for f in rows {
                    // Continuations go deeper, so none reads as the next field.
                    let value = f.value.plain().replace('\n', "\n    ");
                    out.push(format!("  {}: {value}", f.label));
                }
            }
            Mark::Diff(FileDiff { path, diff }) => {
                out.push(format!("[diff: {path}]"));
                for (i, h) in diff.hunks.iter().enumerate() {
                    if i > 0 {
                        out.push("    …".into());
                    }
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
                let text = String::from_utf8_lossy(&bytes.0);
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
            // leaves no stop reason, and an error with none means the run ended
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

impl Headless<'_> {
    /// Step the root's fold and print what the step added: blocks opened, a
    /// member joined to the tail, an effect joined to its call.  Reasoning is
    /// not drawn, and a patched call's line count reaches stderr
    /// through no line.
    fn step(&mut self, rec: &Recorded<Record>) {
        let mut fold = std::mem::take(&mut self.fold);
        match fold.step(rec).0 {
            Delta::Opened(n) => {
                let first = fold.blocks().len().saturating_sub(n);
                for block in fold.blocks().range(first..) {
                    self.print_block(block.kind());
                }
            }
            // A rewind cuts first and opens its event after.
            Delta::Joined | Delta::Cleared | Delta::Rewound => {
                if let Some(block) = fold.blocks().back() {
                    self.print_block(block.kind());
                }
            }
            Delta::Observed(at) => {
                if let Some(effect) = fold.observed(at) {
                    self.print_marks(observation_card(effect).marks());
                }
            }
            Delta::Patched(_) | Delta::Quiet => {}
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
                Some(Member::Call(call)) => self.print_call(Some(call.intent()), call.cmd()),
                Some(Member::Turn(turn)) => self.print_turn(*turn),
                Some(Member::Thinking(_)) | None => {}
            },
            K::Tool { cmd } => self.print_call(None, cmd),
            K::Event(event)
            | K::Prompt {
                arrival: Some(event),
                ..
            } => self.print_event(event),
            K::Effect(effect) => self.print_marks(observation_card(effect).marks()),
            K::Changes { changes, .. } => {
                if let Some(change) = changes.last() {
                    self.print_marks(card::change_card(change).marks());
                }
            }
            K::Card { card } => self.print_marks(card.marks()),
            K::Turn { id } => self.print_turn(*id),
            K::Answer { text } => self.print_answer(text),
            K::Prompt { .. } | K::Aside => {}
        }
    }

    /// The prose whole, or what is left of it if its start has streamed.
    fn print_answer(&mut self, text: &str) {
        let printed = self.printed.as_mut().map_or_default(std::mem::take);
        let rest = text.strip_prefix(&printed).unwrap_or_else(|| {
            self.end_line();
            text
        });
        self.put(rest);
        self.end_line();
    }

    fn put(&mut self, text: &str) {
        let _ = write!(self.err, "{text}");
        if !text.is_empty() {
            self.mid_line = !text.ends_with('\n');
        }
    }

    fn end_line(&mut self) {
        if std::mem::take(&mut self.mid_line) {
            let _ = writeln!(self.err);
        }
    }

    /// A line of its own.
    fn note(&mut self, line: impl std::fmt::Display) {
        self.end_line();
        let _ = writeln!(self.err, "{line}");
    }

    fn print_call(&mut self, intent: Option<&str>, cmd: &str) {
        let mut mark = "▸";
        for line in intent.into_iter().flat_map(str::lines).chain(cmd.lines()) {
            self.note(format_args!("{mark} {line}"));
            mark = " ";
        }
    }

    fn print_turn(&mut self, turn: u64) {
        self.turns += 1;
        self.note(format_args!("[turn {turn}]"));
    }

    fn print_marks(&mut self, marks: &[Mark]) {
        for line in card_stderr(marks) {
            self.note(line);
        }
    }

    /// An event's mark and head, what is beneath it, and its remedy.
    fn print_event(&mut self, event: &Event) {
        let head: String = event.head.iter().map(|span| span.text.as_str()).collect();
        self.note(format_args!("{} {head}", event.sign.glyph()));
        self.print_marks(&event.beneath);
        if let Some(remedy) = event.remedy {
            let hint = match remedy {
                Remedy::Reroute => {
                    "rerun with --model to pick a model or endpoint with a larger window"
                }
                Remedy::RaiseMaxTokens => {
                    "rerun with --max-tokens N, or split the turn into smaller writes"
                }
                Remedy::SignIn => "replace the key, or run `exarch login <service>` for a sign-in",
                Remedy::AskAgain => {
                    "once the service answers, resume this exarchate with --resume and a prompt"
                }
            };
            self.note(format_args!("  hint: {hint}"));
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
