//! The flow of a launch, from the parsed command line until the run is over.

mod watch;

use crate::SessionInfo;
use crate::bus::IdleLimit;
use crate::cli::{self, Frontend};
use crate::host::{Host, Stage};
use crate::launcher::resume_options;
use crate::mcp::Address;
use crate::product::{self, Product, Shells};
use crate::provider::credential::{CredentialStore, Secret};
use crate::provider::identity::Login;
use crate::provider::models::ListingNeed;
use crate::provider::state::{InitialChoice, State, opening};
use crate::provider::{self, Choice, Provider, ProviderSource, ProviderStores, Tuning};
use crate::record::{AgentId, PostId, Resumed, ShellLocation, recover};
use crate::runs::Resume;
use crate::window::{self, attach::Machine, serve::Finally};
use crate::{
    agent, app, boot, card, config, headless, net_policy, place, policy, prompt, redirect,
    run_name, runs, signals, tui,
};
#[cfg(feature = "vm")]
use crate::{folders, vm};
use clap::ArgMatches;
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, spelled};
use ral_core::process::{AmbientForward, Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, IsTerminal, PipeReader},
    path::Path,
    sync::{Arc, Mutex},
};

pub(crate) fn dispatch(
    product: &'static Product,
    matches: &ArgMatches,
    mut c: cli::Cli,
) -> Result<(), String> {
    if !product.shells.is_app() && !c.launch.vm && !c.launch.folders.is_empty() {
        return Err("--folder needs --vm: without a machine the agent works in this folder".into());
    }
    if !product.takes_base && c.launch.base.is_some() {
        return Err(format!(
            "{} takes no --base: it sets its own permissions",
            product.name
        ));
    }
    if product.shells.is_app() && (c.launch.extend.is_some() || !c.launch.restrict.is_empty()) {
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
            } if is_address(&service) => {
                if account.is_some() || device_auth {
                    return Err(
                        "an MCP server's address stands alone: its token is asked for".into(),
                    );
                }
                save_token(product, &service.parse()?)
            }
            cli::Command::Login {
                service,
                account,
                device_auth,
            } => {
                let service = Login::named(&service)?;
                // A browser started here is not to have the keys.
                let _ = CredentialStore::resolve_and_scrub(None);
                provider::oauth::login(service, account, device_auth)
            }
            cli::Command::Logout {
                account: Some(address),
                ..
            } if is_address(&address) => {
                product
                    .account_store()?
                    .forget_mcp_token(&address.parse()?)?;
                ral_core::errln!("No token is saved for {address} now.");
                Ok(())
            }
            cli::Command::Logout { account, all } => provider::oauth::logout(account, all),
            cli::Command::Accounts => {
                let accounts = provider::oauth::accounts();
                for account in &accounts {
                    ral_core::outln!("{}", provider::identity::label(account, &accounts));
                }
                let servers = product.account_store()?.mcp_servers()?;
                for server in &servers {
                    ral_core::outln!("{server}");
                }
                if accounts.is_empty() && servers.is_empty() {
                    ral_core::errln!(
                        "No accounts signed in and no MCP token saved. Run exarch login <service> \
                         (openai-chatgpt, openai-codex, xai-grok), or exarch login ADDRESS for an \
                         MCP server."
                    );
                }
                Ok(())
            }
            cli::Command::Export { run, agent, out } => {
                export(&run, agent.as_deref(), out.as_deref())
            }
            cli::Command::Place { restrict, task } => place::serve(&restrict, task),
            cli::Command::Attach { run, at, vi } => watch::attach(at, run.as_deref(), vi),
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
        return watch::windowed(matches.clone(), c.launch, c.vi);
    }
    launch(product, c.launch, mode, c.prompt)
}

/// Whether `name` is meant as an MCP server's address, which no service or account is.
fn is_address(name: &str) -> bool {
    let scheme = name
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("https" | "http"))
}

/// Ask for the token of the server at `address`, having said where it will go, and keep it.
fn save_token(product: &Product, address: &Address) -> Result<(), String> {
    let account_store = product.account_store()?;
    account_store.save_mcp_token(address, || {
        ral_core::errln!(
            "The token will be sent to {}, and is stored in {}.",
            address.url().authority(),
            account_store.keychain.vault()
        );
        cli::read_secret("Token: ")
    })?;
    ral_core::errln!("Saved the token for {address}.");
    Ok(())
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
    let location = product.location(&c)?;
    #[cfg(feature = "vm")]
    if location == ShellLocation::Machine {
        // First, so a host that cannot run a machine refuses before anything is set up.
        product.machine()?;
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
                options.shells = recover::OldShellStatus::None;
            }
            runs::select(cwd.as_path(), target.as_deref(), options, &location)
        })
        .transpose()?;
    // An app's is restored under the profile that it had, and never under a guessed one.
    if product.shells.is_app()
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
    let had = resume.as_ref().filter(|_| !product.shells.is_app());
    let sandbox = sandbox(&c, cwd, had)?;
    match (product.shells, location) {
        #[cfg(feature = "vm")]
        (Shells::MachineOnly, _) | (_, ShellLocation::Machine) => {
            run_vm(&c, mode, &sandbox, &process, terminal, stage, resume)
        }
        #[cfg(not(feature = "vm"))]
        (Shells::MachineOnly, _) | (_, ShellLocation::Machine) => {
            Err("--vm is unavailable: this exarch binary was built without the `vm` feature".into())
        }
        #[cfg(feature = "vm")]
        (Shells::Folders(workspace), ShellLocation::Here) => {
            run_given(&c, mode, &sandbox, &process, terminal, resume, workspace)
        }
        #[cfg(unix)]
        (_, ShellLocation::At(name)) => run_at(&c, mode, &sandbox, &process, stage, resume, &name),
        (Shells::LaunchDirectory | Shells::Folders(_), _) => {
            run_local(&c, mode, &sandbox, &process, terminal, stage, resume)
        }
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
    let read = |files: &[_], flag| {
        policy::CapabilityFile::all(files, flag, &here).map_err(|why| why.plain())
    };
    Ok(policy::Sandbox {
        base,
        extend: read(c.extend.as_slice(), "--extend")?.pop().map(Box::new),
        restrict: read(&c.restrict, "--restrict")?,
        cwd: had.and_then(Result::ok).map_or(here, |had| had.cwd),
    })
}

/// The MCP servers that a launch's shells may call.
#[derive(Clone, Copy)]
enum Reach {
    /// Any: these shells are on this computer, and could send the request themselves.
    Any,
    /// Those with a saved token: a shell that is away is not believed about its grant, and a
    /// call leaves from this computer all the same.
    Saved,
    /// None: the shells are away, and the profile is offline.
    Nothing,
}

impl Reach {
    fn away(offline: bool) -> Self {
        if offline { Self::Nothing } else { Self::Saved }
    }

    fn token(self, product: &Product, address: &Address) -> Result<Option<Secret>, String> {
        let saved = || product.account_store()?.mcp_token(address);
        match self {
            Self::Any => saved(),
            Self::Saved => saved()?.map(Some).ok_or_else(|| {
                "a shell in a machine or at a place calls only https servers that a token is saved \
                 for: a person saves one with `exarch login ADDRESS`"
                    .into()
            }),
            Self::Nothing => Err(
                "this exarchate's profile is offline, so its shells in a machine or at a place \
                 call no MCP server"
                    .into(),
            ),
        }
    }
}

/// Process state acquired once per launch.
struct Process {
    product: &'static Product,
    mcp_servers: BTreeSet<Address>,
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
        let mcp_servers = account_store.mcp_servers()?;
        let store = boot::unless_stopped(&stop.0, move || account_store.read(swept))
            .ok_or("stopped while the accounts were read")?;
        Ok(Self {
            product,
            mcp_servers,
            stores: ProviderStores::new(store, product.app),
            stop,
            starter: Cell::new(starter),
        })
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
        reach: Reach::Any,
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
    let here = folders::HostShells {
        workspace,
        scratch: Arc::clone(&scratch),
        baseline: floor.baseline().clone(),
    };
    let (stack, cwd, system) = here.grants_for(product, profile, &vm::shared_of(&folders))?;
    let search = !stack.offline() && net_policy::load()?.search;
    let engine = agent::LaunchEngine::home(scratch, cwd, stack, terminal).map_err(|e| e.plain())?;
    let shares = folders::Shares::new(product, profile, folders::ShellBackend::Here(here), folders);
    let launching = PendingLaunch {
        info: session_info(c, sandbox, &project, &system),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        reach: Reach::Any,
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

/// [`Host::start`] or [`Host::resume`], short of the configuration, the prompt and the engine.
type StartFn<'a> = Box<
    dyn FnOnce(agent::LaunchConfig, String, agent::LaunchEngine) -> io::Result<StartedHost> + 'a,
>;

type StartedHost = (Host, Vec<(AgentId, PostId)>);

/// The validated record, admitted state and options for a claimed run.
type ResumeInput = (
    recover::ValidatedTree,
    recover::ResumeEvidence,
    recover::ResumeOptions,
);

type RunParts = (
    Option<runs::NewRunDir>,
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
        (runs::NewRunDir::of(app, cwd, &run), run, lock, None)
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
    reach: Reach,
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
                    headless::Headless::new(root, seed, &mut out, &mut err, terminal).run(
                        &host.directory(),
                        info,
                        selected.as_ref(),
                        run,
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
                let begun = host(&living).directory().live().begun().commit;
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
                    host(&living).directory().live().trouble(why.clone());
                }
                let idle = IdleLimit::After(product.exarchate_idle);
                if let IdleLimit::After(idle) = self.c.exarchate_idle.unwrap_or(idle) {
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
                    let uncertified = hub.await_roots();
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
        let (reach, product) = (self.reach, self.process.product);
        agent::LaunchConfig {
            stop: Some(stop.clone()),
            run_dir: self.run.clone(),
            returns: headless,
            folder_host: None,
            sandbox: (!self.process.product.shells.is_app()).then(|| self.info.sandbox.clone()),
            agent_idle: c
                .agent_idle
                .unwrap_or(IdleLimit::After(agent::fleet::AGENT_IDLE)),
            max_tokens: c.on.max_tokens,
            tools: if c.chat {
                provider::Toolset::default()
            } else {
                provider::Toolset::offered(c.thinking_tool)
            },
            // The apps do not show that work is booked.
            resume_on_reset: !headless && !self.process.product.shells.is_app(),
            disk_warn_bytes: self.disk_warn_bytes,
            fuel: agent::SPAWN_FUEL,
            search: self.search,
            mcp_token: Arc::new(move |address| reach.token(product, address)),
            mcp_servers: self.process.mcp_servers.clone(),
            provider_source: Arc::clone(&self.opened.provider_source),
            roles: self.opened.roles.clone(),
            saved_model: Mutex::new(agent::SavedModel {
                project: (self.process.product.app.project(self.info.folder))
                    .map_err(|error| error.to_string()),
                line: 0,
            }),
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
        InitialChoice::Choose(None)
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
        InitialChoice::Named(choice) => {
            // A wrong name ends the launch before anything is made.
            let _ = provider_source.build(&choice, &tuning, on.max_tokens, &admit)?;
            Ok(choice)
        }
        InitialChoice::Restored(choice) => Ok(choice),
        InitialChoice::Choose(why) => Err(why),
    };
    Ok(LaunchAccounts {
        provider_source,
        choice,
        tuning,
        roles,
    })
}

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
) -> window::messages::RunInfo {
    window::messages::RunInfo {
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
    let provider_source = Arc::clone(provider_source);
    let reread = Arc::new(|store: &_| product.reread(store));
    window::serve::Hub::new(host.directory(), provider_source, run_info, reread)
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
    let system = prompt::assemble_remote(&c.system_files, !mode.is_headless(), c.edit)?;
    let app = process.product.app;
    let (_unbegun, run, _lock, mut resumed) = run_of(app, resume, cwd.as_path(), mode)?;
    let stop = &process.stop.0;
    if let Some((tree, _, options)) = &mut resumed {
        let engines = tree.replay.engines();
        let unsaid = place::retire(name, place.clone(), run.clone(), engines, stop)
            .map_err(|e| format!("cannot resume {run}, whose shells were at '{name}': {e}"))?;
        let place = name.to_owned();
        options.shells = match unsaid {
            None => recover::OldShellStatus::Ended { place },
            Some(why) => recover::OldShellStatus::Unsaid {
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
        reach: Reach::away(profile.offline()),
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
        resume.options.shells = recover::OldShellStatus::NewMachine { left };
    }
    let first = folders.first().map(|first| &first.folder);
    let folder = if product.shells.is_app() {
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
    let system = (product.prompt)(&|| {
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
        reach: Reach::away(profile.offline()),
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
                let place = folders::ShellBackend::Machine(mounts);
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
        _ if chosen.is_empty() && !product.shells.is_app() => {
            vec![(launched_in.as_path(), profile.holds(false, machine))]
        }
        _ => (chosen.iter())
            .map(|(path, read_only)| (path.as_path(), profile.holds(*read_only, machine)))
            .collect(),
    };
    // An app's were chosen by the path that is shared, and exarch's as they were typed.
    let admit = |path: &Path| {
        if product.shells.is_app() {
            product.admit_chosen(path, machine)
        } else {
            product.open(path, machine)
        }
    };
    vm::opening_folders(chosen, admit)
        .map(|folders| (folders, vec![]))
        .map_err(|why| {
            if product.shells.is_app() {
                why
            } else {
                format!("{why} (Without --folder, the launch directory is shared.)")
            }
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
    use super::{LaunchAccounts, PendingLaunch, Process, Reach, session_info};
    use crate::agent::LaunchEngine;
    use crate::app::{self, Scratch};
    use crate::bus::IdleLimit;
    use crate::cli::Frontend;
    use crate::host::Host;
    use crate::mcp::Address;
    use crate::provider::ProviderStores;
    use crate::provider::credential::CredentialStore;
    use crate::provider::roles::Roles;
    use crate::provider::scripted::Script;
    use crate::provider::{Provider, ProviderSource, Tuning};
    use clap::Parser;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn an_address_is_known_by_its_scheme_in_any_case() {
        assert!(super::is_address("HTTPS://me:pass@host/"));
        for name in [
            "openai-codex",
            "me@example.test",
            "xai-grok:https://id.example/a",
        ] {
            assert!(!super::is_address(name), "{name}");
        }
    }

    #[test]
    fn a_shell_that_is_away_calls_only_a_server_with_a_saved_token() {
        crate::tests::with_xdg_home(
            "launch::tests::a_shell_that_is_away_calls_only_a_server_with_a_saved_token",
            |_| {
                let product = &crate::product::EXARCH_PRODUCT;
                let [saved, unsaved] = ["https://a.example/mcp", "https://b.example/mcp"]
                    .map(|address| address.parse::<Address>().unwrap());
                let store = product.account_store().unwrap();
                store
                    .save_mcp_token(&saved, || Ok("the-token".into()))
                    .unwrap();
                for (reach, reaches) in [
                    (Reach::Any, [true, true]),
                    (Reach::away(false), [true, false]),
                    (Reach::away(true), [false, false]),
                ] {
                    let found = [&saved, &unsaved].map(|at| reach.token(product, at).is_ok());
                    assert_eq!(found, reaches);
                }
            },
        );
    }

    #[test]
    fn the_fleet_starts_with_the_parsed_agent_idle() {
        let process = Process {
            product: &crate::product::EXARCH_PRODUCT,
            stores: ProviderStores::offline_for_test(CredentialStore::default()),
            stop: crate::signals::stop(),
            starter: std::cell::Cell::default(),
            mcp_servers: std::collections::BTreeSet::new(),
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
                reach: Reach::Any,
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
            (&[][..], IdleLimit::After(crate::agent::fleet::AGENT_IDLE)),
            (
                &["--agent-idle", "90m"][..],
                IdleLimit::After(Duration::from_mins(90)),
            ),
            (&["--agent-idle", "never"][..], IdleLimit::Never),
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
