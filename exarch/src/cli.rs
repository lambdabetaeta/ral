//! Command-line surface: clap's parse of argv, and the seed prompt resolved
//! out of `--prompt`/`--file`.  The system prompt is built by
//! `prompt::assemble`.

use crate::exarchate::IdleLimit;
use crate::headless::OutputFormat;
use crate::place;
use crate::prompt::EditScheme;
use crate::record::ShellLocation;
use crate::site::{Silent, site};
use clap::error::ErrorKind;
use clap::parser::ValueSource;
use clap::{ArgGroup, ArgMatches, Args, CommandFactory, FromArgMatches as _, Parser, Subcommand};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::ffi::OsString;
use std::io::{self, IsTerminal as _, Read as _};

const ABOUT: &str = concat!(
    "A coding agent whose only tool is the ral shell.\n\n",
    "Plain `exarch` begins an exarchate in this folder and opens a window on it. An exarchate is ",
    "an exarch process with its agents and the record of their work. Once you have said something ",
    "to it, it outlives its window: `exarch attach` comes back to it while it lives, and ",
    "`--resume` after it has ended. `/quit` ends it.",
);

const EXAMPLES: &str = "\
Examples:
  exarch                                          Begin an exarchate in this folder, with a window
  exarch attach ral                               Come back to the one that lives in the folder ral
  exarch --resume                                 Take up the one used here last, even if it ended
  exarch --model MODEL --prompt 'Why is CI red?'  One question from a script; the reply on stdout
  exarch --base read-only                         Let the agent look, writing only to scratch space
  exarch --vm                                     Work in a virtual machine that shares this folder";

// Clap shows headings in the order that it first meets them, and `-h` and `-V` above them all.
const MODEL: &str = "Model";
const MAY: &str = "What the agent may do";
const WHERE: &str = "Where the agent works";
const BACK: &str = "Coming back";
const ALONE: &str = "Without a window";
const OTHER: &str = "Other";

/// All flags are long-form only: short letters would collide, and there are
/// few enough to spell out.
#[derive(Parser, Debug)]
#[command(
    version = env!("RAL_VERSION"),
    about = ABOUT,
    long_about = None,
    after_help = EXAMPLES,
    args_conflicts_with_subcommands = true,
    group(
        ArgGroup::new("headless_mode")
            .args(["headless", "prompt"])
            .multiple(true)
    )
)]
// Each bool is a switch of its own.
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    #[command(flatten)]
    pub launch: Launch,
    /// Answer this prompt without a window; implies `--headless`, unless `--detach` is given.
    #[arg(long, conflicts_with_all = ["file", "carry_on"], help_heading = ALONE)]
    pub prompt: Option<String>,
    /// Work without a window, on `--prompt`, `--file` or `--resume --continue`.
    ///
    /// The reply goes to standard output, and progress, with what the agent says on the way, to
    /// standard error. It ends once the agent has replied.
    #[arg(long, help_heading = ALONE)]
    pub headless: bool,
    /// Format of the result.
    #[arg(
        long = "output-format",
        value_name = "FORMAT",
        value_enum,
        default_value_t = OutputFormat::Text,
        requires = "headless_mode",
        help_heading = ALONE
    )]
    pub output_format: OutputFormat,

    /// Edit prompts with vi keys, starting in insert mode.
    #[arg(long = "vi", conflicts_with_all = ["headless_mode", "detach"], help_heading = OTHER)]
    pub vi: bool,

    /// Begin an exarchate without a window, and print its name.
    ///
    /// `--prompt` or `--file` is its first message, and with no model saved for this folder it
    /// needs `--model`. It ends by `/quit` or `exarch quit`, or once idle.
    #[arg(long, conflicts_with_all = ["headless", "output_format"], help_heading = ALONE)]
    pub detach: bool,

    /// Be the exarchate whose first window is on stdin and stdout.
    #[arg(long, hide = true, conflicts_with_all = ["prompt", "file", "headless"])]
    pub serve: bool,

    /// The starting process will send a detached exarchate its first message.
    #[arg(long, hide = true, requires_all = ["serve", "detach"])]
    pub words_follow: bool,
}

/// Model options for the exarchate. One resumed from the menu takes none of them from its launch.
#[derive(Args, Debug, Default)]
pub struct ModelFlags {
    /// The model to start on; by default, this folder's last.
    ///
    /// It is saved for this folder's next start. With nothing saved, a window waits for `/model`,
    /// and a start without a window is refused. A resumed exarchate keeps its own unless you name
    /// one.
    #[arg(long, help_heading = MODEL)]
    pub model: Option<String>,
    /// The provider or signed-in account to use.
    ///
    /// A service such as `anthropic`, an account ID, or an account as `exarch accounts` lists it.
    /// Without `--model`, this folder's last model is taken if it ran there, and otherwise a window
    /// waits for `/model`.
    #[arg(long, help_heading = MODEL)]
    pub provider: Option<String>,
    /// Reasoning effort: auto, zero, low, med (the default), high, xhigh or max.
    #[arg(long = "effort", value_name = "RUNG", help_heading = MODEL)]
    pub effort: Option<String>,
    /// Limit each request's output tokens; by default, the model's own limit holds.
    ///
    /// Not sent to a service that you pay by a plan.
    #[arg(long = "max-tokens", value_name = "N", help_heading = MODEL)]
    pub max_tokens: Option<u32>,
    /// The upstreams that may serve `--model` on a routing service.
    ///
    /// Endpoint tags as `OpenRouter` lists them, such as `deepinfra/fp8`, comma-separated and most
    /// preferred first. A request that none can serve fails rather than go elsewhere. The tags are
    /// saved with the model.
    #[arg(
        long,
        value_name = "TAGS",
        value_parser = crate::provider::UpstreamList::parse,
        requires = "model",
        help_heading = MODEL
    )]
    pub via: Option<crate::provider::UpstreamList>,
    /// A model that agents may start others on: NAME=MODEL.
    ///
    /// Repeat it for more roles. An agent started on `role 'NAME'` runs on MODEL, with this
    /// launch's `--effort` and `--max-tokens`; others run on the model of the agent that started
    /// them. Roles are not saved: a resumed exarchate needs them again.
    #[arg(
        long,
        value_name = "NAME=MODEL",
        value_parser = crate::provider::roles::binding,
        conflicts_with = "chat",
        help_heading = MODEL
    )]
    pub role: Vec<(String, String)>,
    /// A role's account, as for `--provider`: NAME=ACCOUNT.
    #[arg(
        long = "role-provider",
        value_name = "NAME=ACCOUNT",
        value_parser = crate::provider::roles::binding,
        conflicts_with = "chat",
        help_heading = MODEL
    )]
    pub role_provider: Vec<(String, String)>,
    /// A role's upstreams: NAME=TAGS, with TAGS as for `--via`.
    #[arg(
        long = "role-via",
        value_name = "NAME=TAGS",
        value_parser = crate::provider::roles::via_binding,
        conflicts_with = "chat",
        help_heading = MODEL
    )]
    pub role_via: Vec<(String, crate::provider::UpstreamList)>,
}

/// The flags of every exarchate, whether a window or none begins it.
#[derive(Args, Debug)]
// Each bool is its own switch, not a field of some bundle worth grouping.
#[allow(clippy::struct_excessive_bools)]
pub struct Launch {
    #[command(flatten)]
    pub on: ModelFlags,
    /// The permissions to start from; by default `reasonable`.
    ///
    /// `reasonable` suits everyday work, `edit-only` allows edits, but no git and no toolchains,
    /// `read-only` writes only to scratch space, `minimal` allows system tools, the working folder
    /// and the network, and `confined` is an offline build jail. The last four withhold the GPU,
    /// except on Windows. `dangerous` restricts nothing: use it only where something else, such as
    /// a container, is the boundary. Where files are restricted the agent cannot reach exarch's
    /// credentials or the `--extend` and `--restrict` files, and where commands are it cannot run
    /// exarch. A resumed exarchate keeps its own unless you name one.
    ///
    /// The default is `reasonable` with what your `config.ral` and the project's approved
    /// `.exarch/config.ral` allow and deny. Another base stands beside that, and only what both
    /// allow is allowed. Under `dangerous` neither file's grant holds, and with `--vm` only what
    /// they deny.
    #[arg(long = "base", value_name = "NAME", help_heading = MAY)]
    pub base: Option<String>,
    /// Add a ral file's allowances and exclusions to the base permissions.
    ///
    /// It is applied before any `--restrict`, and never found by itself. An allowance only adds,
    /// and an exclusion always wins.
    #[arg(long = "extend", value_name = "FILE", help_heading = MAY)]
    pub extend: Option<std::path::PathBuf>,
    /// Narrow the permissions with a ral file; repeat it for more.
    ///
    /// The agent may do only what every file allows, each read as if alone on the base. A program
    /// that a file names under `run` becomes readable for that file alone.
    #[arg(long = "restrict", value_name = "FILE", help_heading = MAY)]
    pub restrict: Vec<std::path::PathBuf>,
    /// Ask again about the project's `config.ral`, if you said no to what it says.
    #[arg(long, help_heading = MAY)]
    pub ask: bool,

    /// Run the agent's shell in an isolated Linux virtual machine.
    ///
    /// Each `--folder`, or else this folder, is shared into it, and there the agent holds its
    /// `--base` permissions. A resumed exarchate gets a new machine, with only what the shared
    /// folders hold. It needs a Mac with Apple silicon, or Windows with its Hypervisor Platform.
    /// Not with `--extend` or `--restrict`.
    #[arg(long = "vm", conflicts_with_all = ["chat", "extend", "restrict"], help_heading = WHERE)]
    pub vm: bool,

    /// Share a folder into the virtual machine, read-only with `:ro` after it.
    ///
    /// Repeat it for more; none may hold another. Write a folder whose name ends in `:ro` with a
    /// `/` after it.
    #[arg(
        long = "folder",
        value_name = "PATH[:ro]",
        value_parser = parse_folder_spec,
        help_heading = WHERE
    )]
    pub folders: Vec<(std::path::PathBuf, bool)>,

    /// Run the agent's shell at a place that a config file declares.
    ///
    /// A container or another Linux machine, declared under `places` with the command that runs
    /// exarch there, which must be this version. The agent starts in its `cwd` with its `--base`
    /// permissions; your keys and the record stay here. Where no sandbox can be built, give the
    /// container `--user 1000 --security-opt=unmask=ALL` and `bwrap`, or use `--base dangerous`.
    /// Not with `--extend` or `--restrict`.
    #[arg(
        long = "at",
        value_name = "NAME",
        conflicts_with_all = ["vm", "chat", "extend", "restrict"],
        help_heading = WHERE
    )]
    pub at: Option<String>,

    /// Come back to the exarchate used here last, or to the one named.
    ///
    /// Name another by its `record.jsonl`, or the folder that holds it. One that lives gets a
    /// window as it is, and flags that would change it are refused. One that has ended is restored,
    /// quiesced until `--continue`, `--prompt` or `--file` gives it work. It keeps its model,
    /// folders and permissions, whatever its `--extend` and `--restrict` files now say, unless you
    /// give `--base`, but takes what the config files say as it now is. A chat, a place or a
    /// machine needs `--chat`, `--at` or `--vm` again.
    #[arg(long, value_name = "EXARCHATE", num_args = 0..=1, help_heading = BACK)]
    #[allow(
        clippy::option_option,
        reason = "clap distinguishes absent, bare, and targeted resume"
    )]
    pub resume: Option<Option<std::path::PathBuf>>,
    /// With `--resume`, let your interrupted agents carry on.
    ///
    /// No shell command is run again. With `--headless`, exactly one open agent must answer to you,
    /// and it must have been interrupted.
    #[arg(
        long = "continue",
        requires = "resume",
        conflicts_with = "file",
        help_heading = BACK
    )]
    pub carry_on: bool,
    /// How long an exarchate lasts with no window and nothing to do.
    ///
    /// `5m`, `48h`, `7d` or `never`; by default `exarchate-idle` in a `config.ral`, or else 7 days.
    /// Work, a waiting message, a booked wakeup, a background command or an agent that listens is
    /// something to do. Not with `--headless`, nor with `--prompt` but for `--detach`: those end
    /// with the reply.
    #[arg(long, value_name = "DURATION", help_heading = BACK)]
    pub exarchate_idle: Option<IdleLimit>,

    /// Read the opening prompt from a file, with a window or without.
    #[arg(long, help_heading = ALONE)]
    pub file: Option<std::path::PathBuf>,

    /// Talk with the model alone, with no tools and no agent instructions.
    ///
    /// The provider's own web search stays, unless the permissions withhold the network. A chat is
    /// recorded like any exarchate.
    #[arg(long = "chat", conflicts_with = "system_files", help_heading = OTHER)]
    pub chat: bool,
    /// Replace the default persona with the text of these files.
    ///
    /// Repeat it to join files in order. Only the persona goes: the instructions on ral, editing,
    /// tools, tasks, the workspace and skills stay.
    #[arg(long = "system", value_name = "FILE", help_heading = OTHER)]
    pub system_files: Vec<std::path::PathBuf>,
    /// Edit tool to teach.
    ///
    /// Both tools stay: this changes only what the agent is taught.
    #[arg(
        long = "edit",
        value_name = "METHOD",
        value_enum,
        default_value_t = EditScheme::Hash,
        conflicts_with = "chat",
        help_heading = OTHER
    )]
    pub edit: EditScheme,
    /// How long an agent that another started may stay quiesced or dismissed before it ends.
    ///
    /// `5m`, `48h`, `7d` or `never`; by default `agent-idle` in a `config.ral`, or else 5 hours.
    #[arg(long, value_name = "DURATION", help_heading = OTHER)]
    pub agent_idle: Option<IdleLimit>,

    /// Also offer the `thinking` relay — an experiment, so kept off `--help`.
    #[arg(long = "thinking-tool", hide = true, conflicts_with = "chat")]
    pub thinking_tool: bool,
}

impl Launch {
    pub(crate) fn location(&self) -> ShellLocation {
        ShellLocation::of(self.at.as_ref(), self.vm, !self.chat)
    }
}

impl Cli {
    /// The command line that `matches` holds.
    ///
    /// # Errors
    /// It is refused for what clap cannot be told: `--prompt` is without a window or, with
    /// `--detach`, begins what outlives it.
    pub(crate) fn of(matches: &ArgMatches) -> Result<Self, clap::Error> {
        let cli = Self::from_arg_matches(matches)?;
        let refused = |why| Err(Self::command().error(ErrorKind::ArgumentConflict, why));
        if cli.is_headless() && cli.launch.chat {
            return refused(
                "the argument '--chat' begins a chat, which '--prompt' and '--headless' only do \
                 with '--detach'",
            );
        }
        if cli.is_headless() && cli.launch.exarchate_idle.is_some() {
            return refused(
                "the argument '--exarchate-idle <DURATION>' says how long an exarchate waits for a \
                 window; without '--detach', '--prompt' and '--headless' begin one that ends with \
                 its reply",
            );
        }
        Ok(cli)
    }

    /// Whether this invocation uses the one-shot frontend.
    pub(crate) fn is_headless(&self) -> bool {
        !self.detach && (self.headless || self.prompt.is_some())
    }
}

/// What `--help` prints, of `exarch` and then of each subcommand it lists.
#[cfg(test)]
pub(crate) fn manual() -> String {
    let mut exarch = Cli::command();
    // So that each subcommand's usage begins with `exarch`.
    exarch.build();
    let own = exarch.render_long_help().to_string();
    let listed = exarch
        .get_subcommands_mut()
        .filter(|one| !one.is_hide_set() && one.get_name() != "help");
    let theirs = listed.map(|one| one.render_long_help().to_string());
    std::iter::once(own)
        .chain(theirs)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The ids of the arguments of [`ModelFlags`].
pub(crate) fn model_flags() -> Vec<String> {
    let flags = ModelFlags::augment_args(clap::Command::new("model"));
    let ids = flags.get_arguments().map(clap::Arg::get_id);
    ids.map(ToString::to_string).collect()
}

/// The command line that `matches` were made of, again, without the arguments `less`.
pub(crate) fn again(matches: &ArgMatches, less: &[&str]) -> Vec<OsString> {
    let said = |arg: &clap::Arg| {
        let id = arg.get_id().as_str();
        !less.contains(&id) && matches.value_source(id) == Some(ValueSource::CommandLine)
    };
    let words = |arg: &clap::Arg| {
        let long = format!("--{}", arg.get_long().expect("every flag is long"));
        let values = arg.get_action().takes_values().then(|| {
            let raw = matches.get_raw(arg.get_id().as_str());
            raw.into_iter().flatten().map(|value| {
                let mut word = OsString::from(format!("{long}="));
                word.push(value);
                word
            })
        });
        let mut words: Vec<_> = values.into_iter().flatten().collect();
        // A switch, or a value left out.
        if words.is_empty() {
            words.push(long.into());
        }
        words
    };
    let command = Cli::command();
    let given = command.get_arguments().filter(|arg| said(arg));
    given.flat_map(words).collect()
}

/// How a launch without a window of its own is attended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Frontend {
    Headless(OutputFormat),
    /// The starter's window is on stdin and stdout, others come by the socket.
    Served {
        /// `--detach` started it, so without a socket it is refused.
        detached: bool,
        /// Until those words are heard, it is not to outlive its starter.
        words_follow: bool,
    },
}

impl Frontend {
    /// The one that this process is to be, or `None` for a window and for the starter of a detached
    /// exarchate.
    pub(crate) fn of(c: &Cli) -> Option<Self> {
        if c.is_headless() {
            Some(Self::Headless(c.output_format))
        } else {
            c.serve.then_some(Self::Served {
                detached: c.detach,
                words_follow: c.words_follow,
            })
        }
    }

    pub(crate) fn is_headless(self) -> bool {
        matches!(self, Self::Headless(_))
    }
}

/// An out-of-band action that runs and exits instead of starting a session.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Sign in to a plan (openai-chatgpt, openai-codex, xai-grok), or save an MCP server's token.
    ///
    /// Add an account, or name one of this service's accounts to renew its sign-in. `/model`
    /// chooses between accounts, and `/login` signs in from a window. For an MCP server, give its
    /// address: the token is asked for, or read from stdin.
    Login {
        /// The sign-in service (openai-chatgpt, openai-codex, xai-grok), or an MCP server's
        /// address.
        #[arg(value_name = "SERVICE|ADDRESS")]
        service: String,
        /// The account to sign in again: as `exarch accounts` lists it, with or without its
        /// service, its account ID, or the service again where it has one account.
        account: Option<String>,
        /// Use a device code instead of a browser (Codex; Grok always does).
        #[arg(long)]
        device_auth: bool,
    },
    /// Sign out of a plan, or forget an MCP server's token.
    ///
    /// Name an account or a server's address, or give `--all`, which signs out of the plans. With
    /// neither, the one account signed in is signed out; where there are several, name one.
    Logout {
        /// The account to sign out: as `exarch accounts` lists it, with or without its service,
        /// its account ID, or a service with one account. Or an MCP server's address.
        #[arg(value_name = "ACCOUNT|ADDRESS")]
        account: Option<String>,
        /// Sign out of every account of every service.
        #[arg(long, conflicts_with = "account")]
        all: bool,
    },
    /// List the accounts signed in, of every service, and the MCP servers with a saved token.
    Accounts,
    /// Write out one agent's transcript from an exarchate's record.
    ///
    /// The exarchate may still be at work: its record is read, checked and synced up to the last
    /// whole line before anything is written.
    Export {
        /// An exarchate's `record.jsonl`, or the folder that holds it.
        #[arg(value_name = "EXARCHATE")]
        exarchate: std::path::PathBuf,
        /// An agent, by ID or name, closed ones too; by default, the one that answers to you.
        ///
        /// Give `id:N` where a name is a number.
        #[arg(long, value_name = "ID|NAME")]
        agent: Option<String>,
        /// Write the transcript to this new file instead of standard output.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Open a window on an exarchate that lives.
    ///
    /// It is like the window that began it, but on another machine there is no `/login` or
    /// `/providers`. `/detach`, or closing the terminal, leaves the exarchate alone; `/quit` ends
    /// it.
    Attach {
        /// The folder it works in, by path or name, or the beginning of its own name; not needed
        /// where only one lives.
        #[arg(value_name = "NAME")]
        exarchate: Option<String>,
        /// The machine it lives on: a place that your `config.ral`, or this project's approved
        /// one, declares.
        ///
        /// Not the place of the agent's shell, which the exarchate knows itself.
        #[arg(long, value_name = "NAME")]
        at: Option<String>,
        /// Edit prompts with vi keys.
        #[arg(long)]
        vi: bool,
    },
    /// List the exarchates that live: name, folder, model, and whether each is at work.
    List {
        /// The machine to ask: a place that your `config.ral`, or this project's approved one,
        /// declares.
        #[arg(long, value_name = "NAME")]
        at: Option<String>,
    },
    /// End an exarchate that lives, as `/quit` in a window on it does.
    ///
    /// Its windows see it end, and work under way is stopped. `--resume` restores it, unless
    /// nothing was said to it.
    Quit {
        /// The folder it works in, by path or name, or the beginning of its own name; `exarch
        /// list` shows both.
        #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
        name: String,
    },
    /// Carry a window's bytes to an exarchate here, for `attach --at` elsewhere.
    #[command(hide = true)]
    Window { exarchate: Option<String> },
    /// Keep an engine for an exarch elsewhere, which `--at` runs.
    ///
    /// With `--restrict`, no engine kept here exceeds what the file allows,
    /// whatever the other end asks. As the forced command of an ssh key,
    /// `exarch place --restrict FILE` gives whoever holds the key an engine
    /// beneath that file, and no shell.
    #[command(hide = true)]
    Place {
        #[arg(long = "restrict", value_name = "FILE")]
        restrict: Vec<std::path::PathBuf>,
        #[command(subcommand)]
        task: Option<place::Task>,
    },
}

/// Resolve `--prompt/--file` into an optional initial prompt.
///
/// A blank seed (empty or whitespace-only) collapses to `None` here so the
/// launcher can check headless admission before setting up the exarchate.
///
/// # Errors
/// Returns `Err` if the `--file` seed prompt cannot be read.
pub fn load_seed(
    prompt: Option<String>,
    file: Option<std::path::PathBuf>,
) -> Result<Option<String>, String> {
    let seed = match (prompt, file) {
        (Some(p), _) => Some(p),
        (None, Some(path)) => Some(
            site!(Silent::CliArgument, ral_core::own::read_named(&path))
                .map_err(|error| error.to_string())?,
        ),
        (None, None) => None,
    };
    Ok(seed.filter(|s| !s.trim().is_empty()))
}

/// One line of stdin, which is not shown as it is typed.
///
/// # Errors
/// The line could not be read, or was abandoned.
pub(crate) fn read_secret(prompt: &str) -> Result<String, String> {
    let failed = |error: io::Error| format!("could not read the line: {error}");
    let line = if io::stdin().is_terminal() {
        // A signal ends the wait and not the process, which has the terminal to restore.
        let stop = crate::signals::hear().map_err(failed)?;
        ral_core::err!("{prompt}");
        enable_raw_mode().map_err(failed)?;
        let line = crate::boot::unless_stopped(&stop, secret_line);
        disable_raw_mode().map_err(failed)?;
        ral_core::errln!();
        line.map_err(failed)?.transpose()
    } else {
        secret_line().map(Some)
    };
    (line.map_err(failed)?.flatten()).ok_or_else(|| "abandoned, so nothing was saved".into())
}

/// The bytes up to a line's end. A control character but Backspace abandons the line, Ctrl-C and
/// Escape among them, which raw mode gives as bytes.
fn secret_line() -> io::Result<Option<String>> {
    let mut line = Vec::new();
    for byte in io::stdin().lock().bytes() {
        match byte? {
            b'\r' | b'\n' => break,
            0x08 | 0x7f => drop(line.pop()),
            control if control.is_ascii_control() => return Ok(None),
            byte => line.push(byte),
        }
    }
    String::from_utf8(line).map(Some).map_err(io::Error::other)
}

/// A `--folder` value as the path and whether it is shared read-only.
///
/// # Errors
/// The path is empty.
fn parse_folder_spec(raw: &str) -> Result<(std::path::PathBuf, bool), String> {
    let (path, read_only) = match raw.strip_suffix(":ro") {
        Some(path) => (path, true),
        None => (raw, false),
    };
    if path.is_empty() {
        return Err("it names no folder".into());
    }
    Ok((path.into(), read_only))
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_the_stamp_ral_prints() {
        use clap::Parser as _;
        let shown = super::Cli::try_parse_from(["exarch", "--version"]).unwrap_err();
        assert_eq!(
            shown.to_string(),
            format!("exarch {}\n", env!("RAL_VERSION"))
        );
    }

    use super::{Cli, Command, Frontend, OutputFormat};
    use crate::exarchate::IdleLimit;
    use clap::CommandFactory;
    use std::ffi::OsString;
    use std::time::Duration;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        let line = std::iter::once(&"exarch").chain(args);
        Cli::of(&Cli::command().try_get_matches_from(line)?)
    }

    #[test]
    fn an_idle_is_a_positive_duration_with_a_unit_or_never() {
        let secs = |text| IdleLimit::After(Duration::from_secs(text));
        let given = [
            ("45s", secs(45)),
            ("48h", secs(172_800)),
            ("7d", secs(604_800)),
            ("never", IdleLimit::Never),
        ];
        for (text, idle) in given {
            let cli = parse(&["--agent-idle", text, "--exarchate-idle", text]).unwrap();
            assert_eq!(cli.launch.agent_idle, Some(idle));
            assert_eq!(cli.launch.exarchate_idle, Some(idle));
        }
        for flag in ["--agent-idle", "--exarchate-idle"] {
            for text in ["0s", "10", "2x", "", "18446744073709551615d"] {
                let error = parse(&[flag, text]).unwrap_err().to_string();
                assert!(error.contains(flag) && error.contains("never"), "{error}");
            }
        }
    }

    #[test]
    fn a_window_and_a_detached_start_have_no_frontend_of_their_own() {
        let headless = Some(Frontend::Headless(OutputFormat::Text));
        let served = |detached, words_follow| {
            Some(Frontend::Served {
                detached,
                words_follow,
            })
        };
        for (args, frontend) in [
            (&[][..], None),
            (&["--file", "task.md"], None),
            (&["--resume", "--continue"], None),
            (&["--detach"], None),
            (&["--detach", "--prompt", "do it"], None),
            (&["--headless"], headless),
            (&["--prompt", "do it"], headless),
            (&["--serve"], served(false, false)),
            (&["--serve", "--detach"], served(true, false)),
            (
                &["--serve", "--detach", "--words-follow"],
                served(true, true),
            ),
        ] {
            assert_eq!(Frontend::of(&parse(args).unwrap()), frontend, "{args:?}");
        }
    }

    #[test]
    fn flags_that_contradict_one_another_are_refused() {
        for args in [
            &["--prompt", "do it", "--vi"][..],
            &["--prompt", "do it", "--chat"],
            &["--continue"],
            &["--resume", "--continue", "--prompt", "do it"],
            &["--resume", "--continue", "--file", "prompt.ral"],
            &["login"],
            &["logout", "person@example.test", "--all"],
            &["accounts", "openai-codex"],
            // Options unavailable in a guest session.
            &["--vm", "--folder", ":ro"],
            &["--vm", "--chat"],
            &["--vm", "--extend", "policy.ral"],
            &["--vm", "--restrict", "policy.ral"],
            &["--at", "box", "--vm"],
            &["--at", "box", "--restrict", "policy.ral"],
            &["--prompt", "do it", "--exarchate-idle", "1h"],
            &["--headless", "--file", "task.md", "--exarchate-idle", "1h"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(!parse(&[]).unwrap().is_headless());
        assert!(parse(&["--prompt", "do it"]).unwrap().is_headless());
        let resumed = parse(&["--resume", "--continue", "--headless"]).unwrap();
        assert!(resumed.launch.carry_on && resumed.is_headless());
        parse(&["--detach", "--chat", "--prompt", "hello"]).unwrap();
        for setting in [&["--at", "box"][..], &["--vm"], &["--chat"], &[]] {
            let resumed = [setting, &["--resume", "--continue"]].concat();
            assert!(parse(&resumed).is_ok(), "{setting:?}");
        }
    }

    #[test]
    fn a_detached_exarchate_takes_the_flags_of_a_launch_and_none_of_a_window() {
        let detached = ["--detach", "--resume", "--at", "jail", "--prompt", "do it"];
        let cli = parse(&[&detached[..], &["--exarchate-idle", "1h"]].concat()).unwrap();
        assert!(cli.detach && !cli.is_headless() && cli.launch.resume.is_some());
        for args in [
            &["--detach", "--headless"][..],
            &["--detach", "--vi"],
            &["--detach", "--prompt", "do it", "--output-format", "json"],
            &["--detach", "attach"],
            &["--at", "box", "attach"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        let cli = parse(&["attach", "ral", "--at", "box"]).unwrap();
        assert!(cli.launch.at.is_none());
        assert!(matches!(cli.command, Some(Command::Attach {
            exarchate: Some(exarchate), at: Some(at), vi: false,
        }) if exarchate == "ral" && at == "box"));
    }

    #[test]
    fn the_command_line_is_said_again_as_clap_read_it() {
        let again = |args: &[OsString], less: &[&str]| {
            let line = std::iter::once("exarch".into()).chain(args.iter().cloned());
            let matches = Cli::command().try_get_matches_from(line).unwrap();
            super::again(&matches, less)
        };
        let words = |words: &[&str]| -> Vec<OsString> { words.iter().map(Into::into).collect() };
        let given = words(&[
            "--role",
            "a=m",
            "--prompt=-x y",
            "--detach",
            "--resume",
            "--role",
            "b=n",
        ]);
        // In the order of clap's definition, with each value on its flag.
        let said = [
            "--role=a=m",
            "--role=b=n",
            "--resume",
            "--prompt=-x y",
            "--detach",
        ];
        assert_eq!(again(&given, &[]), said.map(OsString::from));
        assert_eq!(
            again(&words(&["--resume=/a b"]), &[]),
            words(&["--resume=/a b"])
        );
        assert_eq!(
            again(&words(&["--model", "m", "--chat"]), &["model"]),
            words(&["--chat"])
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            let odd = vec![OsString::from_vec(b"--resume=/\xff".to_vec())];
            assert_eq!(again(&odd, &[]), odd);
        }
    }

    #[test]
    fn a_folder_is_a_path_and_perhaps_read_only() {
        let folders = ["/a", "/b:ro", r"C:\work:ro"];
        let args = folders.iter().flat_map(|folder| ["--folder", folder]);
        let args: Vec<_> = std::iter::once("--vm").chain(args).collect();
        let expected = [("/a", false), ("/b", true), (r"C:\work", true)];
        let expected = expected.map(|(path, read_only)| (path.into(), read_only));
        assert_eq!(parse(&args).unwrap().launch.folders, expected);
    }
}
