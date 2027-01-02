//! Prompt-box slash commands — registry, routing, and handlers.

use std::fmt::Write;
use std::path::PathBuf;

use super::App;
use super::app::{CommandCtx, Handoff, Overlay};
use super::block::Chrome;
use super::board::BoardOverlay;
use super::export::export_to;
use super::gesture::Toast;
use super::login;
use super::model_picker::pick_model;
use super::prompt::editor::completion::Candidate;
use super::providers;
use super::resume;
use super::rewind;
use crate::account_store::AccountStore;
use crate::card::{Card, Field, FieldVal, Mark, Readout, Span};
use crate::launcher::NO_MODEL;
use crate::provider::ProviderSource;
use crate::provider::allowance::{Allowance, Consumption, Scope};
use crate::record::UserMessage;
use crate::window::accounts::answer;
use crate::window::{AgentCommand, Question};
use jiff::Timestamp;
use ral_core::environ::EnvVars;

/// A command's trailing argument.
pub(super) enum Arg {
    No,
    Optional(&'static str),
    Required(&'static str),
}

pub(super) struct Spec {
    pub(super) name: &'static str,
    pub(super) aliases: &'static [&'static str],
    pub(super) arg: Arg,
    pub(super) help: &'static str,
    /// Builds the command from its argument, already checked against `arg`.
    command: fn(&str) -> Command,
}

impl Spec {
    /// Its name, its argument and its aliases.
    fn label(&self) -> String {
        let mut label = self.name.to_string();
        if let Arg::Optional(hint) | Arg::Required(hint) = self.arg {
            let _ = write!(label, " {hint}");
        }
        if !self.aliases.is_empty() {
            let _ = write!(label, " ({})", self.aliases.join(", "));
        }
        label
    }
}

/// The slash commands as a Markdown list.
#[cfg(test)]
pub(crate) fn listed() -> String {
    COMMANDS.iter().fold(String::new(), |mut list, c| {
        let _ = writeln!(list, "- `{}`: {}", c.label(), c.help);
        list
    })
}

/// The name asked for a new agent, if one is.
fn named(argument: &str) -> Option<String> {
    (!argument.is_empty()).then(|| argument.to_owned())
}

/// The slash commands, in `/help` order: the one list behind the highlight,
/// the completion, the listing and the routing.
const COMMANDS: &[Spec] = &[
    Spec {
        name: "/help",
        aliases: &[],
        arg: Arg::No,
        help: "List the available commands.",
        command: |_| Command::Help,
    },
    Spec {
        name: "/legend",
        aliases: &[],
        arg: Arg::No,
        help: "Decode the rail, bars, grain, and inks.",
        command: |_| Command::Legend,
    },
    Spec {
        name: "/thinking",
        aliases: &[],
        arg: Arg::No,
        help: "Collapse or expand thinking, on screen and to come.",
        command: |_| Command::Thinking,
    },
    Spec {
        name: "/stop",
        aliases: &[],
        arg: Arg::No,
        help: "Stop the work in hand, as Esc does.",
        command: |_| Command::Stop,
    },
    Spec {
        name: "/clear",
        aliases: &[],
        arg: Arg::No,
        help: "Begin afresh: the conversation, the shell and this agent's helpers go.",
        command: |_| Command::Agent(AgentCommand::Clear),
    },
    Spec {
        name: "/copy",
        aliases: &[],
        arg: Arg::No,
        help: "Copy the reply that the transcript ends with.",
        command: |_| Command::Copy,
    },
    Spec {
        name: "/export",
        aliases: &[],
        arg: Arg::Required("<path>"),
        help: "Write this tab's transcript to a new text file.",
        command: |a| Command::Export(a.to_owned()),
    },
    Spec {
        name: "/model",
        aliases: &[],
        arg: Arg::No,
        help: "Switch the model or provider.",
        command: |_| Command::Model,
    },
    Spec {
        name: "/login",
        aliases: &[],
        arg: Arg::No,
        help: "Sign in to a plan: ChatGPT, Codex or Grok.",
        command: |_| Command::Login,
    },
    Spec {
        name: "/providers",
        aliases: &[],
        arg: Arg::No,
        help: "Manage providers: API keys, custom endpoints, plan sign-ins.",
        command: |_| Command::Providers,
    },
    Spec {
        name: "/limits",
        aliases: &[],
        arg: Arg::No,
        help: "Show what is left of each subscription's ration.",
        command: |_| Command::Limits,
    },
    Spec {
        name: "/board",
        aliases: &[],
        arg: Arg::Optional("[#theme|id]"),
        help: "Read the agents' message board, private posts too.",
        command: |a| Command::Board(a.into()),
    },
    Spec {
        name: "/new",
        aliases: &[],
        arg: Arg::Optional("[name]"),
        help: "Start another agent, which knows nothing; Tab reaches it.",
        command: |a| Command::Agent(AgentCommand::New { name: named(a) }),
    },
    Spec {
        name: "/branch",
        aliases: &[],
        arg: Arg::Optional("[name]"),
        help: "Start another agent with this one's conversation and a fresh shell.",
        command: |a| Command::Agent(AgentCommand::Branch { name: named(a) }),
    },
    Spec {
        name: "/dismiss",
        aliases: &[],
        arg: Arg::No,
        help: "End the shell and background jobs of this agent and its helpers. Each keeps its \
               conversation, and writing to it wakes it. The first agent stays.",
        command: |_| Command::Dismiss,
    },
    Spec {
        name: "/focus",
        aliases: &[],
        arg: Arg::Required("<name>"),
        help: "Show the tab of a live agent, a dismissed one too.",
        command: |a| Command::Focus(a.to_owned()),
    },
    Spec {
        name: "/context",
        aliases: &[],
        arg: Arg::No,
        help: "Survey the model context without changing it.",
        command: |_| Command::Agent(AgentCommand::Context),
    },
    Spec {
        name: "/rewind",
        aliases: &[],
        arg: Arg::No,
        help: "Pick a prompt to go back to; descendants and the shell are untouched.",
        command: |_| Command::Rewind,
    },
    Spec {
        name: "/status",
        aliases: &[],
        arg: Arg::No,
        help: "Show chat size, background tasks, scheduled prompts, memory and disk usage.",
        command: |_| Command::Status,
    },
    Spec {
        name: "/resume",
        aliases: &[],
        arg: Arg::No,
        help: "Take up an earlier exarchate of this folder; `d` quits one that lives.",
        command: |_| Command::Resume,
    },
    Spec {
        name: "/detach",
        aliases: &[],
        arg: Arg::No,
        help: "Leave the exarchate to go on; `exarch attach` comes back to it.",
        command: |_| Command::Detach,
    },
    Spec {
        name: "/quit",
        aliases: &["/exit"],
        arg: Arg::No,
        help: "Quit the exarchate; `--resume` restores it.",
        command: |_| Command::Quit,
    },
];

/// A typed command, ready to run.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Command {
    Help,
    Legend,
    Thinking,
    Stop,
    Copy,
    Export(String),
    Model,
    Limits,
    Board(String),
    Login,
    Providers,
    /// Sent to the focused agent as it is.
    Agent(AgentCommand),
    Dismiss,
    Focus(String),
    Rewind,
    Status,
    Resume,
    Detach,
    Quit,
}

/// Once the stores are read anew, here and by the exarchate, open what changes the accounts, on the
/// machine that keeps them.
fn change_accounts(
    app: &mut App,
    ctx: &CommandCtx<'_>,
    open: fn(&mut App, &ProviderSource, &AccountStore),
) {
    let provider_source = match ctx.provider_source {
        Ok(provider_source) => provider_source,
        Err(why) => return app.push_error(app.tabs.focused(), why),
    };
    let Some(stores) = provider_source.stores().cloned() else {
        return open(app, provider_source, ctx.account_store);
    };
    // A yes in this window may have added a provider.
    (ctx.reread)();
    let account_store = ctx.account_store.clone();
    let opened = app.overlay_gen;
    // The exarchate's own reading waits for none of this window's.
    app.window.accounts(None);
    let read = move || account_store.refresh(&stores.store);
    app.work(read, move |app, ctx, unread| {
        match unread {
            Ok(unread) => app.report_store_errors(unread),
            Err(why) => return app.push_error(app.tabs.focused(), &why),
        }
        if let Ok(provider_source) = ctx.provider_source
            && app.overlay_gen == opened
        {
            // It would take the keys of a prompt that is being typed.
            if app.prompt_state.is_idle() {
                open(app, provider_source, ctx.account_store);
            } else {
                let ready = "the accounts are read: give the command again to change them";
                app.push_note(app.tabs.focused(), ready);
            }
        }
    });
}

/// The command a token names, by its own name or by one of its aliases.
fn by_token(token: &str) -> Option<&'static Spec> {
    COMMANDS
        .iter()
        .find(|c| c.name == token || c.aliases.contains(&token))
}

/// The command named by `trimmed`'s first token, with the trimmed remainder as
/// its argument.  An argument-less command matches only when typed alone, so
/// `/copy this` declines and the line proceeds to the model as a prompt.
pub(super) fn lookup_command(trimmed: &str) -> Option<(&'static Spec, &str)> {
    let (head, rest) = split_head(trimmed);
    let spec = by_token(head)?;
    if matches!(spec.arg, Arg::No) && !rest.is_empty() {
        return None;
    }
    Some((spec, rest))
}

/// Whether `word` has a command's form: a `/` and the characters a command name
/// is spelled with, so a path of two steps or a file with a dot is none.
fn is_command_word(word: &str) -> bool {
    word.strip_prefix('/').is_some_and(|rest| {
        rest.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// Command names and aliases that fuzzy-match `line`, best first. A bare `/` matches all names.
/// A space ends the popup: what follows is an argument, which the registry cannot complete.
///
/// An alias stands for itself — accepting one from `/ex` yields `/exit`, not
/// the `/quit` it routes to — and the trailing argument rides the display
/// alone, so the user types the space that separates it from the command.
/// The registry's `help` line rides the detail column, likewise never spliced.
pub(super) fn command_candidates(line: &str) -> Vec<Candidate> {
    if !is_command_word(line) {
        return Vec::new();
    }
    let tokens = COMMANDS.iter().flat_map(|spec| {
        let names = std::iter::once(&spec.name).chain(spec.aliases);
        names.map(move |&token| (token, spec))
    });
    ral_core::text::rank_by(line, tokens, |&(token, _)| token)
        .into_iter()
        .map(|(token, spec)| Candidate {
            display: match spec.arg {
                Arg::Optional(hint) | Arg::Required(hint) => format!("{token} {hint}"),
                Arg::No => token.to_string(),
            },
            detail: spec.help,
            replacement: token.to_string(),
        })
        .collect()
}

/// Whether `text` names a command — the prompt-box highlight, run through
/// [`lookup_command`] so the highlight and the dispatch cannot disagree.
pub(super) fn is_slash_command(text: &str) -> bool {
    lookup_command(text.trim()).is_some()
}

/// Split off the first whitespace-delimited token — the head/rest shape
/// [`lookup_command`] parses into.
pub(super) fn split_head(trimmed: &str) -> (&str, &str) {
    match trimmed.split_once(char::is_whitespace) {
        Some((h, r)) => (h, r.trim()),
        None => (trimmed, ""),
    }
}

/// The head token when it has a command's form and names none — a typo like
/// `/bogus`, unlike `/copy this`, whose trailing text makes it a deliberate
/// fall-through to the model.
pub(super) fn unrecognized_command(trimmed: &str) -> Option<&str> {
    let head = trimmed.split_whitespace().next()?;
    (head != "/" && is_command_word(head) && by_token(head).is_none()).then_some(head)
}

/// Resolve a typed `/export` path, which no shell read: expand a `~`/`xdg:` head, then anchor a
/// still-relative path at the launch `cwd` rather than the process's own.
pub(super) fn resolve_export_path(arg: &str, cwd: &ral_core::path::CwdPath) -> PathBuf {
    ral_core::path::Resolver::at(&EnvVars::new(), cwd)
        .anchor(&ral_core::path::expand_typed(arg, &EnvVars::new()))
        .into_inner()
}

/// The registry as a framed card: one `(command, gloss)` row per entry, so the
/// listing is one block with the card's own column alignment rather than a
/// column of notes.
pub(super) fn cmd_help(app: &mut App) {
    let rows = COMMANDS
        .iter()
        .map(|c| Field {
            label: c.label(),
            value: FieldVal::inline(vec![Span::plain(c.help)]),
        })
        .collect();
    let card = Card(vec![Mark::heading("commands"), Mark::Fields { rows }]);
    app.push_chrome(app.tabs.focused(), Chrome::Framed(card));
}

pub(super) fn cmd_legend(app: &mut App) {
    app.push_chrome(app.tabs.focused(), Chrome::Legend);
}

/// Flip the disclosure of deliberation everywhere at once: one setting, so a
/// group already on screen and one that arrives an hour from now read alike.
/// The repaint is the answer; no note restates it.
pub(super) fn cmd_thinking(app: &mut App) {
    app.tabs.toggle_thinking();
}

/// Copy the latest reply, as raw markdown, to the clipboard; only over OSC 52
/// does a long one arrive tail-first, announced.  The outcome is a corner
/// toast, as a drag-selection's copy is: a copy is a gesture on the transcript,
/// not an event in it.
pub(super) fn cmd_copy(app: &mut App) {
    let id = app.tabs.focused();
    let line = match app.copy_line() {
        Ok(line) => line,
        Err(why) => return app.push_error(id, &why),
    };
    let reply = app.latest_reply();
    if reply.is_empty() {
        return app.push_error(id, "no reply to copy yet");
    }
    let toast = Toast::Reply(reply.lines().count());
    app.copy_certified(line, reply, toast);
}

/// Render the focused tab's transcript to `arg`, never over an existing file.
pub(super) fn cmd_export(app: &mut App, arg: &str, ctx: &CommandCtx<'_>) {
    let id = app.tabs.focused();
    // It reads over a stream of its own, and would wait for that here.
    if let Some(lost) = app.window.lost_link() {
        let why = format!("nothing was exported: {lost}");
        return app.push_error(id, &why);
    }
    let dest = resolve_export_path(arg, ctx.cwd);
    let exported = app
        .tabs
        .focused_scrollback()
        .ok_or_else(|| std::io::Error::other("no recorded transcript is available"))
        .and_then(|sb| export_to(ctx.dial, id, sb.last_line(), &dest));
    match exported {
        Ok(()) => app.push_note(
            id,
            &format!(
                "exported transcript to {}",
                ral_core::path::shown_at_home(&dest)
            ),
        ),
        Err(e) => app.push_error(id, &e.to_string()),
    }
}

/// Attach to the live tab named `arg`. The name resolves, but nothing is
/// renewed: attention alone must not keep a child alive.
pub(super) fn cmd_focus(app: &mut App, arg: &str) {
    let id = app.tabs.focused();
    if let Some(target) = app.tabs.by_name(arg, |id| app.window.lives(id)) {
        return app.tabs.set_focus(target);
    }
    let log = app.window.log();
    let hidden = |id| app.window.lives(id) && log.dismissed(id);
    let dismissed = app.tabs.names(hidden).collect::<Vec<_>>().join(", ");
    let mut why = format!("no live tab named {arg}");
    if !dismissed.is_empty() {
        let _ = write!(why, ". Dismissed: {dismissed}");
    }
    app.push_error(id, &why);
}

/// Ask the exarchate about its accounts, or, before there is one, this computer's own; for the
/// `number`, see [`App::answered`].
pub(super) fn ask(app: &mut App, ctx: &CommandCtx<'_>, number: u64, question: Question) {
    if app.window.started() {
        return app.window.ask(number, question);
    }
    let launcher = ctx
        .launcher
        .expect("it opened a window without an exarchate");
    let (stores, jobs) = (launcher.stores.clone(), app.jobs.clone());
    let account_store = ctx.account_store.clone();
    let read = move || {
        let reread = |store: &_| {
            let unread = account_store.refresh(store);
            let _ = jobs.send(Box::new(move |app, _| app.report_store_errors(unread)));
        };
        answer(&stores, question, reread, |answer| {
            let _ = jobs.send(Box::new(move |app, _| app.answered(number, answer)));
        });
    };
    app.work(read, |app, _, read| {
        if let Err(why) = read {
            app.push_error(app.tabs.focused(), &why);
        }
    });
}

/// One section per account — its label as the heading — over its rows.
///
/// Unmetered accounts draw no section; when every account is one, the card
/// names them in a sentence rather than reading as a claim of no limit.
pub(super) fn limits_card(readings: &[(String, Result<Vec<Allowance>, String>)]) -> Card {
    let now = Timestamp::now();
    if readings
        .iter()
        .all(|(_, r)| matches!(r, Ok(rows) if rows.is_empty()))
    {
        let names = readings
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let sentence = if readings.is_empty() {
            "there are no accounts to check for a ration".to_string()
        } else {
            format!(
                "none of {names} publishes a ration: /limits reports usage windows and spending budgets"
            )
        };
        return Card(vec![
            Mark::heading("limits"),
            Mark::Text {
                spans: vec![Span::plain(sentence)],
            },
        ]);
    }
    let mut marks = vec![Mark::heading("limits")];
    for (label, reading) in readings {
        let mark = match reading {
            Ok(allowances) if allowances.is_empty() => continue,
            Ok(allowances) => {
                let mut sorted: Vec<&Allowance> = allowances.iter().collect();
                sorted.sort_by_key(|a| match a.scope {
                    Scope::Window(window) => (window.is_none(), window),
                    Scope::Budget { .. } => (true, None),
                });
                Mark::Fields {
                    rows: sorted.iter().map(|a| allowance_field(a, now)).collect(),
                }
            }
            Err(reason) => Mark::Text {
                spans: vec![Span::plain(reason)],
            },
        };
        if marks.len() > 1 {
            marks.push(Mark::Text {
                spans: vec![Span::plain("")],
            });
        }
        marks.push(Mark::heading(label));
        marks.push(mark);
    }
    Card(marks)
}

/// Undisclosed denominators read as percentages; disclosed counts stay exact.
fn allowance_field(a: &Allowance, now: Timestamp) -> Field {
    let value = match a.used {
        Consumption::Fraction(_) => FieldVal::Readout(Readout {
            value: a.percent().unwrap_or_default().into(),
            max: Some(100),
            unit: Some("% used".into()),
        }),
        Consumption::Spent { .. } => FieldVal::inline(vec![Span::plain(a.figure_text())]),
    };
    Field {
        label: a.label_at(now),
        value,
    }
}

/// The one submit path for every tab: parse once, then act on the parse and the
/// focused tab.  A plain line is posted to the focused tab's agent.  Errors land
/// on the focused tab, where the user typed.
pub(super) fn route_submit(text: String, app: &mut App, ctx: &CommandCtx<'_>) -> Option<Handoff> {
    let trimmed = text.trim();
    let focused = app.tabs.focused();
    match lookup_command(trimmed) {
        Some((spec, arg)) => match spec.arg {
            Arg::Required(hint) if arg.is_empty() => {
                app.push_error(focused, &format!("usage: {} {hint}", spec.name));
            }
            _ => return run((spec.command)(arg), app, ctx),
        },
        // A typo is not a prompt in disguise: say so rather than mail it to the
        // model as one.
        None if let Some(head) = unrecognized_command(trimmed) => {
            app.push_error(focused, &format!("unknown command: {head} (see /help)"));
        }
        None => {
            // Only here, for a command leaves the pictures in the box.
            let message = UserMessage {
                text,
                pictures: std::mem::take(&mut app.prompt_state.pictures),
            };
            if app.window.started() {
                // The exarchate refuses a line whose agent has ended, and it comes back.
                app.window.post(focused, message);
            } else {
                app.push_error(focused, &format!("Your message waits. {NO_MODEL}"));
                app.waiting.push(message);
            }
        }
    }
    None
}

/// Act on a well-formed command.  A view command (`/help`, `/legend`, `/copy`,
/// `/export`, `/thinking`) is this window's own, `/export` dialling the exarchate
/// for its copy, so it runs here on the UI thread; `/quit` and `/detach` leave the frontend, the first having asked the
/// exarchate to end. An [`AgentCommand`] is sent there for the focused agent.  `/rewind` is both: its
/// picker runs here, and the choice is sent there.
fn run(command: Command, app: &mut App, ctx: &CommandCtx<'_>) -> Option<Handoff> {
    let sessionless = matches!(
        command,
        Command::Model
            | Command::Limits
            | Command::Login
            | Command::Providers
            | Command::Help
            | Command::Legend
            | Command::Stop
            | Command::Resume
            | Command::Quit
    );
    if !app.window.started() && !sessionless {
        app.push_error(app.tabs.focused(), NO_MODEL);
        return None;
    }
    match command {
        Command::Focus(name) => cmd_focus(app, &name),
        Command::Thinking => cmd_thinking(app),
        Command::Stop => {
            app.stop_focused();
        }
        Command::Dismiss => app.window.dismiss(app.tabs.focused()),
        Command::Help => cmd_help(app),
        Command::Legend => cmd_legend(app),
        Command::Copy => cmd_copy(app),
        Command::Export(path) => cmd_export(app, &path, ctx),
        Command::Model | Command::Limits | Command::Board(_)
            if app.window.lost_link().is_some() =>
        {
            app.push_error(app.tabs.focused(), "not asked: there is no link");
        }
        // Its choice would be refused.
        Command::Model | Command::Rewind if app.window.log().dismissed(app.tabs.focused()) => {
            let name = app.tabs.focused_name();
            let why = format!("`{name}` was dismissed: write to it to wake it");
            app.push_error(app.tabs.focused(), &why);
        }
        Command::Model => pick_model(app, ctx),
        Command::Limits => {
            let tab = app.tabs.focused();
            app.awaiting.push(tab);
            ask(app, ctx, tab.get(), Question::Limits);
        }
        Command::Board(asked) => match BoardOverlay::open(&asked) {
            Ok(board) => app.open(Overlay::Board(board)),
            Err(why) => app.push_error(app.tabs.focused(), &why),
        },
        Command::Login => change_accounts(app, ctx, |app, _, _| login::login(app)),
        Command::Providers => change_accounts(app, ctx, providers::providers),
        Command::Detach | Command::Resume
            if app.window.log().said()
                && let Some(why) = &app.window.info().alone =>
        {
            let refusal = format!(
                "no window could come back to this exarchate, so it is not left ({why}): /quit \
                 ends it"
            );
            app.push_error(app.tabs.focused(), &refusal);
        }
        Command::Detach => return Some(Handoff::Detach),
        Command::Quit => {
            if app.window.quit() {
                return Some(Handoff::Quit);
            }
            let untold =
                "the exarchate could not be told to end: there is no link. /detach leaves it";
            app.push_error(app.tabs.focused(), untold);
        }
        Command::Rewind => rewind::rewind(app),
        Command::Resume => resume::resume(app, ctx),
        Command::Agent(command) => app.post_command(command),
        Command::Status => app.post_command(AgentCommand::Status {
            window: ral_core::process::own_memory(),
        }),
    }
    None
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
