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
pub mod account_store;
pub(crate) mod agent;
pub(crate) mod agent_directory;
pub mod app;
pub(crate) mod boot;
pub(crate) mod bus;
pub mod card;
mod child_stderr;
pub(crate) mod cli;
pub mod clock;
pub(crate) mod config;
mod crash;
pub(crate) mod enquiry;
pub mod failure;
mod file_lock;
#[cfg(feature = "vm")]
pub mod folders;
pub(crate) mod headless;
#[cfg(not(any(test, feature = "test-util")))]
pub(crate) mod host;
#[cfg(any(test, feature = "test-util"))]
pub mod host;
pub(crate) mod latch;
mod launcher;
pub(crate) mod library;
pub mod net_policy;
pub(crate) mod picture;
pub(crate) mod place;
pub mod policy;
pub mod product;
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
#[cfg(all(feature = "vm", not(any(test, feature = "test-util"))))]
pub(crate) mod vm;
#[cfg(all(feature = "vm", any(test, feature = "test-util")))]
pub mod vm;
pub mod window;

use bus::Idle;
use clap::{ArgMatches, CommandFactory, FromArgMatches};
use host::{Host, Stage};
use launcher::{Launcher, NextWindow};
use product::Product;
use provider::credential::CredentialStore;
use provider::models::ListingNeed;
use provider::state::{Opening, State, opening};
use provider::{Choice, Named, Pick, Provider, ProviderSource, ProviderStores, Tuning};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, spelled};
use ral_core::process::{AmbientForward, Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use ral_core::syntax::quoted_any;
use record::{AgentId, PostId, Resumed, ShellLocation, recover};
use runs::Resume;
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs::File,
    io::{self, IsTerminal, PipeReader},
    path::Path,
    sync::{Arc, Mutex},
};
use window::attach::Machine;
use window::serve::Finally;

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
    /// Whose project it is.
    pub folder: &'a Path,
    /// The place where the agent's shell runs, if not here.
    pub at: Option<&'a str>,
}

/// Dispatch a re-executed role or serve `product` under [`SERVE`].
/// Returns only when the app should open a window.
pub fn main(product: &'static Product) {
    exit_if_re_exec_child();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|first| first == SERVE)
    {
        ral_core::invocation::exit_if_served(Some(run(product)));
    }
    provider::move_credentials();
}

/// The first flag passed by the starting window.
const SERVE: &str = "--serve";

/// Run the command line for `product`. Returns the exit code, any failure already reported.
pub fn run(product: &'static Product) -> u8 {
    let matches = cli::Cli::command().get_matches();
    let c = cli::Cli::from_arg_matches(&matches).unwrap_or_else(|why| why.exit());
    // A served exarchate's starter names the program when it prints the failure.
    let served = c.serve;
    provider::move_credentials();
    let done = dispatch(product, &matches, c);
    if let Err(why) = &done {
        // A host failure already opens with the name.
        let why = why.strip_prefix("exarch: ").unwrap_or(why);
        let name = if served { "" } else { "exarch: " };
        ral_core::errln!("{name}{why}");
    }
    // A no-op off Windows, where it reverts this session's grant ACEs.
    ral_core::authority::sandbox::teardown_session();
    done.is_err().into()
}

fn dispatch(
    product: &'static Product,
    matches: &ArgMatches,
    mut c: cli::Cli,
) -> Result<(), String> {
    if product.workspace.is_none() && !c.launch.vm && !c.launch.folders.is_empty() {
        return Err("--folder needs --vm: without a machine the agent works in this folder".into());
    }
    if !product.takes_base && c.launch.base.is_some() {
        return Err(format!(
            "{} takes no --base: it sets its own permissions",
            product.name
        ));
    }
    if product.workspace.is_some() && (c.launch.extend.is_some() || !c.launch.restrict.is_empty()) {
        return Err(format!(
            "{} takes no --extend and no --restrict",
            product.name
        ));
    }
    if c.serve {
        // Before the keys that a starter hands on are read by anyone.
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
            cli::Command::Dissolve { name } => {
                let run = Machine::Here(app::EXARCH).chosen(Some(&name))?;
                window::dissolve(app::EXARCH, &run)
                    .map(|(wrong, said)| ral_core::outln!("{wrong}{said}"))
            }
            cli::Command::Window { run } => window::attach::window(run.as_deref()),
        };
    }
    if c.detach && !c.serve {
        let words = cli::load_seed(c.prompt, c.launch.file)?;
        let store = product.account_store()?.swept()?;
        // One that waits for words is not to outlive a starter who goes before they are heard.
        let mut flags = cli::again(matches, &["prompt", "file"]);
        if words.is_some() {
            flags.push("--words-follow".into());
        }
        return window::start::detach(&flags, &store, words);
    }
    if !c.serve && !c.is_headless() {
        return windowed(matches.clone(), c.launch, c.vi);
    }
    launch(product, c.launch, mode, c.prompt)
}

/// Plain `exarch`: a window on an exarchate that it starts or takes up, and on each that he goes
/// to from there.
fn windowed(matches: ArgMatches, mut launch: cli::Launch, vi: bool) -> Result<(), String> {
    let mut words = cli::load_seed(None, launch.file.take())?;
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let resume = launch.resume.take();
    let stores = ProviderStores::new(
        product::EXARCH_PRODUCT.account_store()?.prepare()?,
        app::EXARCH,
    );
    let opened = prepare_provider(
        app::EXARCH,
        &launch.on,
        cwd.as_path(),
        &stores,
        resume.is_some(),
    )?;
    let launcher = Launcher {
        matches,
        launch,
        cwd,
        stores,
        provider_source: opened.provider_source,
        tuning: opened.tuning,
    };
    let mut next_window = match resume {
        Some(target) => launcher.resumed(target.as_deref())?,
        None => launcher.start_new(opened.choice)?,
    };
    if !io::stdout().is_terminal() {
        return Err("a window needs a terminal, and --prompt or --detach none".into());
    }
    // Until here a signal ends the process.
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    let (mut picked, mut unsent) = (None::<Box<Pick>>, Vec::new());
    loop {
        let window = match next_window {
            NextWindow::Window(window) => *window,
            NextWindow::Flags(flags) => launcher.start(&flags)?,
        };
        let begin = |window: &mut window::Window, root| {
            if window.started() {
                // No flag says all of it.
                if let Some(pick) = picked.take() {
                    window.model(root, Named::of(&pick));
                }
                // Never by the box, where they could be a command.
                if let Some(words) = words.take() {
                    window.post(root, words);
                }
            }
            std::mem::take(&mut unsent)
        };
        let (here, provider_source) = (Machine::Here(app::EXARCH), Ok(&*launcher.provider_source));
        match watch(
            &here,
            Some(&launcher),
            window,
            provider_source,
            vi,
            tui::enter,
            begin,
        )? {
            tui::Left::For(next) => (next_window, picked) = (next, None),
            tui::Left::Picked(pick, text) => {
                next_window = launcher.start_new(Ok(pick.choice.clone()))?;
                (picked, unsent) = (Some(pick), vec![text]);
            }
            tui::Left::Ended if words.is_some() => {
                return Err(
                    "the exarchate ended before what --file says could be said to it".into(),
                );
            }
            tui::Left::Ended | tui::Left::Quit | tui::Left::Detached => return Ok(()),
        }
    }
}

fn launch(
    product: &'static Product,
    mut c: cli::Launch,
    mode: Frontend,
    prompt: Option<String>,
) -> Result<(), String> {
    let stage = if c.carry_on {
        Some(Stage::Continue)
    } else {
        cli::load_seed(prompt, c.file.take())?.map(Stage::Prompt)
    };
    if mode.is_headless() && stage.is_none() {
        return Err("headless mode needs a nonblank --prompt or --file, or --resume --continue where an agent that answers to you was interrupted".into());
    }
    let location = c.location();
    if location == ShellLocation::Machine {
        // First, so a host that cannot run a machine refuses before anything is set up.
        #[cfg(feature = "vm")]
        product.machine()?;
        #[cfg(not(feature = "vm"))]
        return Err(
            "--vm is unavailable: this exarch binary was built without the `vm` feature".into(),
        );
    }
    #[cfg(feature = "vm")]
    if product.only_in_machine && location != ShellLocation::Machine && product.machine().is_ok() {
        return Err(format!(
            "{name} works only in its own machine, and that machine can run on this computer now, \
             so nothing was started. Quit and reopen {name} to work in the machine.",
            name = product.name
        ));
    }
    #[cfg(not(unix))]
    if let ShellLocation::At(name) = &location {
        return config::place(name).map(drop);
    }
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    // Before the accounts are looked for, and without making anything.
    let resume = (c.resume.take())
        .map(|target| {
            let mut options = resume_options(mode, stage.as_ref());
            if location == ShellLocation::Chat {
                options.shells = recover::Shells::None;
            }
            runs::select(cwd.as_path(), target.as_deref(), options, &location)
        })
        .transpose()?;
    // An app's is restored under the profile that it had, and never under a guessed one.
    if product.workspace.is_some()
        && product.takes_base
        && c.base.is_none()
        && let Some(resume) = &resume
    {
        let profile = resume.tree.replay.profile().ok_or_else(|| {
            format!(
                "{} cannot be reopened: its log does not record the permissions it worked \
                 under. Begin a new one, or name them with --base.",
                resume.run
            )
        })?;
        c.base = Some(profile.to_string());
    }
    let account_store = product.account_store()?;
    let swept = account_store.swept()?;
    // Use saved idle limits where the command line does not set them.
    let (agent_idle, exarchate_idle) = account_store.idles()?;
    c.agent_idle = c.agent_idle.or(agent_idle);
    c.exarchate_idle = c.exarchate_idle.or(exarchate_idle);
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    if location != ShellLocation::Machine {
        boot::face_process_signals(&terminal);
    }
    let process = Process::take(product, mode, swept)?;
    for file in &mut c.system_files {
        *file = spelled(file).map_err(|why| why.to_string())?.into_inner();
    }
    // The log of an app's has none.
    let had = resume.as_ref().filter(|_| product.workspace.is_none());
    let sandbox = sandbox(&c, cwd, had)?;
    #[cfg(feature = "vm")]
    if let Some(workspace) = product.workspace
        && location == ShellLocation::Here
    {
        return run_given(&c, mode, &sandbox, &process, terminal, resume, workspace);
    }
    match location {
        #[cfg(unix)]
        ShellLocation::At(name) => run_at(&c, mode, &sandbox, &process, stage, resume, &name),
        #[cfg(feature = "vm")]
        ShellLocation::Machine => run_vm(&c, mode, &sandbox, &process, terminal, stage, resume),
        _ => run_local(&c, mode, &sandbox, &process, terminal, stage, resume),
    }
}

/// Reuse the recorded sandbox on resume unless `--base` overrides it.
/// A resumed launch keeps the recorded working directory.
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
        extend: read(c.extend.as_slice(), "--extend")?.pop().map(Box::new),
        restrict: read(&c.restrict, "--restrict")?,
        cwd: had.and_then(Result::ok).map_or(here, |had| had.cwd),
    })
}

/// Process state acquired once per launch.
struct Process {
    product: &'static Product,
    stores: ProviderStores,
    /// The cancellation scope that receives signals until the run takes over.
    stop: (SessionScope, AmbientForward),
    /// A served exarchate's pipes to its starter, taken when serving begins.
    /// Closing the starter's end cancels `stop`.
    starter: Cell<Option<StarterPipes>>,
}

/// The pipes between a served exarchate and the window that started it.
type StarterPipes = (PipeReader, File);

impl Process {
    /// The accounts, and what the project of `folder` runs on.
    fn opened(
        &self,
        on: &cli::ModelFlags,
        folder: &Path,
        resumed: bool,
    ) -> Result<LaunchAccounts, String> {
        prepare_provider(self.product.app, on, folder, &self.stores, resumed)
    }

    /// Read the vault, which may hang, so a signal or the starter's going ends the wait.
    fn take(
        product: &'static Product,
        mode: Frontend,
        swept: CredentialStore,
    ) -> Result<Self, String> {
        let stop = signals::stop();
        let starter = matches!(mode, Frontend::Served { .. })
            .then(|| window::start::aside(stop.0.clone()))
            .transpose()
            .map_err(|why| format!("could not take the starting window's stream: {why}"))?;
        let account_store = product.account_store()?;
        let store = boot::unless_stopped(&stop.0, move || account_store.read(swept))
            .ok_or("stopped while the accounts were read")?;
        Ok(Self {
            product,
            stores: ProviderStores::new(store, product.app),
            stop,
            starter: Cell::new(starter),
        })
    }
}

/// How a launch without a window of its own is attended.
#[derive(Clone, Copy)]
enum Frontend {
    Headless(headless::OutputFormat),
    /// The starter's window is on stdin and stdout, others come by the socket.
    Served {
        /// `--detach` started it, so without a socket it is refused.
        detached: bool,
        /// Until those words are heard, it is not to outlive its starter.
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
    let (product, cwd) = (process.product, &sandbox.cwd);
    let kept = (resume.is_some() && c.base.is_none()).then_some(
        "This is the sandbox that it had. To change it, pass --base too, and each --extend and \
         --restrict again.",
    );
    let bound = resume.as_mut().and_then(|resume| resume.scratch.take());
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = process.opened(&c.on, cwd.as_path(), resume.is_some())?;
    // Bound first, so that it goes last.
    let (_unbegun, run, lock, resumed) = run_of(product.app, resume, cwd.as_path(), mode)?;
    let scratch = scratch_of(product.app, bound, &run, lock)?;
    let uncleared = scratch.uncleared.clone();
    let own = ral_core::authority::sandbox::pinned_arg0();
    let stack = policy::for_invocation(scratch.spelling(), sandbox, own)
        .map_err(|e| e.with_hints(kept).plain())?;
    let search = !stack.offline() && net_policy::load()?.search;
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
    let launching = PendingLaunch {
        info: session_info(c, sandbox, cwd.as_path(), &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        uncleared,
        process,
    };
    launching.host(stage, resumed, system, None, |_| Ok(engine))
}

/// Run an app's with every engine here, over the folders that it is given.
#[cfg(feature = "vm")]
fn run_given(
    c: &cli::Launch,
    mode: Frontend,
    sandbox: &policy::Sandbox,
    process: &Process,
    terminal: TerminalState,
    mut resume: Option<Resume>,
    workspace: product::Workspace,
) -> Result<(), String> {
    let product = process.product;
    let profile = policy::parse_profile(&sandbox.base).map_err(|e| e.plain())?;
    let (folders, left) = shares(
        product,
        &c.folders,
        &sandbox.cwd,
        profile,
        resume.as_ref(),
        false,
    )?;
    if !left.is_empty() {
        return Err(left.join("\n"));
    }
    let project = folders::project_of(folders.first().map(|first| &first.folder)).to_owned();
    let bound = resume.as_mut().and_then(|resume| resume.scratch.take());
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = process.opened(&c.on, &project, resume.is_some())?;
    let (_unbegun, run, lock, resumed) = run_of(product.app, resume, &project, mode)?;
    let scratch = scratch_of(product.app, bound, &run, lock)?;
    let uncleared = scratch.uncleared.clone();
    let floor = ral_core::Runtime::bare(terminal)
        .map_err(|e| e.with_context("this computer cannot run a shell").plain())?;
    let here = folders::Here {
        workspace,
        scratch: Arc::clone(&scratch),
        baseline: floor.baseline().clone(),
    };
    let (stack, cwd, system) = here.grants_for(product, profile, &vm::shared_of(&folders))?;
    let search = !stack.offline() && net_policy::load()?.search;
    let engine = agent::LaunchEngine::home(scratch, cwd, stack, terminal).map_err(|e| e.plain())?;
    let shares = folders::Shares::new(product, profile, folders::Place::Here(here), folders);
    let launching = PendingLaunch {
        info: session_info(c, sandbox, &project, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        uncleared,
        process,
    };
    let folder_host: Shared = Mutex::new(Box::new(shares));
    launching.host(None, resumed, system, Some(folder_host), |_| Ok(engine))
}

/// The folders of an exarchate, which its agents may be given more of.
type Shared = Mutex<Box<dyn agent::FolderHost>>;

fn scratch_of(
    app: app::App,
    bound: Option<app::CheckedScratch>,
    run: &OwnDir,
    lock: app::RunLock,
) -> Result<Arc<app::Scratch>, String> {
    let scratch = match bound {
        Some(bound) => bound.open(lock),
        None => app::Scratch::start(app, run, lock),
    };
    (scratch.map(Arc::new)).map_err(|why| format!("scratch for {run}: {why}"))
}

/// The name of `run`'s folder, which is the run's own.
fn run_name(run: &OwnDir) -> String {
    ral_core::path::file_name(run.path()).map_or_default(ral_core::path::shown)
}

/// `exarch attach`: a window on a run, until he leaves it or the run is over.
fn attach(at: Option<String>, wanted: Option<&str>, vi: bool) -> Result<(), String> {
    let machine = Machine::named(at)?;
    let provider_source = match machine {
        // Before any thread; a keychain is asked only once a command needs it.
        Machine::Here(_) => (product::EXARCH_PRODUCT
            .account_store()
            .and_then(|account_store| account_store.swept()))
        .map(|store| ProviderSource::Live(ProviderStores::new(store, app::EXARCH))),
        Machine::At { .. } => Err(ELSEWHERE.into()),
    };
    let run = machine.chosen(wanted)?;
    let dial = || machine.dial(&run);
    let window =
        window::Window::open(&dial).map_err(|why| format!("could not attach to {run}: {why}"))?;
    let provider_source = provider_source.as_ref().map_err(String::as_str);
    let screen = || {
        // From here a terminal that closes ends the window, and not the process before it has
        // kept the draft.
        let (_mode, terminal, _warn) = TerminalState::probe_from_env();
        boot::face_process_signals(&terminal);
        tui::enter()
    };
    let begin = |_: &mut window::Window, _| Vec::new();
    watch(&machine, None, window, provider_source, vi, screen, begin).map(drop)
}

/// Show `window` until he leaves it or the exarchate is over, and say what becomes of that; for
/// the rest as [`tui::run`].
fn watch(
    machine: &window::attach::Machine,
    launcher: Option<&Launcher>,
    window: window::Window,
    provider_source: Result<&ProviderSource, &str>,
    vi: bool,
    screen: impl FnOnce() -> Result<tui::TerminalGuard, String>,
    begin: impl FnOnce(&mut window::Window, AgentId) -> Vec<String>,
) -> Result<tui::Left, String> {
    use tui::Left;
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let window::words::RunInfo { run, alone, .. } = window.run_info().clone();
    let name = window::start::named(&run);
    let started = window.started();
    let dial = || match &alone {
        Some(why) => Err(io::Error::other(why.clone())),
        None => machine.dial(&name),
    };
    let ctx = tui::CommandCtx {
        provider_source,
        cwd: &cwd,
        dial: &dial,
        launcher,
    };
    let list = machine.typed("list");
    let again = machine.typed(&format!("attach {name}"));
    let (left, log) = tui::run(screen, window, &ctx, vi, begin).map_err(|why| {
        let ended = launcher.map_or_default(|launcher| {
            let flag = launcher.launch.location().flag();
            let run = quoted_any(&run);
            format!(". If it has ended: exarch{flag} --resume {run}")
        });
        format!("{why}\nWhether {name} lives, `{list}` says. To come back: {again}{ended}")
    })?;
    match left {
        _ if !started => {}
        Left::Ended => {
            if launcher.is_some() && log.said() {
                ral_core::outln!("Record: {run}/{}\n{}", record::RECORD, log.usage());
            }
            ral_core::outln!("{}", dissolved(&run, &log));
        }
        Left::Quit => ral_core::outln!("{}", machine.unanswered(&name)),
        _ if launcher.is_some() && !log.said() || alone.is_some() => {
            let restored = restored(&log);
            ral_core::outln!("The exarchate ends with this window{restored}.");
        }
        _ => {
            ral_core::outln!("You have left {name}. To come back: {again}");
            if matches!(machine, Machine::Here(_)) {
                window::start::warn_of_logout();
            }
        }
    }
    Ok(left)
}

fn restored(log: &window::WindowLog) -> &'static str {
    if log.resumable() {
        "; `--resume` restores it"
    } else {
        ""
    }
}

/// What to say of the dissolved run. Where it can be resumed, returns once its lock
/// has had a chance to come free.
fn dissolved(run: &str, log: &window::WindowLog) -> String {
    // The folder of one to which nothing was said goes only if its lock is free.
    if log.said() {
        let _ = app::ManagedRun::named(run.as_ref()).map(|it| app::RunLock::soon(&it.run));
    }
    format!("The exarchate is dissolved{}.", restored(log))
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
type StartFn<'a> = Box<
    dyn FnOnce(agent::LaunchConfig, String, agent::LaunchEngine) -> io::Result<StartedHost> + 'a,
>;
type StartedHost = (Host, Vec<(AgentId, PostId)>);

/// The validated record, admitted state and options for a claimed run.
type ResumeInput = (
    recover::ValidatedTree,
    recover::Admitted,
    recover::ResumeOptions,
);

type RunParts = (
    Option<runs::Unbegun>,
    OwnDir,
    app::RunLock,
    Option<ResumeInput>,
);

/// The run that `resume` opens again, or a new one of the project at `cwd`. A detached one that no
/// window could come to is refused here, before anything of it is touched.
fn run_of(
    app: app::App,
    resume: Option<Resume>,
    cwd: &Path,
    mode: Frontend,
) -> Result<RunParts, String> {
    // In this order, so that a refusal drops the lock before the folder is cleared.
    let (unbegun, run, lock, from) = if let Some(resume) = resume {
        let from = (resume.tree, resume.admitted, resume.options);
        (None, resume.run, resume.lock, Some(from))
    } else {
        runs::sweep_unbegun(app, cwd);
        let (run, lock) = app.new_run(cwd)?;
        (runs::Unbegun::of(app, cwd, &run), run, lock, None)
    };
    if matches!(mode, Frontend::Served { detached: true, .. }) {
        window::socket::Socket::bind(app, &run_name(&run))
            .map_err(|why| format!("no window could ever come to a detached exarchate: {why}"))?;
    }
    Ok((unbegun, run, lock, from))
}

/// The accounts of a launch, and what it is to run on.
struct LaunchAccounts {
    provider_source: Arc<ProviderSource>,
    /// Or why the launch names none, where that is news.
    choice: Result<Choice, Option<String>>,
    tuning: Tuning,
    roles: provider::roles::Roles,
}

/// A launch that has its run's folder, until that run is over.
struct PendingLaunch<'a> {
    c: &'a cli::Launch,
    mode: Frontend,
    run: &'a OwnDir,
    info: SessionInfo<'a>,
    opened: LaunchAccounts,
    disk_warn_bytes: Option<u64>,
    search: bool,
    /// As [`app::Scratch::uncleared`].
    uncleared: Option<String>,
    process: &'a Process,
}

/// A frontend that is ready for the run's agents to begin.
enum ReadyFrontend {
    Headless(headless::OutputFormat),
    Served {
        stderr: redirect::Stderr,
        /// The socket for other windows, or the reason they cannot attach.
        socket: Result<window::socket::Socket, String>,
        starter: StarterPipes,
    },
}

impl PendingLaunch<'_> {
    /// Begin the run on the engine that `reach` gets, or go on with the one `resumed`, and stay
    /// until it is over.
    fn host(
        &self,
        stage: Option<Stage>,
        resumed: Option<ResumeInput>,
        system: String,
        folder_host: Option<Shared>,
        reach: impl FnOnce(&Scope) -> Result<agent::LaunchEngine, String>,
    ) -> Result<(), String> {
        let (entered, (host, staged)) = self.begin(stage, resumed, |mut config, begin| {
            config.folder_host = folder_host;
            let engine = reach(&self.process.stop.0)?;
            begin(config, system, engine).map_err(|why| why.to_string())
        })?;
        self.attend(entered, host, &staged, |host| host, Host::end)
    }

    fn build(&self, choice: &Choice, tuning: &Tuning) -> Result<Arc<Provider>, String> {
        let (cap, admit) = (self.c.on.max_tokens, provider::unrecorded());
        self.opened
            .provider_source
            .build(choice, tuning, cap, &admit)
    }

    /// Ready the frontend, and `open` a new run with its model and its first words, or the one
    /// `resumed`.
    fn begin<T>(
        &self,
        stage: Option<Stage>,
        resumed: Option<ResumeInput>,
        open: impl FnOnce(agent::LaunchConfig, StartFn<'_>) -> Result<T, String>,
    ) -> Result<(ReadyFrontend, T), String> {
        let named = match &self.opened.choice {
            Ok(choice) => Ok(self.build(choice, &self.opened.tuning)?),
            Err(why) => Err(why.as_deref().unwrap_or("no model is chosen")),
        };
        let provider = named.clone();
        let begin: StartFn<'_> = if let Some((tree, admitted, options)) = resumed {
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

    fn enter(&self) -> Result<ReadyFrontend, String> {
        let run = self.run;
        Ok(match self.mode {
            Frontend::Headless(format) => ReadyFrontend::Headless(format),
            Frontend::Served { .. } => {
                let unredirected = |e| format!("could not redirect the output for {run}: {e}");
                let stderr = redirect::stderr_to(run).map_err(unredirected)?;
                window::start::console(run).map_err(unredirected)?;
                let starter = self.process.starter.take();
                let socket = window::socket::Socket::bind(self.process.product.app, &run_name(run));
                ReadyFrontend::Served {
                    stderr,
                    socket: socket.map_err(|why| why.to_string()),
                    starter: starter.expect("a served one is entered once"),
                }
            }
        })
    }

    /// Save the model that the run began on, for the next launch here.
    fn remember(&self, provider: &Provider) {
        if let Ok(project) = self.process.product.app.project(self.info.folder) {
            let _ = provider::state::save(&project, &State::of(provider.selected()));
        }
    }

    /// Stay until every agent of `living` is dead, and `end` it.
    fn attend<L>(
        &self,
        entered: ReadyFrontend,
        living: L,
        staged: &[(AgentId, PostId)],
        host: impl Fn(&L) -> &Host,
        end: impl FnOnce(L) -> Vec<String>,
    ) -> Result<(), String> {
        let (run, info, provider_source) = (self.run, &self.info, &self.opened.provider_source);
        match entered {
            ReadyFrontend::Headless(format) => {
                if let Some(why) = &self.uncleared {
                    ral_core::errln!("exarch: {why}");
                }
                let host = host(&living);
                let result = if let &[(root, seed)] = staged {
                    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
                    let terminal = err.is_terminal();
                    let selected = host.directory().selected(root);
                    headless::Headless::new(root, &mut out, &mut err, terminal).run(
                        &host.directory(),
                        host.feed(),
                        info,
                        selected.as_ref(),
                        run,
                        seed,
                        format,
                    )
                } else {
                    Err("headless launch did not stage exactly one root submission".into())
                };
                combine_failures(result, &end(living))
            }
            ReadyFrontend::Served {
                stderr,
                socket,
                starter: (input, output),
            } => {
                let product = self.process.product;
                let begun = host(&living).directory().reach().written.commit;
                // It ends with its starter unless something is said after this line; `None` stays.
                let unsaid_since = match self.mode {
                    Frontend::Served {
                        words_follow: true, ..
                    } => Some(begun),
                    Frontend::Served { detached: true, .. } => None,
                    _ => Some(0),
                };
                let alone = socket.as_ref().err().cloned();
                let lone = alone.is_some();
                let hub = hub(product, host(&living), info, run, provider_source, alone);
                if let Some(why) = &self.uncleared {
                    hub.trouble(why.clone());
                }
                let idle = Idle::After(product.exarchate_idle);
                if let Idle::After(idle) = self.c.exarchate_idle.unwrap_or(idle) {
                    host(&living).directory().dissolve_when_idle(idle);
                }
                hub.open_to(socket.as_ref().ok(), |handle| {
                    // The starting window reads stderr until here to report startup errors.
                    stderr.keep();
                    let handle = Arc::clone(handle);
                    // Not joined: a starter that does not read holds up nobody.
                    let starter = std::thread::Builder::new().spawn(move || {
                        let hub = &handle.hub;
                        let _gone = Finally(|| {
                            // One that never greeted anybody has done nothing in this life.
                            let since = if hub.has_greeted() {
                                unsaid_since
                            } else {
                                Some(begun)
                            };
                            if lone {
                                hub.end_run();
                            } else if let Some(line) = since {
                                hub.end_unless_said_since(line);
                            }
                        });
                        drop(handle.hub.serve(input, output, true));
                    });
                    if starter.is_err() {
                        hub.end_run();
                    }
                    let uncertified = hub.follow(host(&living).feed());
                    let failures = hub.ended(uncertified, end(living));
                    let starter = starter.map(drop);
                    let starter = starter
                        .map_err(|why| format!("the starting window cannot be served: {why}"));
                    combine_failures(starter, &failures)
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
            folder_host: None,
            sandbox: (self.process.product.workspace.is_none()).then(|| self.info.sandbox.clone()),
            agent_idle: c
                .agent_idle
                .unwrap_or(Idle::After(agent::fleet::AGENT_IDLE)),
            max_tokens: c.on.max_tokens,
            tools: if c.chat {
                provider::Toolset::default()
            } else {
                provider::Toolset::offered(c.thinking_tool)
            },
            // The apps do not show that work is booked.
            resume_on_reset: !headless && self.process.product.workspace.is_none(),
            disk_warn_bytes: self.disk_warn_bytes,
            fuel: agent::SPAWN_FUEL,
            search: self.search,
            provider_source: Arc::clone(&self.opened.provider_source),
            roles: self.opened.roles.clone(),
        }
    }
}

/// Prepare the launch accounts, model, and roles. A resumed run keeps its model
/// unless `on` names one.
fn prepare_provider(
    app: app::App,
    on: &cli::ModelFlags,
    folder: &Path,
    stores: &ProviderStores,
    resumed: bool,
) -> Result<LaunchAccounts, String> {
    let own = resumed && on.model.is_none();
    if own && (on.provider.is_some() || on.effort.is_some() || on.max_tokens.is_some()) {
        return Err(
            "a resumed exarchate keeps its own model, with its account, effort and output limit: \
             to change one of them, pass --model NAME too"
                .into(),
        );
    }
    let available = stores.store.lock_ignore_poison().available();
    let state = app.existing_project(folder)?;
    let saved = state.as_ref().and_then(provider::state::load);
    let tuning = Tuning::at(on.effort.as_deref())?;
    let admit = provider::unrecorded();
    let listing = |account: &provider::Account, need: ListingNeed<'_>| {
        stores.catalog.listing(account, need, &admit)
    };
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
    let provider_source = Arc::new(ProviderSource::Live(stores.clone()));
    let roles = provider::roles::Roles::mint(roles, &provider_source, &tuning, on.max_tokens)?;
    let choice = match opening {
        Opening::Named(choice) => {
            // A wrong name ends the launch before anything is made.
            let _ = provider_source.build(&choice, &tuning, on.max_tokens, &admit)?;
            Ok(choice)
        }
        Opening::Restored(choice) => Ok(choice),
        Opening::Choose(why) => Err(why),
    };
    Ok(LaunchAccounts {
        provider_source,
        choice,
        tuning,
        roles,
    })
}

/// The accounts notice for a run on another machine.
const ELSEWHERE: &str = "the accounts are kept on the exarchate's machine: use /model, /login, \
                         /providers and /limits in a window there";

/// Explain why a launch without a model picker cannot choose a model.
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

/// The launch details shown on the opening card.
fn session_info<'a>(
    c: &'a cli::Launch,
    sandbox: &'a policy::Sandbox,
    folder: &'a Path,
    system: &str,
) -> SessionInfo<'a> {
    SessionInfo {
        system_size: system.len(),
        system_files: &c.system_files,
        sandbox,
        folder,
        at: c.at.as_deref(),
    }
}

fn run_info(
    info: &SessionInfo<'_>,
    run: &OwnDir,
    resumed: BTreeMap<AgentId, Resumed>,
    alone: Option<String>,
) -> window::words::RunInfo {
    window::words::RunInfo {
        folder: ral_core::path::shown(info.folder),
        run: ral_core::path::shown(run.path()),
        card: card::session::session_card(info),
        resumed,
        alone,
    }
}

/// Start the window server for `host`'s run.
fn hub(
    product: &'static Product,
    host: &Host,
    info: &SessionInfo<'_>,
    run: &OwnDir,
    provider_source: &Arc<ProviderSource>,
    alone: Option<String>,
) -> Arc<window::serve::Hub> {
    let run_info = run_info(info, run, host.resumed().clone(), alone);
    let project = (product.app.project(info.folder)).map_err(|error| error.to_string());
    let provider_source = Arc::clone(provider_source);
    let reread = Arc::new(|store: &_| product.reread(store));
    window::serve::Hub::new(host.directory(), provider_source, run_info, project, reread)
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
    let opened = process.opened(&c.on, cwd.as_path(), resume.is_some())?;
    let system = prompt::assemble_far(&c.system_files, !mode.is_headless(), c.edit)?;
    let app = process.product.app;
    let (_unbegun, run, _lock, mut resumed) = run_of(app, resume, cwd.as_path(), mode)?;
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
    let launching = PendingLaunch {
        info: session_info(c, sandbox, cwd.as_path(), &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        uncleared: None,
        process,
    };
    let reach = |stop: &Scope| {
        place::launch(name, place, run.clone(), ceiling, stop).map_err(|e| match stop.poll() {
            Ok(()) => e.to_string(),
            Err(_) => format!("the wait for the place '{name}' was stopped"),
        })
    };
    launching.host(stage, resumed, system, None, reach)
}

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
    let product = process.product;
    let profile = policy::parse_profile(&sandbox.base).map_err(|e| e.plain())?;
    let (folders, left) = shares(
        product,
        &c.folders,
        &sandbox.cwd,
        profile,
        resume.as_ref(),
        true,
    )?;
    if let Some(resume) = &mut resume {
        resume.options.shells = recover::Shells::NewMachine { left };
    }
    let first = folders.first().map(|first| &first.folder);
    let folder = if product.workspace.is_some() {
        folders::project_of(first).to_owned()
    } else {
        sandbox.cwd.as_path().to_owned()
    };
    let ceiling = (product.vm_ceiling)(profile)?;
    let net_policy = (product.net_policy)(profile)?;
    let opened = process.opened(&c.on, &folder, resume.is_some())?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    // Last of the checks: detection may inflate and hash the boot media.
    let hypervisor = vm_manager::detect(vm::boot_media(product.app, product.rootfs)?)
        .map_err(|e| e.worded(|path| ral_core::path::shown(path)).to_string())?;
    // Until here a signal ends the process.
    boot::face_process_signals(&terminal);
    let (_unbegun, run, lock, resumed) = run_of(product.app, resume, &folder, mode)?;
    let host_folders: Vec<_> = folders.iter().map(|had| had.share().folder).collect();
    let system = (product.prompt)(None, &|| {
        let (files, interactive) = (&c.system_files, !mode.is_headless());
        prompt::assemble_guest(files, &host_folders, interactive, c.edit, profile)
    })?;
    let launching = PendingLaunch {
        info: session_info(c, sandbox, &folder, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search: net_policy.search,
        uncleared: None,
        process,
    };
    let shared = vm::shared_of(&folders);
    let (entered, (guest, staged)) = launching.begin(stage, resumed, |mut config, begin| {
        let booted = vm::boot(product.app, &*hypervisor, net_policy)?;
        vm::Guest::start(
            &process.stop.0,
            booted,
            ceiling,
            &shared,
            |mounts, engine| {
                let place = folders::Place::Machine(mounts);
                let shares = folders::Shares::new(product, profile, place, folders);
                config.folder_host = Some(Mutex::new(Box::new(shares)));
                begin(config, system, engine)
            },
        )
    })?;
    launching.attend(entered, guest, &staged, vm::Guest::host, |guest| {
        guest.end(lock)
    })
}

/// The folders that a launch opens with, for a `machine` or else for shells here, and why any that
/// a resumed one had is left out: those `chosen`, or what `resume` had, or for exarch the launch
/// directory.
///
/// # Errors
/// [`vm::opening_folders`]'s.
#[cfg(feature = "vm")]
fn shares(
    product: &Product,
    chosen: &[(std::path::PathBuf, bool)],
    launched_in: &CwdPath,
    profile: policy::Profile,
    resume: Option<&Resume>,
    machine: bool,
) -> Result<(Vec<vm::SharedFolder>, Vec<String>), String> {
    let chosen: Vec<_> = match resume {
        Some(resume) if chosen.is_empty() => {
            let had = resume.tree.replay.shared();
            return Ok(folders::share_again(product, had, profile, machine));
        }
        _ if chosen.is_empty() && product.workspace.is_none() => {
            vec![(launched_in.as_path(), profile.holds(false, machine))]
        }
        _ => (chosen.iter())
            .map(|(path, read_only)| (path.as_path(), profile.holds(*read_only, machine)))
            .collect(),
    };
    // An app's were chosen by the path that is shared, and exarch's as they were typed.
    let admit = |path: &Path| match product.workspace {
        Some(_) => product.admit_chosen(path, machine),
        None => product.open(path, machine),
    };
    vm::opening_folders(chosen, admit)
        .map(|folders| (folders, vec![]))
        .map_err(|why| match product.workspace {
            Some(_) => why,
            None => format!("{why} (Without --folder, the launch directory is shared.)"),
        })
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
    use super::{Frontend, Host, LaunchAccounts, PendingLaunch, Process, session_info};
    use crate::agent::LaunchEngine;
    use crate::app::{self, Scratch};
    use crate::bus::Idle;
    use crate::provider::ProviderStores;
    use crate::provider::credential::CredentialStore;
    use crate::provider::roles::Roles;
    use crate::provider::scripted::Script;
    use crate::provider::{Provider, ProviderSource, Tuning};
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
    fn the_fleet_starts_with_the_parsed_agent_idle() {
        let process = Process {
            product: &crate::product::EXARCH_PRODUCT,
            stores: ProviderStores::offline_for_test(CredentialStore::default()),
            stop: crate::signals::stop(),
            starter: std::cell::Cell::default(),
        };
        let start = |args: &[&str]| {
            let scratch = Arc::new(Scratch::for_test(app::EXARCH, "launch-config").unwrap());
            let c = crate::cli::Cli::try_parse_from(
                std::iter::once("exarch").chain(args.iter().copied()),
            )
            .unwrap();
            let sandbox = crate::policy::Sandbox::for_test("dangerous");
            let cfg = PendingLaunch {
                c: &c.launch,
                mode: Frontend::of(&c),
                run: &scratch.test_sibling("run").unwrap(),
                info: session_info(&c.launch, &sandbox, sandbox.cwd.as_path(), ""),
                opened: LaunchAccounts {
                    provider_source: Arc::new(ProviderSource::scripted([])),
                    choice: Err(None),
                    tuning: Tuning::default(),
                    roles: Roles::default(),
                },
                disk_warn_bytes: None,
                search: false,
                uncleared: None,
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
            (&[][..], Idle::After(crate::agent::fleet::AGENT_IDLE)),
            (
                &["--agent-idle", "90m"][..],
                Idle::After(Duration::from_mins(90)),
            ),
            (&["--agent-idle", "never"][..], Idle::Never),
        ] {
            let host = start(args);
            assert_eq!(host.fleet().launch.policy.agent_idle, idle);
            assert_eq!(host.end(), [] as [String; 0]);
        }
    }

    #[cfg(feature = "vm")]
    #[test]
    fn opening_folders_are_admitted_named_in_order_and_kept_apart() {
        use super::shares;
        use crate::policy::Profile;
        use crate::product::EXARCH_PRODUCT;
        let tmp = tempfile::tempdir().unwrap();
        let alpha = tmp.path().join("alpha");
        let beta = tmp.path().join("beta");
        let other_beta = tmp.path().join("other").join("beta");
        for dir in [&alpha.join("sub"), &beta, &other_beta] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let named = |chosen: &[(std::path::PathBuf, bool)], launch: &std::path::Path, profile| {
            let launch = ral_core::path::CwdPath::new(launch.to_owned()).unwrap();
            shares(&EXARCH_PRODUCT, chosen, &launch, profile, None, true).map(|(folders, _)| {
                (folders.iter())
                    .map(|shared_folder| {
                        (
                            shared_folder.name.as_str().to_owned(),
                            shared_folder.share().read_only,
                        )
                    })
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
