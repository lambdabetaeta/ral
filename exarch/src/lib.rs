//! A coding agent based on the ral shell, driven in process under a
//! user-chosen grant policy.
//!
//! The whole agent is here: the CLI, capability composition, the
//! [`agent::Agent`] exchange driver, the [`provider::Provider`] transport, and
//! the two frontends ([`tui::run`] / [`headless::Headless::run`]).  The `exarch` binary is
//! a thin shell over [`run`]; integration tests link this library directly.
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_macros,
        reason = "[test] libtest captures print macros"
    )
)]
pub(crate) mod agent;
pub mod app;
pub(crate) mod boot;
pub(crate) mod bus;
pub mod card;
pub(crate) mod cli;
pub mod clock;
pub mod config;
mod crash;
pub(crate) mod enquiry;
pub mod failure;
mod file_lock;
mod founder;
#[cfg(feature = "vm")]
pub mod ground;
pub(crate) mod headless;
pub mod host;
mod kept;
pub(crate) mod latch;
pub(crate) mod library;
pub mod net_policy;
pub(crate) mod picture;
pub(crate) mod place;
pub mod policy;
pub(crate) mod port;
pub mod prompt;
pub mod provider;
pub mod record;
pub(crate) mod redirect;
pub mod runs;
pub(crate) mod schedule;
pub(crate) mod shell_eval;
pub(crate) mod signals;
mod site;
pub(crate) mod skill;
#[cfg(all(unix, any(test, feature = "test-util")))]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[doc(hidden)]
pub mod test_helper;
pub(crate) mod tui;
#[cfg(feature = "vm")]
pub mod vm;
pub mod wallet;
pub mod window;

use clap::{ArgMatches, CommandFactory, FromArgMatches};
use founder::{Founder, Wanted};
use host::{Host, Stage};
use provider::credential::CredentialStore;
use provider::models::Ask;
use provider::state::{Opening, State, opening};
use provider::{Bureau, Choice, Holdings, Pick, Provider, Tuning};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, spelled};
use ral_core::process::{AmbientForward, Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use ral_core::syntax::quoted_any;
use record::{AgentId, PostId, Resumed, Setting, recover};
use runs::Resume;
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs::File,
    io::{self, IsTerminal, PipeReader},
    path::Path,
    sync::{Arc, Mutex},
};

/// Engine definitions for local and `--engine` sessions.
pub static ENGINE_DEFINITIONS: [ral_core::engine::EngineDefinition; 1] =
    [ral_core::engine::EngineDefinition {
        tag: shell_eval::builtins::ENGINE_TAG,
        runtime: boot::engine_runtime,
        boot: boot::boot_engine,
        resolve_profile: policy::resolve_profile,
    }];

/// The full pre-`main` dispatch for a `main`: core's
/// [`serve_process`](ral_core::invocation::serve_process) over exarch's
/// [`ENGINE_DEFINITIONS`], and the exit its answer calls for
/// ([`exit_if_served`](ral_core::invocation::exit_if_served)).
///
/// Returns only when this process is no re-exec child, so a `main` calls it as
/// its first real statement.  A `#[ctor]` calls
/// [`exit_if_re_exec_child_before_main`] instead, which serves child roles
/// without doing shell startup recovery for the test harness.
pub fn exit_if_re_exec_child() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process(&ENGINE_DEFINITIONS));
}

/// [`exit_if_re_exec_child`] for a `#[ctor]`: core's
/// [`serve_process_before_main`](ral_core::invocation::serve_process_before_main)
/// over the same [`ENGINE_DEFINITIONS`], and the same exit.
///
/// The pipeline anchor re-execs the running binary, which under `cargo test` is
/// the libtest harness, so its flag must be served before libtest sees argv and
/// rejects it.  A constructor runs before `main`, where std has argv on some
/// platforms and not others, hence the separate form; it is the body of every
/// [`pre_main_ctor!`] and not otherwise called.
#[doc(hidden)]
pub fn exit_if_re_exec_child_before_main() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process_before_main(
        &ENGINE_DEFINITIONS,
    ));
}

/// Emit the `#[ctor]` running [`exit_if_re_exec_child_before_main`].
///
/// A re-exec child is then gone before libtest sees flags it would reject.
/// Once per binary; gate with `#[cfg(test)]` where only the test build wants it.
#[macro_export]
macro_rules! pre_main_ctor {
    () => {
        #[ctor::ctor(unsafe)]
        fn init_pre_main() {
            $crate::exit_if_re_exec_child_before_main();
        }
    };
}

#[cfg(test)]
pre_main_ctor!();

/// Metadata shown in the startup banner.
pub struct SessionInfo<'a> {
    pub system_size: usize,
    pub system_files: &'a [std::path::PathBuf],
    pub sandbox: &'a policy::Sandbox,
    /// The place where the agent's shell runs, if not here.
    pub at: Option<&'a str>,
}

/// The binary's entry point, lifted into the library so integration tests can
/// link the whole crate.
///
/// It parses the CLI, composes the capability lattice, builds a [`Host`] and
/// [`provider::Provider`], and hands off to a frontend.
///
/// # Errors
/// Returns `Err` if the CLI is misused, if a launch without a window has no model, or if
/// loading the provider config, resolving the model selection, building the
/// capability policy, setting up the scratch/log directories, or the chosen
/// frontend fails. The error is the line to print.
pub fn run() -> Result<(), String> {
    let matches = cli::Cli::command().get_matches();
    let c = cli::Cli::from_arg_matches(&matches).unwrap_or_else(|why| why.exit());
    // A served one's founder names the program when it prints the failure.
    let served = c.serve;
    dispatch(&matches, c).map_err(|why| {
        // A host failure already opens with the name.
        let why = why.strip_prefix("exarch: ").unwrap_or(&why);
        if served {
            why.to_owned()
        } else {
            format!("exarch: {why}")
        }
    })
}

fn dispatch(matches: &ArgMatches, mut c: cli::Cli) -> Result<(), String> {
    if c.serve {
        // Before the keys that a founder hands on are read by anyone.
        ral_core::process::seal();
    }
    let mode = Frontend::of(&c);
    // Subcommands act and exit before the provider-availability check below,
    // since `login` is how the OpenAI provider becomes available.
    if let Some(command) = c.command.take() {
        return match command {
            cli::Command::Login {
                service,
                account,
                device_auth,
            } => {
                // A browser started here is not to have the keys.
                let _ = CredentialStore::resolve_and_scrub(None);
                provider::oauth::login(service, account, device_auth)
            }
            cli::Command::Logout { account, all } => provider::oauth::logout(account, all),
            cli::Command::Accounts => {
                let accounts = provider::oauth::accounts();
                if accounts.is_empty() {
                    ral_core::errln!(
                        "No accounts signed in. Run exarch login <service> to add one (openai-chatgpt, openai-codex, xai-grok)."
                    );
                } else {
                    for account in &accounts {
                        ral_core::outln!("{}", provider::identity::label(account, &accounts));
                    }
                }
                Ok(())
            }
            cli::Command::Export { run, agent, out } => {
                export(&run, agent.as_deref(), out.as_deref())
            }
            cli::Command::Place { restrict, task } => place::serve(&restrict, task),
            cli::Command::Attach { run, at, vi } => attach(at, run.as_deref(), vi),
            cli::Command::List { at } => window::attach::list(at),
            cli::Command::Window { run } => window::attach::window(run.as_deref()),
        };
    }
    if c.detach && !c.serve {
        let words = cli::load_seed(c.prompt, c.launch.file)?;
        let store = wallet()?.swept()?;
        // One that waits for words is not to outlive a founder who goes before they are heard.
        let mut flags = cli::again(matches, &["prompt", "file"]);
        if words.is_some() {
            flags.push("--words-follow".into());
        }
        return window::found::detach(&flags, &store, words);
    }
    if !c.serve && !c.is_headless() {
        return windowed(matches.clone(), c.launch, c.vi);
    }
    launch(c.launch, mode, c.prompt)
}

/// Plain `exarch`: a window on an exarchate that it founds or takes up, and on each that he goes
/// to from there.
fn windowed(matches: ArgMatches, mut launch: cli::Launch, vi: bool) -> Result<(), String> {
    let mut words = cli::load_seed(None, launch.file.take())?;
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let resume = launch.resume.take();
    let holdings = Holdings::new(wallet()?.prepare()?, app::EXARCH);
    let opened = prepare_provider(&launch.on, &cwd, &holdings, resume.is_some())?;
    let founder = Founder {
        matches,
        launch,
        cwd,
        holdings,
        bureau: opened.bureau,
        tuning: opened.tuning,
    };
    let mut wanted = match resume {
        Some(target) => founder.resumed(target.as_deref())?,
        None => founder.anew(opened.choice)?,
    };
    if !io::stdout().is_terminal() {
        return Err("a window needs a terminal, and --prompt or --detach none".into());
    }
    // Until here a signal ends the process.
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    let (mut picked, mut unsent) = (None::<Box<Pick>>, Vec::new());
    loop {
        let window = match wanted {
            Wanted::Window(window) => *window,
            Wanted::Flags(flags) => founder.found(&flags)?,
        };
        let begin = |window: &mut window::Window, root| {
            if window.founded() {
                // No flag says all of it.
                if let Some(pick) = picked.take() {
                    window.model(root, &pick);
                }
                // Never by the box, where they could be a command.
                if let Some(words) = words.take() {
                    window.post(root, words);
                }
            }
            std::mem::take(&mut unsent)
        };
        let (here, bureau) = (window::attach::Machine::Here, Ok(&*founder.bureau));
        match watch(&here, Some(&founder), window, bureau, vi, tui::enter, begin)? {
            tui::Left::For(next) => (wanted, picked) = (next, None),
            tui::Left::Picked(pick, text) => {
                wanted = founder.anew(Ok(pick.choice.clone()))?;
                (picked, unsent) = (Some(pick), vec![text]);
            }
            tui::Left::Over | tui::Left::Quit | tui::Left::Detached => return Ok(()),
        }
    }
}

fn launch(mut c: cli::Launch, mode: Frontend, prompt: Option<String>) -> Result<(), String> {
    let stage = if c.carry_on {
        Some(Stage::Continue)
    } else {
        cli::load_seed(prompt, c.file.take())?.map(Stage::Prompt)
    };
    if mode.is_headless() && stage.is_none() {
        return Err("headless mode needs a nonblank --prompt or --file, or --resume --continue on an interrupted root".into());
    }
    let setting = c.setting();
    if setting == Setting::Machine {
        // First, so a host that cannot run a machine refuses before anything is set up.
        #[cfg(feature = "vm")]
        vm::available(app::EXARCH, ROOTFS)?;
        #[cfg(not(feature = "vm"))]
        return Err(
            "--vm is unavailable: this exarch binary was built without the `vm` feature".into(),
        );
    }
    #[cfg(not(unix))]
    if let Setting::At(name) = &setting {
        return config::place(name).map(drop);
    }
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    // Before the accounts are looked for, and without making anything.
    let resume = (c.resume.take())
        .map(|target| {
            let mut options = resume_options(mode, stage.as_ref());
            if setting == Setting::Chat {
                options.shells = recover::Shells::None;
            }
            runs::select(cwd.as_path(), target.as_deref(), options, &setting)
        })
        .transpose()?;
    let swept = wallet()?.swept()?;
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    if setting != Setting::Machine {
        boot::face_process_signals(&terminal);
    }
    let process = Process::take(mode, swept)?;
    for file in &mut c.system_files {
        *file = spelled(file).map_err(|why| why.to_string())?.into_inner();
    }
    let sandbox = sandbox(&c, cwd, resume.as_ref())?;
    match setting {
        #[cfg(unix)]
        Setting::At(name) => run_at(&c, mode, &sandbox, &process, stage, resume, &name),
        #[cfg(feature = "vm")]
        Setting::Machine => run_vm(&c, mode, &sandbox, &process, terminal, stage, resume),
        _ => run_local(&c, mode, &sandbox, &process, terminal, stage, resume),
    }
}

/// What the launch `c` from the folder `here` is confined by: what the one that it resumes had,
/// or, where `--base` is typed, what the command line says, in that one's folder.
fn sandbox(
    c: &cli::Launch,
    here: CwdPath,
    resume: Option<&Resume>,
) -> Result<policy::Sandbox, String> {
    let had = resume.map(Resume::sandbox);
    if c.base.is_none()
        && let Some(had) = had
    {
        return if c.extend.is_some() || !c.restrict.is_empty() {
            Err(
                "a resumed exarchate keeps the sandbox that it had: to change it, pass --base \
                 NAME too"
                    .into(),
            )
        } else {
            had
        };
    }
    let base = c.base.clone().unwrap_or_else(|| "reasonable".into());
    // Before any file is run.
    policy::parse_profile(&base).map_err(|why| why.plain())?;
    let read = |files: &[_], flag| policy::Read::all(files, flag, &here).map_err(|why| why.plain());
    Ok(policy::Sandbox {
        base,
        extend: read(c.extend.as_slice(), "--extend")?.pop(),
        restrict: read(&c.restrict, "--restrict")?,
        cwd: had.and_then(Result::ok).map_or(here, |had| had.cwd),
    })
}

/// What a launch takes of its process, once.
struct Process {
    holdings: Holdings,
    /// What the process's signals stop, until the run hears them.
    stop: (SessionScope, AmbientForward),
    /// A served one's founder, whose end of the stream cancels `stop`; taken as it is served.
    founder: Cell<Option<FounderStream>>,
}

/// What a served one hears its founder by, and says to it by.
type FounderStream = (PipeReader, File);

impl Process {
    /// Reads the vault, which may hang, only once a signal or the founder's going ends the wait.
    fn take(mode: Frontend, swept: CredentialStore) -> Result<Self, String> {
        let stop = signals::stop();
        let founder = matches!(mode, Frontend::Served { .. })
            .then(|| window::found::aside(stop.0.clone()))
            .transpose()
            .map_err(|why| format!("could not take the founder's stream: {why}"))?;
        let wallet = wallet()?;
        let store = boot::unless_stopped(&stop.0, move || wallet.read(swept))
            .ok_or("stopped while the accounts were read")?;
        Ok(Self {
            holdings: Holdings::new(store, app::EXARCH),
            stop,
            founder: Cell::new(founder),
        })
    }
}

/// How a launch without a window of its own is attended.
#[derive(Clone, Copy)]
enum Frontend {
    Headless(headless::OutputFormat),
    /// The founder's window is on stdin and stdout, others come by the socket.
    Served {
        /// `--detach` founded it, so without a socket it is refused.
        detached: bool,
        /// Until those words are heard, it is not to outlive its founder.
        words_follow: bool,
    },
}

impl Frontend {
    fn of(c: &cli::Cli) -> Self {
        if c.is_headless() {
            Self::Headless(c.output_format)
        } else {
            Self::Served {
                detached: c.detach,
                words_follow: c.words_follow,
            }
        }
    }

    fn is_headless(self) -> bool {
        matches!(self, Self::Headless(_))
    }
}

fn run_local(
    c: &cli::Launch,
    mode: Frontend,
    sandbox: &policy::Sandbox,
    process: &Process,
    terminal: TerminalState,
    stage: Option<Stage>,
    mut resume: Option<Resume>,
) -> Result<(), String> {
    let cwd = &sandbox.cwd;
    let kept = (resume.is_some() && c.base.is_none()).then_some(
        "This is the sandbox that it had. To change it, pass --base too, and each --extend and \
         --restrict again.",
    );
    let bound = resume.as_mut().and_then(|resume| resume.scratch.take());
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = prepare_provider(&c.on, cwd, &process.holdings, resume.is_some())?;
    // Bound first, so that it goes last.
    let (_unbegun, run, lock, resumed) = run_of(resume, cwd.as_path(), mode)?;
    let scratch = match bound {
        Some(bound) => bound.open(lock),
        None => app::Scratch::found(app::EXARCH, &run, lock),
    }
    .map_err(|e| format!("scratch for {run}: {e}"))?;
    let scratch = Arc::new(scratch);
    let own = ral_core::authority::sandbox::pinned_arg0();
    let stack = policy::for_invocation(scratch.spelling(), sandbox, own)
        .map_err(|e| e.with_hints(kept).plain())?;
    let search = stack.net().is_none() && net_policy::load()?.search;
    let boot_floor = ral_core::Runtime::bare(terminal)
        .map_err(|e| e.with_context("exarch cannot start").plain())?;
    // Chat registers no tools, so there is nothing for a system prompt to say.
    let system = if c.chat {
        prompt::CHAT_SYSTEM.to_string()
    } else {
        prompt::assemble(
            &c.system_files,
            &stack,
            boot_floor.baseline(),
            cwd,
            !mode.is_headless(),
            c.edit,
        )?
    };
    let engine = agent::LaunchEngine::home(Arc::clone(&scratch), cwd.clone(), stack, terminal)
        .map_err(|e| e.with_context("exarch cannot start").plain())?;
    let launching = Launching {
        info: session_info(c, sandbox, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        process,
    };
    launching.host(stage, resumed, system, |_| Ok(engine))
}

/// The name of `run`'s folder, which is the run's own.
fn run_name(run: &OwnDir) -> String {
    ral_core::path::file_name(run.path()).map_or_default(ral_core::path::shown)
}

/// `exarch attach`: a window on a run, until he leaves it or the run is over.
fn attach(at: Option<String>, wanted: Option<&str>, vi: bool) -> Result<(), String> {
    let machine = window::attach::Machine::named(at)?;
    let bureau = match machine {
        // Before any thread; a keychain is asked only once a command needs it.
        window::attach::Machine::Here => (wallet().and_then(|wallet| wallet.swept()))
            .map(|store| Bureau::Live(Holdings::new(store, app::EXARCH))),
        window::attach::Machine::At { .. } => Err(ELSEWHERE.into()),
    };
    let run = machine.chosen(wanted)?;
    let dial = || machine.dial(&run);
    let window =
        window::Window::open(&dial).map_err(|why| format!("could not attach to {run}: {why}"))?;
    let bureau = bureau.as_ref().map_err(String::as_str);
    let screen = || {
        // From here a terminal that closes ends the window, and not the process before it has
        // kept the draft.
        let (_mode, terminal, _warn) = TerminalState::probe_from_env();
        boot::face_process_signals(&terminal);
        tui::enter()
    };
    let begin = |_: &mut window::Window, _| Vec::new();
    watch(&machine, None, window, bureau, vi, screen, begin).map(drop)
}

/// Show `window` until he leaves it or the exarchate is over, and say what becomes of that; for
/// the rest as [`tui::run`].
fn watch(
    machine: &window::attach::Machine,
    founder: Option<&Founder>,
    window: window::Window,
    bureau: Result<&Bureau, &str>,
    vi: bool,
    screen: impl FnOnce() -> Result<tui::TerminalGuard, String>,
    begin: impl FnOnce(&mut window::Window, AgentId) -> Vec<String>,
) -> Result<tui::Left, String> {
    use tui::Left;
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let window::words::About { run, alone, .. } = window.about().clone();
    let name = window::found::named(&run);
    let founded = window.founded();
    let dial = || match &alone {
        Some(why) => Err(io::Error::other(why.clone())),
        None => machine.dial(&name),
    };
    let ctx = tui::CommandCtx {
        bureau,
        cwd: &cwd,
        dial: &dial,
        founder,
    };
    let list = machine.typed("list");
    let again = machine.typed(&format!("attach {name}"));
    let (left, seen) = tui::run(screen, window, &ctx, vi, begin).map_err(|why| {
        let ended = founder.map_or_default(|founder| {
            let flag = founder.launch.setting().flag();
            let run = quoted_any(&run);
            format!(". If it has ended: exarch{flag} --resume {run}")
        });
        format!("{why}\nWhether {name} lives, `{list}` says. To come back: {again}{ended}")
    })?;
    let restored = if seen.resumable() {
        "; `--resume` restores it"
    } else {
        ""
    };
    match left {
        _ if !founded => {}
        Left::Over => {
            if founder.is_some() && seen.said {
                ral_core::outln!("Run log: {run}/{}\n{}", record::RECORD, seen.usage());
            }
            ral_core::outln!("The exarchate is dissolved{restored}.");
            // So that whoever resumes it next finds it free.
            if founder.is_some() && seen.said {
                let _ = app::ManagedRun::named(run.as_ref()).map(|it| app::RunLock::soon(&it.run));
            }
        }
        Left::Quit => ral_core::outln!(
            "{name} was told to end and has not said that it has: `{list}` says whether it lives."
        ),
        _ if founder.is_some() && !seen.said || alone.is_some() => {
            ral_core::outln!("The exarchate ends with this window{restored}.");
        }
        _ => {
            ral_core::outln!("You have left {name}. To come back: {again}");
            if matches!(machine, window::attach::Machine::Here) {
                window::found::warn_of_logout();
            }
        }
    }
    Ok(left)
}

fn resume_options(mode: Frontend, stage: Option<&Stage>) -> recover::ResumeOptions {
    recover::ResumeOptions {
        now: app::now_unix_ms(),
        headless: mode.is_headless(),
        seed: stage.map(|s| {
            let (kind, text) = s.seed();
            (kind, text.to_owned())
        }),
        resume_on_reset: !mode.is_headless(),
        shells: recover::Shells::Here,
    }
}

/// [`Host::start`] or [`Host::resume`], short of the configuration, the prompt and the engine.
type Begin<'a> =
    Box<dyn FnOnce(agent::LaunchConfig, String, agent::LaunchEngine) -> io::Result<Begun> + 'a>;
type Begun = (Host, Vec<(AgentId, PostId)>);

/// What a claimed run is resumed from.
type ToResume = (
    recover::ValidatedTree,
    recover::Admitted,
    recover::ResumeOptions,
);

type RunOf = (
    Option<runs::Unbegun>,
    OwnDir,
    app::RunLock,
    Option<ToResume>,
);

/// The run that `resume` opens again, or a new one of the project at `cwd`. A detached one that no
/// window could come to is refused here, before anything of it is touched.
fn run_of(resume: Option<Resume>, cwd: &Path, mode: Frontend) -> Result<RunOf, String> {
    // In this order, so that a refusal drops the lock before the folder is cleared.
    let (unbegun, run, lock, from) = if let Some(resume) = resume {
        let from = (resume.tree, resume.admitted, resume.options);
        (None, resume.run, resume.lock, Some(from))
    } else {
        runs::sweep_unbegun(app::EXARCH, cwd);
        let (run, lock) = app::EXARCH.new_run(cwd)?;
        (runs::Unbegun::of(cwd, &run), run, lock, None)
    };
    if matches!(mode, Frontend::Served { detached: true, .. }) {
        window::socket::Socket::bind(app::EXARCH, &run_name(&run))
            .map_err(|why| format!("no window could ever come to a detached exarchate: {why}"))?;
    }
    Ok((unbegun, run, lock, from))
}

/// The accounts of a launch, and what it is to run on.
struct Opened {
    bureau: Arc<Bureau>,
    /// Or why the launch names none, where that is news.
    choice: Result<Choice, Option<String>>,
    tuning: Tuning,
    roles: provider::roles::Roles,
}

/// A launch that has its run's folder, until that run is over.
struct Launching<'a> {
    c: &'a cli::Launch,
    mode: Frontend,
    run: &'a OwnDir,
    info: SessionInfo<'a>,
    opened: Opened,
    disk_warn_bytes: Option<u64>,
    search: bool,
    process: &'a Process,
}

/// A frontend that is ready for the run's agents to begin.
enum Entered {
    Headless(headless::OutputFormat),
    Served {
        stderr: redirect::Stderr,
        /// Without one, why no window but the founder's can come.
        socket: Result<window::socket::Socket, String>,
        founder: FounderStream,
    },
}

impl Launching<'_> {
    /// Begin the run on the engine that `reach` gets, or go on with the one `resumed`, and stay
    /// until it is over.
    fn host(
        &self,
        stage: Option<Stage>,
        resumed: Option<ToResume>,
        system: String,
        reach: impl FnOnce(&Scope) -> Result<agent::LaunchEngine, String>,
    ) -> Result<(), String> {
        let (entered, (host, staged)) = self.begin(stage, resumed, |config, begin| {
            let engine = reach(&self.process.stop.0)?;
            begin(config, system, engine).map_err(|why| why.to_string())
        })?;
        let result = self.attend(entered, &host, &staged);
        combine_failures(result, &host.end())
    }

    fn build(&self, choice: &Choice, tuning: &Tuning) -> Result<Arc<Provider>, String> {
        let (cap, admit) = (self.c.on.max_tokens, provider::unrecorded());
        self.opened.bureau.build(choice, tuning, cap, &admit)
    }

    /// Ready the frontend, and `open` a new run with its model and its first words, or the one
    /// `resumed`.
    fn begin<T>(
        &self,
        stage: Option<Stage>,
        resumed: Option<ToResume>,
        open: impl FnOnce(agent::LaunchConfig, Begin<'_>) -> Result<T, String>,
    ) -> Result<(Entered, T), String> {
        let named = match &self.opened.choice {
            Ok(choice) => Ok(self.build(choice, &self.opened.tuning)?),
            Err(why) => Err(why.as_deref().unwrap_or("no model is chosen")),
        };
        let provider = named.clone();
        let begin: Begin<'_> = if let Some((tree, admitted, options)) = resumed {
            // A window shows it from the log.
            if self.mode.is_headless()
                && let Some(warning) = options.shells.warning()
            {
                ral_core::errln!("exarch: {warning}");
            }
            Box::new(move |cfg, system, engine| {
                let named = provider.as_ref().ok();
                Host::resume(cfg, system, engine, named, tree, admitted, &options)
            })
        } else {
            let provider = provider.map_err(|why| unchosen(why, self.mode))?;
            Box::new(move |config, system, engine| {
                let grants = RecordedGrants::default();
                Host::start(config, system, engine, provider, grants, stage)
            })
        };
        let entered = self.enter()?;
        let begun = open(self.config(&self.process.stop.0), begin)?;
        if let Ok(provider) = named {
            self.remember(&provider);
        }
        Ok((entered, begun))
    }

    fn enter(&self) -> Result<Entered, String> {
        let run = self.run;
        Ok(match self.mode {
            Frontend::Headless(format) => Entered::Headless(format),
            Frontend::Served { .. } => {
                let unredirected = |e| format!("could not redirect the output for {run}: {e}");
                let stderr = redirect::stderr_to(run).map_err(unredirected)?;
                window::found::console(run).map_err(unredirected)?;
                let founder = self.process.founder.take();
                let socket = window::socket::Socket::bind(app::EXARCH, &run_name(run));
                Entered::Served {
                    stderr,
                    socket: socket.map_err(|why| why.to_string()),
                    founder: founder.expect("a served one is entered once"),
                }
            }
        })
    }

    /// Save the model that the run began on, for the next launch here.
    fn remember(&self, provider: &Provider) {
        if let Ok(project) = app::EXARCH.project(self.info.sandbox.cwd.as_path()) {
            let _ = provider::state::save(&project, &State::of(provider.selected()));
        }
    }

    fn attend(
        &self,
        entered: Entered,
        host: &Host,
        staged: &[(AgentId, PostId)],
    ) -> Result<(), String> {
        let (run, info, bureau) = (self.run, &self.info, &self.opened.bureau);
        match entered {
            Entered::Headless(format) => {
                let &[(root, seed)] = staged else {
                    return Err("headless launch did not stage exactly one root submission".into());
                };
                let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
                let terminal = err.is_terminal();
                let selected = host.port().selected(root);
                headless::Headless::new(root, &mut out, &mut err, terminal).run(
                    &host.port(),
                    host.feed(),
                    info,
                    selected.as_ref(),
                    run,
                    seed,
                    format,
                )
            }
            Entered::Served {
                stderr,
                socket,
                founder: (input, output),
            } => {
                let stays = matches!(
                    self.mode,
                    Frontend::Served {
                        detached: true,
                        words_follow: false
                    }
                );
                let alone = socket.as_ref().err().cloned();
                let lone = alone.is_some();
                let hub = hub(host, info, run, bureau, alone);
                hub.host(host.feed(), |_| {
                    hub.open_to(socket.as_ref().ok(), |lent| {
                        // The founder reads our stderr until here, to say why a founding failed.
                        stderr.keep();
                        let (lent, run) = (Arc::clone(lent), run.clone());
                        // Not joined: a founder that does not read holds up nobody.
                        std::thread::Builder::new()
                            .spawn(move || {
                                drop(lent.hub.serve(input, output));
                                let ends = lone || !stays && recover::unsaid(&run);
                                // Before `lent`, whose end is waited for.
                                drop(run);
                                if ends {
                                    lent.hub.end_run();
                                }
                            })
                            .map_err(|why| format!("the founder cannot be served: {why}"))?;
                        hub.wait_over();
                        Ok(())
                    })
                })
            }
        }
    }

    /// The launch's configuration under the parsed command line, which `stop` stops.
    fn config(&self, stop: &Scope) -> agent::LaunchConfig {
        let (c, headless) = (self.c, self.mode.is_headless());
        agent::LaunchConfig {
            stop: Some(stop.clone()),
            run_dir: self.run.clone(),
            returns: headless,
            ground: None,
            sandbox: Some(self.info.sandbox.clone()),
            helper_idle: c.helper_idle,
            max_tokens: c.on.max_tokens,
            tools: if c.chat {
                provider::Toolset::default()
            } else {
                provider::Toolset::offered(c.thinking_tool)
            },
            resume_on_reset: !headless,
            disk_warn_bytes: self.disk_warn_bytes,
            fuel: agent::SPAWN_FUEL,
            search: self.search,
            bureau: Arc::clone(&self.opened.bureau),
            roles: self.opened.roles.clone(),
        }
    }
}

/// The accounts and the model that the launch opens on, and the roles minted on its bureau. A run
/// that is `resumed` keeps its own model unless `on` names one.
fn prepare_provider(
    on: &cli::ModelFlags,
    cwd: &CwdPath,
    holdings: &Holdings,
    resumed: bool,
) -> Result<Opened, String> {
    let own = resumed && on.model.is_none();
    if own && (on.provider.is_some() || on.effort.is_some() || on.max_tokens.is_some()) {
        return Err(
            "a resumed exarchate keeps its own model, with its account, effort and output limit: \
             to change one of them, pass --model NAME too"
                .into(),
        );
    }
    let available = holdings.store.lock_ignore_poison().available();
    let state = app::EXARCH.existing_project(cwd.as_path())?;
    let saved = state.as_ref().and_then(provider::state::load);
    let tuning = Tuning::at(on.effort.as_deref())?;
    let admit = provider::unrecorded();
    let listing =
        |account: &provider::Account, ask: Ask<'_>| holdings.catalog.listing(account, ask, &admit);
    let opening = if own {
        Opening::Choose(None)
    } else {
        opening(
            on.provider.as_deref(),
            on.model.as_deref(),
            on.via.as_ref(),
            saved.as_ref(),
            &available,
            listing,
        )?
    };
    let roles = provider::roles::bindings(
        &on.role,
        &on.role_provider,
        &on.role_via,
        &available,
        listing,
    )?;
    let bureau = Arc::new(Bureau::Live(holdings.clone()));
    let roles = provider::roles::Roles::mint(roles, &bureau, &tuning, on.max_tokens)?;
    let choice = match opening {
        Opening::Named(choice) => {
            // A wrong name ends the launch before anything is made.
            let _ = bureau.build(&choice, &tuning, on.max_tokens, &admit)?;
            Ok(choice)
        }
        Opening::Restored(choice) => Ok(choice),
        Opening::Choose(why) => Err(why),
    };
    Ok(Opened {
        bureau,
        choice,
        tuning,
        roles,
    })
}

/// [`wallet::Wallet::refresh`] from exarch's own stores.
fn reread(store: &Mutex<CredentialStore>) -> wallet::Unread {
    wallet().map_or_else(|why| [why].into(), |wallet| wallet.refresh(store))
}

/// What a window says of the accounts of an exarchate on another machine.
const ELSEWHERE: &str = "the accounts are kept on the exarchate's machine: use /model, /login, \
                         /providers and /limits in a window there";

fn wallet() -> Result<wallet::Wallet, String> {
    wallet::Wallet::of(app::EXARCH, config::CONFIG_FILE, config::LABEL)
        .map_err(|error| error.to_string())
}

/// What a launch without a window to choose a model in is told.
fn unchosen(why: &str, mode: Frontend) -> String {
    let whom = if mode.is_headless() {
        "for a headless run"
    } else {
        "to `exarch --detach`, which has no screen to pick one on"
    };
    format!(
        "{why}: pass --model NAME {whom}. Its provider needs an API key in the environment (e.g. \
         ANTHROPIC_API_KEY), one stored with /providers, or a plan signed in to with `exarch login`"
    )
}

/// What the window's opening card says of the launch.
fn session_info<'a>(
    c: &'a cli::Launch,
    sandbox: &'a policy::Sandbox,
    system: &str,
) -> SessionInfo<'a> {
    SessionInfo {
        system_size: system.len(),
        system_files: &c.system_files,
        sandbox,
        at: c.at.as_deref(),
    }
}

fn about(
    info: &SessionInfo<'_>,
    run: &OwnDir,
    resumed: BTreeMap<AgentId, Resumed>,
    alone: Option<String>,
) -> window::words::About {
    window::words::About {
        folder: ral_core::path::shown(&info.sandbox.cwd),
        run: ral_core::path::shown(run.path()),
        card: card::session::session_card(info),
        resumed,
        alone,
    }
}

/// What serves the windows of `host`'s run.
fn hub(
    host: &Host,
    info: &SessionInfo<'_>,
    run: &OwnDir,
    bureau: &Arc<Bureau>,
    alone: Option<String>,
) -> Arc<window::serve::Hub> {
    let about = about(info, run, host.resumed().clone(), alone);
    let project =
        (app::EXARCH.project(info.sandbox.cwd.as_path())).map_err(|error| error.to_string());
    let bureau = Arc::clone(bureau);
    window::serve::Hub::new(host.port(), bureau, about, project, Arc::new(reread))
}

/// Run with every engine at the place `name`. The run, its log and its keys stay here.
#[cfg(unix)]
fn run_at(
    c: &cli::Launch,
    mode: Frontend,
    sandbox: &policy::Sandbox,
    process: &Process,
    stage: Option<Stage>,
    resume: Option<Resume>,
    name: &str,
) -> Result<(), String> {
    let cwd = &sandbox.cwd;
    let profile = policy::parse_profile(&sandbox.base).map_err(|e| e.plain())?;
    let ceiling = policy::profile_grant(profile).map_err(|e| e.plain())?;
    let search = net_policy::for_profile(profile)?.search;
    let place = config::place(name)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = prepare_provider(&c.on, cwd, &process.holdings, resume.is_some())?;
    let system = prompt::assemble_far(&c.system_files, !mode.is_headless(), c.edit)?;
    let (_unbegun, run, _lock, mut resumed) = run_of(resume, cwd.as_path(), mode)?;
    let stop = &process.stop.0;
    if let Some((tree, _, options)) = &mut resumed {
        let engines = tree.replay.engines();
        let unsaid = place::retire(name, place.clone(), run.clone(), engines, stop)
            .map_err(|e| format!("cannot resume {run}, whose shells were at '{name}': {e}"))?;
        let place = name.to_owned();
        options.shells = match unsaid {
            None => recover::Shells::Ended { place },
            Some(why) => recover::Shells::Unsaid {
                place,
                why: why.to_string(),
            },
        };
    }
    let launching = Launching {
        info: session_info(c, sandbox, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        process,
    };
    let reach = |stop: &Scope| {
        place::launch(name, place, run.clone(), ceiling, stop).map_err(|e| match stop.poll() {
            Ok(()) => e.to_string(),
            Err(_) => format!("the wait for the place '{name}' was stopped"),
        })
    };
    launching.host(stage, resumed, system, reach)
}

/// What exarch's machine boots.
#[cfg(feature = "vm")]
const ROOTFS: vm_manager::RootfsFlavor = vm_manager::RootfsFlavor::Dev;

/// Run with every engine in a machine of the run's own, a new one where it is resumed.
#[cfg(feature = "vm")]
fn run_vm(
    c: &cli::Launch,
    mode: Frontend,
    sandbox: &policy::Sandbox,
    process: &Process,
    terminal: TerminalState,
    stage: Option<Stage>,
    mut resume: Option<Resume>,
) -> Result<(), String> {
    let cwd = &sandbox.cwd;
    let profile = policy::parse_profile(&sandbox.base).map_err(|e| e.plain())?;
    let (house, read_only) = (&ground::IN_MACHINES, profile.confines_writes());
    let (tenures, left) = match resume.as_ref().filter(|_| c.folders.is_empty()) {
        Some(resume) => ground::share_again(house, resume.tree.replay.shared(), read_only),
        None => (opening_shares(&c.folders, cwd.as_path(), profile)?, vec![]),
    };
    if let Some(resume) = &mut resume {
        resume.options.shells = recover::Shells::NewMachine { left };
    }
    let ceiling = policy::profile_grant(profile).map_err(|e| e.plain())?;
    let net_policy = net_policy::for_profile(profile)?;
    let opened = prepare_provider(&c.on, cwd, &process.holdings, resume.is_some())?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    // Last of the checks: detection may inflate and hash the boot media.
    let hypervisor = vm_manager::detect(vm::boot_media(app::EXARCH, ROOTFS)?)
        .map_err(|e| e.worded(|path| ral_core::path::shown(path)).to_string())?;
    // Until here a signal ends the process.
    boot::face_process_signals(&terminal);
    let (_unbegun, run, lock, resumed) = run_of(resume, cwd.as_path(), mode)?;
    let host_folders: Vec<_> = tenures.iter().map(|had| had.share().folder).collect();
    let system = prompt::assemble_guest(
        &c.system_files,
        &host_folders,
        !mode.is_headless(),
        c.edit,
        profile,
    )?;
    let launching = Launching {
        info: session_info(c, sandbox, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search: net_policy.search,
        process,
    };
    let shared = vm::shared_of(&tenures);
    let (entered, (guest, staged)) = launching.begin(stage, resumed, |mut config, begin| {
        // Nothing stops a boot, so the start asks once that is over.
        let booted = vm::boot(app::EXARCH, &*hypervisor, net_policy)?;
        vm::Guest::start(booted, ceiling, &shared, |mounts, engine| {
            let place = ground::Place::Machine(mounts);
            let shares = ground::Shares::new(house, Some(profile), place, tenures);
            config.ground = Some(std::sync::Mutex::new(Box::new(shares)));
            begin(config, system, engine)
        })
    })?;
    let result = launching.attend(entered, guest.host(), &staged);
    combine_failures(result, guest.end(lock).err().as_slice())
}

/// The folders a `--vm` launch opens with: each of `chosen`, else the launch directory, as
/// [`vm::opening_folders`] admits them, read-only wherever `profile` confines writes.
///
/// # Errors
/// [`vm::opening_folders`]'s.
#[cfg(feature = "vm")]
fn opening_shares(
    chosen: &[(std::path::PathBuf, bool)],
    launch_cwd: &Path,
    profile: policy::Profile,
) -> Result<Vec<vm::Tenure>, String> {
    let chosen: Vec<_> = if chosen.is_empty() {
        vec![(launch_cwd, false)]
    } else {
        (chosen.iter())
            .map(|(path, read_only)| (path.as_path(), *read_only))
            .collect()
    };
    let read_only = profile.confines_writes();
    let admit = |path: &Path| ground::IN_MACHINES.open(path, true);
    vm::opening_folders(chosen, admit, read_only)
        .map_err(|why| format!("{why} (Without --folder, the launch directory is shared.)"))
}

fn combine_failures(result: Result<(), String>, failures: &[String]) -> Result<(), String> {
    match (result, failures.is_empty()) {
        (result, true) => result,
        (Ok(()), false) => Err(failures.join("\n")),
        (Err(error), false) => Err(format!("{error}\n{}", failures.join("\n"))),
    }
}

fn export(target: &Path, agent: Option<&str>, out: Option<&Path>) -> Result<(), String> {
    let managed = app::ManagedRun::named(target).map_err(|why| {
        format!(
            "could not open {} for export: {why}",
            ral_core::path::shown(target)
        )
    })?;
    tui::export_run(&managed, agent, out)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{Frontend, Host, Launching, Opened, Process, session_info};
    use crate::agent::LaunchEngine;
    use crate::app::{self, Scratch};
    use crate::provider::Holdings;
    use crate::provider::credential::CredentialStore;
    use crate::provider::roles::Roles;
    use crate::provider::scripted::Script;
    use crate::provider::{Bureau, Provider, Tuning};
    use clap::Parser;
    use ral_core::own::OwnDir;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    pub(crate) fn with_xdg_home(test: &str, body: impl FnOnce(&Path)) {
        const CHILD: &str = "EXARCH_XDG_TEST_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            let home = Path::new(&home);
            body(home);
            std::fs::write(home.join("finished"), b"").unwrap();
            return;
        }
        let home = OwnDir::for_test("xdg-home").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, home.path())
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .current_dir(home.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{test}: {status}");
                assert!(
                    home.try_stat("finished").unwrap().is_some(),
                    "{test} did not run"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let killed = child.kill();
        let exited = child.wait();
        panic!("{test} exceeded its deadline; kill: {killed:?}; exit: {exited:?}");
    }

    #[test]
    fn the_fleet_starts_with_the_parsed_helper_idle() {
        let process = Process {
            holdings: Holdings::offline_for_test(CredentialStore::default()),
            stop: crate::signals::stop(),
            founder: std::cell::Cell::default(),
        };
        let found = |args: &[&str]| {
            let scratch = Arc::new(Scratch::for_test(app::EXARCH, "launch-config").unwrap());
            let c = crate::cli::Cli::try_parse_from(
                std::iter::once("exarch").chain(args.iter().copied()),
            )
            .unwrap();
            let sandbox = crate::policy::Sandbox::for_test("dangerous");
            let cfg = Launching {
                c: &c.launch,
                mode: Frontend::of(&c),
                run: &scratch.test_sibling("run").unwrap(),
                info: session_info(&c.launch, &sandbox, ""),
                opened: Opened {
                    bureau: Arc::new(Bureau::scripted([])),
                    choice: Err(None),
                    tuning: Tuning::default(),
                    roles: Roles::default(),
                },
                disk_warn_bytes: None,
                search: false,
                process: &process,
            }
            .config(&crate::signals::stop().0);
            let engine = LaunchEngine::for_test(scratch);
            let provider = Arc::new(Provider::scripted("test-model", Script::new()));
            Host::start(
                cfg,
                "system".into(),
                engine,
                provider,
                ral_core::protocol::RecordedGrants::default(),
                None,
            )
            .unwrap()
            .0
        };
        for (args, idle) in [
            (&[][..], crate::agent::fleet::HELPER_IDLE),
            (&["--helper-idle", "90m"][..], Duration::from_mins(90)),
        ] {
            let host = found(args);
            assert_eq!(host.fleet().launch.policy.helper_idle, idle);
            assert_eq!(host.end(), [] as [String; 0]);
        }
    }

    #[cfg(feature = "vm")]
    #[test]
    fn opening_folders_are_admitted_named_in_order_and_kept_apart() {
        use super::opening_shares;
        use crate::policy::Profile;
        let tmp = tempfile::tempdir().unwrap();
        let alpha = tmp.path().join("alpha");
        let beta = tmp.path().join("beta");
        let other_beta = tmp.path().join("other").join("beta");
        for dir in [&alpha.join("sub"), &beta, &other_beta] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let named = |chosen: &[(std::path::PathBuf, bool)], launch: &std::path::Path, profile| {
            opening_shares(chosen, launch, profile).map(|folders| {
                (folders.iter())
                    .map(|tenure| (tenure.name.as_str().to_owned(), tenure.share().read_only))
                    .collect::<Vec<_>>()
            })
        };
        let chosen = [(alpha.clone(), false), (beta, true), (other_beta, false)];
        assert_eq!(
            named(&chosen, tmp.path(), Profile::Reasonable).unwrap(),
            [
                ("alpha".to_owned(), false),
                ("beta".to_owned(), true),
                ("beta 2".to_owned(), false)
            ]
        );
        assert_eq!(
            named(&[], &alpha, Profile::ReadOnly).unwrap(),
            [("alpha".to_owned(), true)],
            "the launch directory is shared, and a confining profile makes it read-only"
        );
        let nested = [(alpha.clone(), false), (alpha.join("sub"), false)];
        assert!(named(&nested, tmp.path(), Profile::Reasonable).is_err());
        let many: Vec<_> = (0..=vm_manager::MAX_FOLDERS)
            .map(|i| (tmp.path().join(format!("extra-{i}")), false))
            .collect();
        let why = named(&many, tmp.path(), Profile::Reasonable).unwrap_err();
        assert!(why.starts_with("Nothing was shared"), "{why}");
    }
}
