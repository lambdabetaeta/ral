//! Command-line surface: clap's parse of argv, and the seed prompt resolved
//! out of `--prompt`/`--file`.  The system prompt is built by
//! `prompt::assemble`.

use crate::bus::Idle;
use crate::headless::OutputFormat;
use crate::place;
use crate::prompt::EditScheme;
use crate::provider::identity::Login;
use crate::record::ShellLocation;
use crate::site::{Silent, site};
use clap::parser::ValueSource;
use clap::{ArgGroup, ArgMatches, Args, CommandFactory, Parser, Subcommand};
use std::ffi::OsString;

/// All flags are long-form only: short letters would collide, and there are
/// few enough to spell out.
#[derive(Parser, Debug)]
#[command(
    version = env!("RAL_VERSION"),
    about = "A coding agent based on the ral shell.",
    long_about = None,
    args_conflicts_with_subcommands = true,
    group(
        ArgGroup::new("headless_mode")
            .args(["headless", "prompt"])
            .multiple(true)
            .conflicts_with("chat")
    )
)]
// Each bool is a switch of its own.
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    #[command(flatten)]
    pub launch: Launch,
    /// Run one headless exchange with this prompt.
    ///
    /// This implies `--headless`. Exarch passes the text to the model exactly
    /// as written. Empty text or text containing only spaces counts as no
    /// prompt. You cannot give a prompt as an unnamed argument.
    #[arg(long, conflicts_with_all = ["file", "carry_on"])]
    pub prompt: Option<String>,
    /// Run one prompted exchange without opening the terminal interface.
    ///
    /// Give a nonblank opening prompt with `--prompt` or `--file`, or use
    /// `--resume --continue` on a run with one interrupted root. Exarch writes
    /// the reply to standard output and the answers and progress to standard
    /// error.
    #[arg(long)]
    pub headless: bool,
    /// Choose the format written to standard output in headless mode.
    ///
    /// `text`, the default, writes the agent's final reply as readable ral
    /// text. `json` writes one result object containing the reply, stop reason,
    /// step count, duration, token use and cost. This option requires
    /// headless mode, selected by `--headless` or implied by `--prompt`.
    #[arg(long = "output-format", value_enum, default_value_t = OutputFormat::Text, requires = "headless_mode")]
    pub output_format: OutputFormat,

    /// Use vi-style keys to edit prompts in the terminal interface.
    ///
    /// The editor starts in insert mode. Without this option, it uses
    /// Emacs-style keys. This option is unavailable in headless mode.
    #[arg(long = "vi", conflicts_with_all = ["headless_mode", "detach"])]
    pub vi: bool,

    /// Begin an exarchate that goes on by itself, and print its name.
    ///
    /// It has no window of its own: come to it with `exarch attach`, from this
    /// machine or another, and leave it with `/detach`. It ends with `/quit`,
    /// when its last agent is closed, or once idle (`--exarchate-idle`). It
    /// takes `--prompt` and `--file` as its first message. With no model saved
    /// for the folder it needs `--model`.
    #[arg(long, conflicts_with_all = ["headless", "output_format"])]
    pub detach: bool,

    /// Be the exarchate whose first window is on stdin and stdout.
    #[arg(long, hide = true, conflicts_with_all = ["prompt", "file", "headless"])]
    pub serve: bool,

    /// The starting process will send a detached exarchate its first message.
    #[arg(long, hide = true, requires_all = ["serve", "detach"])]
    pub words_follow: bool,
}

/// Model options for the run. A run resumed from the menu takes none of them from its launch.
#[derive(Args, Debug, Default)]
pub struct ModelFlags {
    /// Choose the model that Exarch uses when it starts.
    ///
    /// The provider must list the model. If you do not also use `--provider`,
    /// Exarch uses the one available provider that lists it, and asks you to
    /// name one if several do. If you omit this option, Exarch restores the
    /// model saved for the current project; with nothing saved, your first
    /// message waits until you have picked one with `/model`. A headless run
    /// with nothing to restore needs this option, and a resumed run without it
    /// keeps its own model. The model a run starts with is saved for the next
    /// run.
    #[arg(long)]
    pub model: Option<String>,
    /// Choose the upstreams that serve `--model` on a routing service.
    ///
    /// Give the endpoint tags `OpenRouter` lists for the model, such as
    /// `deepinfra/fp8`, separated by commas, most preferred first. Every request
    /// goes to one of them and never elsewhere: when none can serve it, the request
    /// fails rather than fall back. Without this option the service chooses an
    /// upstream for each request. Exarch checks each tag against the model's
    /// endpoints when it starts, and saves the choice with the model.
    #[arg(
        long,
        value_name = "TAGS",
        value_parser = crate::provider::Via::parse,
        requires = "model"
    )]
    pub via: Option<crate::provider::Via>,
    /// Choose the provider or signed-in account that Exarch uses when it starts.
    ///
    /// Give an account ID, a service name such as `anthropic` or `openai`, or
    /// an account exactly as `exarch accounts` lists it. Exarch asks you to be more
    /// specific if the name matches several accounts. Without `--model`,
    /// Exarch restores the model saved for this account in the current
    /// project, or else leaves you to pick one with `/model`.
    #[arg(long)]
    pub provider: Option<String>,
    /// Bind a role that a spawned agent may run on.
    ///
    /// Give NAME=MODEL and repeat this option for more roles. A child started
    /// with model `role 'NAME'` runs on MODEL, with this run's `--effort` and
    /// `--max-tokens`. MODEL is resolved as `--model` is: to the one account
    /// that lists it, or to the one that `--role-provider` names, and served
    /// via the upstreams that `--role-via` names when given. Without roles,
    /// every child runs on its parent's model. Roles last for this run only
    /// and are not saved.
    #[arg(
        long,
        value_name = "NAME=MODEL",
        value_parser = crate::provider::roles::binding,
        conflicts_with = "chat"
    )]
    pub role: Vec<(String, String)>,
    /// Choose the account that a role's model runs on.
    ///
    /// Give NAME=ACCOUNT, with ACCOUNT as `--provider` accepts it. You need
    /// this only when several accounts list the role's model.
    #[arg(
        long = "role-provider",
        value_name = "NAME=ACCOUNT",
        value_parser = crate::provider::roles::binding,
        conflicts_with = "chat"
    )]
    pub role_provider: Vec<(String, String)>,
    /// Choose the upstreams that serve a role's model.
    ///
    /// Give NAME=TAGS, with TAGS as `--via` takes them.
    #[arg(
        long = "role-via",
        value_name = "NAME=TAGS",
        value_parser = crate::provider::roles::via_binding,
        conflicts_with = "chat"
    )]
    pub role_via: Vec<(String, crate::provider::Via)>,
    /// Limit the number of output tokens in each model request.
    ///
    /// If you omit this option, Exarch sends no limit and the provider chooses
    /// its own default.
    #[arg(long = "max-tokens", value_name = "N")]
    pub max_tokens: Option<u32>,
    /// Choose how much reasoning effort the model may use.
    ///
    /// The choices are `auto`, `zero`, `low`, `med`, `high`, `xhigh` and
    /// `max`. Availability depends on the model and provider. `auto` sends no
    /// explicit setting, so the provider decides.
    #[arg(long = "effort", value_name = "RUNG")]
    pub effort: Option<String>,
}

/// The flags of every run, whether a window or none begins it.
#[derive(Args, Debug)]
// Each bool is its own switch, not a field of some bundle worth grouping.
#[allow(clippy::struct_excessive_bools)]
pub struct Launch {
    #[command(flatten)]
    pub on: ModelFlags,
    /// Read the opening prompt from a file.
    ///
    /// Exarch reads the whole file as text. An empty file or one containing
    /// only spaces counts as no prompt. This does not imply `--headless`.
    /// You cannot use this option with `--prompt`.
    #[arg(long)]
    pub file: Option<std::path::PathBuf>,
    /// Replace Exarch's default persona with text from one or more files.
    ///
    /// Repeat this option to join files in command-line order, with a blank
    /// line between them. This replaces only the opening persona; Exarch still
    /// adds its ral, editing, tool, task, workspace and skill instructions. You
    /// cannot use this option in chat mode. A file with no text is refused.
    #[arg(long = "system", value_name = "FILE")]
    pub system_files: Vec<std::path::PathBuf>,
    /// Choose the starting permission set for the agent.
    ///
    /// Use `reasonable` for normal work, `edit-only` to allow edits but not
    /// builds, `read-only` to keep writes in scratch space, `minimal` for
    /// system tools, the working directory and network access, or `confined`
    /// for an offline build jail. `confined`, `minimal`, `read-only` and
    /// `edit-only` also withhold the GPU, on Linux and macOS; Windows cannot
    /// withhold it. `dangerous` places no restriction on the
    /// agent. Once commands are restricted, exarch excludes its own binary;
    /// once the filesystem is, its credential files and every `--restrict`
    /// file. Use it only inside another trusted boundary. The default is
    /// `reasonable`, and for a resumed exarchate the permissions that it had.
    #[arg(long = "base", value_name = "NAME")]
    pub base: Option<String>,
    /// Join one ral file's allowances and exclusions to the starting permission set.
    ///
    /// Exarch applies this file before any `--restrict` files. An allowance
    /// never removes permission, and an exclusion always wins. An area the
    /// profile leaves unrestricted stays so, less the file's exclusions. Exarch
    /// never discovers this file automatically; you must name it explicitly.
    #[arg(long = "extend", value_name = "FILE")]
    pub extend: Option<std::path::PathBuf>,
    /// Reduce the agent's permissions using a ral file.
    ///
    /// Repeat this option to apply more restrictions; their order does not
    /// matter. Each means what it would mean alone on the starting permission
    /// set, and the agent may do only what every one of them allows. A program
    /// named under `run` becomes readable for its own file, not for the others.
    /// Exarch also denies the agent access to each restriction file, so the
    /// agent cannot change its own permissions.
    #[arg(long = "restrict", value_name = "FILE")]
    pub restrict: Vec<std::path::PathBuf>,
    /// Reopen a recorded run without automatically starting work.
    ///
    /// With no TARGET, Exarch chooses the run of the current project that was
    /// used last and can be resumed. You can instead name a run directory or its
    /// `record.jsonl`. To start work immediately, use `--continue`, `--prompt`
    /// or `--file`. The run keeps its own model unless you name another with
    /// `--model`. It works in its own folder with the permissions that it had,
    /// whatever its `--extend` and `--restrict` files say by now, unless you name
    /// others with `--base`. A run whose shell was at a place, a run in a virtual
    /// machine and a chat need their `--at`, `--vm` or `--chat` again. A window
    /// attaches to a run that still lives.
    #[arg(long, value_name = "TARGET", num_args = 0..=1)]
    #[allow(
        clippy::option_option,
        reason = "clap distinguishes absent, bare, and targeted resume"
    )]
    pub resume: Option<Option<std::path::PathBuf>>,
    /// Ask the interrupted roots of a resumed run to carry on.
    ///
    /// A headless resume must have exactly one open root, and with this option
    /// that root must be interrupted. This never retries shell calls.
    #[arg(long = "continue", requires = "resume", conflicts_with = "file")]
    pub carry_on: bool,
    /// How long an agent that another started rests, with nothing from it, before it ends.
    ///
    /// Give `5m`, `48h`, `7d` or `never`. The default is `agent-idle` in `config.ral`, or else 5h.
    #[arg(long, value_name = "DURATION")]
    pub agent_idle: Option<Idle>,

    /// How long the exarchate lives with no window and nothing to do, before it dissolves.
    ///
    /// Give `5m`, `48h`, `7d` or `never`. Work, a waiting message, a booked wakeup and a
    /// background command are something to do. The default is `exarchate-idle` in `config.ral`,
    /// or else 7 days. `--resume` restores a dissolved one.
    #[arg(long, value_name = "DURATION")]
    pub exarchate_idle: Option<Idle>,

    /// Choose the file-editing method that Exarch teaches the agent to use.
    ///
    /// `hash` identifies lines by hashes before changing them.
    /// `replace` replaces exact text. Both methods remain available as tools;
    /// this option changes the instructions, not the installed tools. It is
    /// unavailable in chat mode.
    #[arg(long = "edit", value_enum, default_value_t = EditScheme::Hash, conflicts_with = "chat")]
    pub edit: EditScheme,

    /// Start a simple interactive conversation with the model.
    ///
    /// Chat mode gives the model none of Exarch's tools or normal agent
    /// instructions. The provider's own web search stays, unless `--base` or
    /// `--restrict` withholds the network. Exarch still records the
    /// conversation. You cannot combine chat mode with `--headless`, `--prompt`,
    /// `--system` or `--edit`.
    #[arg(long = "chat", conflicts_with = "system_files")]
    pub chat: bool,

    /// Also offer the `thinking` relay — an experiment, so kept off `--help`.
    #[arg(long = "thinking-tool", hide = true, conflicts_with = "chat")]
    pub thinking_tool: bool,

    /// Run the agent inside an isolated Linux virtual machine.
    ///
    /// Exarch shares each `--folder` into the machine, or the launch directory
    /// when none is given. Inside the machine the agent holds the `--base`
    /// permission set. With `--resume` the machine is a new one, and only what
    /// lies in the shared folders is kept. You cannot combine this option with
    /// `--chat`, `--extend` or `--restrict`.
    #[arg(long = "vm", conflicts_with_all = ["chat", "extend", "restrict"])]
    pub vm: bool,

    /// Run the agent's shell at a place that `config.ral` declares.
    ///
    /// NAME is a container or another Linux machine, declared under `places` in
    /// your `config.ral` with the command that runs exarch there. The agent
    /// starts in the place's `cwd` and holds the `--base` permission set there;
    /// your keys and the run's record stay here. Both ends need the same version
    /// of exarch. If the place cannot build a sandbox, give the container
    /// `--user 1000 --security-opt=unmask=ALL` and `bwrap`, or use `--base
    /// dangerous`, where the container is the only wall. A run at a place is
    /// resumed with the same `--at NAME`. You cannot combine this option with
    /// `--vm`, `--chat`, `--extend` or `--restrict`.
    #[arg(
        long = "at",
        value_name = "NAME",
        conflicts_with_all = ["vm", "chat", "extend", "restrict"]
    )]
    pub at: Option<String>,

    /// Share a host folder into the virtual machine.
    ///
    /// Give a path, with `:ro` after it to share it read-only. A folder whose
    /// own name ends in `:ro` is given with a `/` after it. Repeat this option
    /// to share several folders; none may hold another. A resumed run has the
    /// folders that it had, unless you name others. This option requires `--vm`.
    #[arg(
        long = "folder",
        value_name = "PATH[:ro]",
        value_parser = parse_folder_spec
    )]
    pub folders: Vec<(std::path::PathBuf, bool)>,
}

impl Launch {
    pub(crate) fn location(&self) -> ShellLocation {
        ShellLocation::of(self.at.as_ref(), self.vm, !self.chat)
    }
}

impl Cli {
    /// Whether this invocation uses the one-shot frontend.
    pub(crate) fn is_headless(&self) -> bool {
        !self.detach && (self.headless || self.prompt.is_some())
    }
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

/// An out-of-band action that runs and exits instead of starting a session.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Sign in to a plan: openai-chatgpt, openai-codex or xai-grok.
    ///
    /// Add a new account, or name an account of this service to renew its
    /// sign-in. Choose between signed-in accounts with `/model`. `/login`
    /// offers the same flows inside a live session.
    Login {
        /// The sign-in service: openai-chatgpt, openai-codex or xai-grok.
        #[arg(value_parser = Login::named)]
        service: Login,
        /// An account to sign in again, by its email address or account ID.
        account: Option<String>,
        /// Use a device code instead of a browser (Codex and Grok only).
        #[arg(long)]
        device_auth: bool,
    },
    /// Remove a stored plan login.
    ///
    /// Name an account, use `--all`, or leave both out. With neither, Exarch
    /// removes the account if exactly one is signed in; otherwise it asks you
    /// which account to remove.
    Logout {
        /// Choose the account to sign out by its email address or account ID.
        account: Option<String>,
        /// Sign out of every stored account, across all sign-in services.
        ///
        /// You cannot use this option while also naming one account.
        #[arg(long, conflicts_with = "account")]
        all: bool,
    },
    /// List the accounts signed in to Exarch, across all sign-in services.
    Accounts,
    /// Render one agent's transcript from an Exarch or Synod run.
    ///
    /// The run may be active: what its record holds up to the last whole line
    /// is validated and synced before any output.
    Export {
        /// A managed run directory or its `record.jsonl`.
        run: std::path::PathBuf,
        /// Select an agent by ID or name (including closed agents). Defaults to
        /// the sole human root. Use `id:N` to disambiguate a numeric name.
        #[arg(long, value_name = "ID|NAME")]
        agent: Option<String>,
        /// Write the transcript to this file instead of standard output.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Open a window on a run that lives.
    ///
    /// Everything is there that its own window shows, except that on another
    /// machine there is no `/model`, `/login`, `/providers` or `/limits`.
    /// `/detach`, or closing the terminal, leaves the run alone; `/quit` ends it.
    Attach {
        /// The name of the run's folder, or the beginning of the run's own name.
        /// Not needed where only one lives.
        run: Option<String>,
        /// The machine that it lives on: a place that `config.ral` declares.
        ///
        /// It is not the place of the agent's shell, which the run itself knows.
        #[arg(long, value_name = "NAME")]
        at: Option<String>,
        /// Use vi-style keys to edit prompts.
        #[arg(long)]
        vi: bool,
    },
    /// List the exarchates that live: name, folder, model, and whether each works.
    List {
        /// The machine to ask: a place that `config.ral` declares.
        #[arg(long, value_name = "NAME")]
        at: Option<String>,
    },
    /// End an exarchate that lives, as `/quit` in a window of it does.
    ///
    /// Its windows see it end, and work that it has under way is stopped. `--resume` restores
    /// it, unless nothing was said to it.
    Dissolve {
        /// The name of its folder, or the beginning of its own; `exarch list` shows both.
        #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
        name: String,
    },
    /// Carry a window's bytes to a run here, for `attach --at` elsewhere.
    #[command(hide = true)]
    Window { run: Option<String> },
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
/// launcher can check headless admission before setting up the run.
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

    use super::{Cli, Command};
    use crate::bus::Idle;
    use crate::provider::identity::Login;
    use clap::{CommandFactory, Parser};
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::Duration;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once(&"exarch").chain(args))
    }

    #[test]
    fn an_idle_is_a_positive_duration_with_a_unit_or_never() {
        let secs = |text| Idle::After(Duration::from_secs(text));
        let given = [
            ("45s", secs(45)),
            ("48h", secs(172_800)),
            ("7d", secs(604_800)),
            ("never", Idle::Never),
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
    fn flags_that_contradict_one_another_are_refused() {
        for args in [
            &["--prompt", "do it", "--vi"][..],
            &["--prompt", "do it", "--chat"],
            &["--continue"],
            &["--resume", "--continue", "--prompt", "do it"],
            &["--resume", "--continue", "--file", "prompt.ral"],
            &["login"],
            &["login", "openai"],
            &["logout", "person@example.test", "--all"],
            &["accounts", "openai-codex"],
            // Options unavailable in a guest session.
            &["--vm", "--folder", ":ro"],
            &["--vm", "--chat"],
            &["--vm", "--extend", "policy.ral"],
            &["--vm", "--restrict", "policy.ral"],
            &["--at", "box", "--vm"],
            &["--at", "box", "--restrict", "policy.ral"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(!parse(&[]).unwrap().is_headless());
        assert!(parse(&["--prompt", "do it"]).unwrap().is_headless());
        let resumed = parse(&["--resume", "--continue", "--headless"]).unwrap();
        assert!(resumed.launch.carry_on && resumed.is_headless());
        for setting in [&["--at", "box"][..], &["--vm"], &["--chat"], &[]] {
            let resumed = [setting, &["--resume", "--continue"]].concat();
            assert!(parse(&resumed).is_ok(), "{setting:?}");
        }
    }

    #[test]
    fn a_detached_exarchate_takes_the_flags_of_a_launch_and_none_of_a_window() {
        let cli = parse(&["--detach", "--resume", "--at", "jail", "--prompt", "do it"]).unwrap();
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
            run: Some(run), at: Some(at), vi: false,
        }) if run == "ral" && at == "box"));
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
    fn an_export_names_a_run_and_optionally_an_agent_and_a_file() {
        let cli = parse(&["export", "run", "--agent", "id:2", "--out", "transcript"]);
        let Some(Command::Export { run, agent, out }) = cli.unwrap().command else {
            panic!("an export command")
        };
        assert_eq!(run, PathBuf::from("run"));
        assert_eq!(agent.as_deref(), Some("id:2"));
        assert_eq!(out, Some(PathBuf::from("transcript")));
    }

    #[test]
    fn a_login_names_its_service_and_takes_its_flag_anywhere() {
        for login in Login::ALL {
            let cli = parse(&["login", login.service().name.as_str()]).unwrap();
            assert!(matches!(cli.command, Some(Command::Login {
                service, account: None, device_auth: false,
            }) if service == login));
        }
        for args in [
            [
                "login",
                "--device-auth",
                "openai-codex",
                "work@example.test",
            ],
            [
                "login",
                "openai-codex",
                "work@example.test",
                "--device-auth",
            ],
        ] {
            assert!(
                matches!(parse(&args).unwrap().command, Some(Command::Login {
                service: Login::Codex, account: Some(account), device_auth: true,
            }) if account == "work@example.test")
            );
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
