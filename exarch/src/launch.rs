//! The flow of a launch, from the parsed command line until the exarchate is over.

mod configs;
mod watch;

use crate::SessionInfo;
use crate::account_store::AccountStore;
use crate::agent_directory::AgentDirectory;
use crate::cli::{self, Frontend};
use crate::config::Stated;
use crate::exarchate::IdleLimit;
use crate::exarchates::Resume;
use crate::failure::McpFailure;
use crate::host::{Host, Stage};
use crate::launcher::{resume_flag, resume_options, resumes_on_reset};
use crate::mcp::{Address, McpServers, McpToken};
use crate::product::{self, Product, Shells};
use crate::provider::credential::CredentialStore;
use crate::provider::identity::Login;
use crate::provider::models::ListingNeed;
use crate::provider::state::{InitialChoice, State, opening};
use crate::provider::{self, Provider, ProviderSource, ProviderStores, Tuning};
use crate::record::{AgentId, PostId, ShellLocation, recover};
use crate::window::{self, attach::Machine, serve::Finally};
use crate::{
    agent, app, boot, card, config, exarchates, headless, name_of, net_policy, place, policy,
    prompt, redirect, signals, tui,
};
#[cfg(feature = "vm")]
use crate::{folders, vm};
use clap::ArgMatches;
#[cfg(feature = "vm")]
use guest_abi::egress::NetPolicy;
use ral_core::authority::grant::value::{Item, Server};
use ral_core::io::terminal::TerminalState;
use ral_core::io::{Sink, Words};
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, XdgKind, shown, spelled};
use ral_core::process::{Scope, ScopeNode, until_a_signal};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use ral_core::syntax::quoted_any;
use std::{
    cell::Cell,
    collections::BTreeSet,
    fs::File,
    io::{self, IsTerminal, PipeReader},
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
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
                    .account_store()
                    .forget_mcp_token(&address.parse()?)?;
                ral_core::errln!("exarch sends no saved token to {address} from now on.");
                Ok(())
            }
            cli::Command::Logout { account, all } => provider::oauth::logout(account, all),
            cli::Command::Accounts => {
                let accounts = provider::oauth::accounts()?;
                for account in &accounts {
                    ral_core::outln!("{}", provider::identity::label(account, &accounts));
                }
                let servers = product.account_store().mcp_servers()?;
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
            cli::Command::Export {
                exarchate,
                agent,
                out,
            } => export(&exarchate, agent.as_deref(), out.as_deref()),
            cli::Command::Place { restrict, task } => place::serve(&restrict, task),
            cli::Command::Attach { exarchate, at, vi } => {
                watch::attach(at, exarchate.as_deref(), vi)
            }
            cli::Command::List { at } => window::attach::list(at),
            cli::Command::Dissolve { name } => {
                let name = Machine::Here(app::EXARCH).chosen(Some(&name))?;
                window::dissolve(app::EXARCH, &name)
                    .map(|(wrong, said)| ral_core::outln!("{wrong}{said}"))
            }
            cli::Command::Window { exarchate } => window::attach::window(exarchate.as_deref()),
        };
    }
    if c.detach && !c.serve {
        let words = cli::load_seed(c.prompt, c.launch.file.take())?;
        let here = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
        let deadline = app::ExarchateLock::deadline();
        let dir = resumed_dir(&c.launch, &here, deadline)?;
        let folder = (!product.shells.is_app()).then(|| exarchates::works_in(dir.as_ref(), &here));
        if let Some(dir) = &dir {
            exarchates::released(dir, deadline)?;
        }
        let store = product
            .accounts(folder.as_ref(), Some(&c.launch))?
            .swept()?;
        // One that waits for words is not to outlive a starter who goes before they are heard.
        let mut flags = cli::again(matches, &["prompt", "file", "resume"]);
        flags.extend(dir.as_ref().map(resume_flag));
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

/// The exarchate that the `--resume` of a launch from `here` means.
fn resumed_dir(
    launch: &cli::Launch,
    here: &CwdPath,
    deadline: Instant,
) -> Result<Option<OwnDir>, String> {
    let Some(target) = &launch.resume else {
        return Ok(None);
    };
    let (here, location) = (here.as_path(), launch.location());
    let (_, dir) = exarchates::chosen(here, target.as_deref(), false, &location, deadline)?;
    Ok(Some(dir))
}

/// The grants that the config files give the shells of `product`.
///
/// # Errors
/// Synod's file says one, which would hold nothing.
fn granted(product: &Product, files: &[Stated]) -> Result<Vec<policy::CapabilityFile>, String> {
    let granted: Vec<_> = files.iter().filter_map(Stated::granted).collect();
    match (product.shells, granted.first()) {
        (Shells::MachineOnly, Some(file)) => Err(format!(
            "{} says `allow` or `deny`, which {} does not take: its agents work in a machine of \
             their own, over the folders that you share. Take it out.",
            shown(&file.path),
            product.name
        )),
        _ => Ok(granted),
    }
}

/// The line that lets `address` be called, where it may stand, and from when it holds.
fn to_allow(address: &Address) -> String {
    let file = app::CONFIG_FILE;
    let global = (app::EXARCH.xdg_dir(XdgKind::Config))
        .map_or_else(|| file.to_owned(), |dir| shown(dir.join(file)));
    format!(
        "`allow: [net: [`mcp {}]]` in {global} or in the project's .exarch/{file}; it holds from the \
         next start",
        quoted_any(&address.to_string()),
    )
}

/// Whether `name` is meant as an MCP server's address, which no service or account is.
fn is_address(name: &str) -> bool {
    let scheme = name
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("https" | "http"))
}

/// Its file takes no `allow`.
fn no_servers(product: &Product) -> String {
    format!("{} calls no MCP server", product.name)
}

/// Ask for the token of the server at `address`, having said where it will go, and keep it.
fn save_token(product: &Product, address: &Address) -> Result<(), String> {
    if matches!(product.shells, Shells::MachineOnly) {
        return Err(no_servers(product));
    }
    let account_store = product.account_store();
    account_store.save_mcp_token(address, || {
        ral_core::errln!(
            "The token will be sent to {}, and is stored in {}.",
            address.url().authority(),
            account_store.keychain.vault()
        );
        cli::read_secret("Token: ")
    })?;
    ral_core::errln!(
        "Saved the token for {address}. To have it used, a config file must allow the server: {}.",
        to_allow(address)
    );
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
        return product.account_store().place(name).map(drop);
    }
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    // Before the accounts are looked for, and without making anything.
    let resume = (c.resume.take())
        .map(|target| {
            let mut options = resume_options(product, mode, stage.as_ref());
            if location == ShellLocation::Chat {
                options.shells = recover::OldShellStatus::None;
            }
            exarchates::select(
                cwd.as_path(),
                target.as_deref(),
                options,
                &location,
                app::ExarchateLock::deadline(),
            )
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
                resume.dir
            )
        })?;
        c.base = Some(profile.to_string());
    }
    // The log of an app's has none.
    let had = (resume.as_ref().filter(|_| !product.shells.is_app())).map(Resume::sandbox);
    let folder = (!product.shells.is_app()).then(|| {
        let had = had.as_ref().and_then(|had| had.as_ref().ok());
        had.map_or(&cwd, |had| &had.cwd).clone()
    });
    let asks = (!matches!(mode, Frontend::Served { .. })).then_some(&c);
    let account_store = product.accounts(folder.as_ref(), asks)?;
    let swept = account_store.swept()?;
    // Use declared idle limits where the command line does not set them.
    let settings = account_store.settings()?;
    c.agent_idle = c.agent_idle.or(settings.agent_idle);
    c.exarchate_idle = c.exarchate_idle.or(settings.exarchate_idle);
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    // A machine's signals are faced later, by `run_vm`.
    let stop = if location == ShellLocation::Machine {
        until_a_signal()
    } else {
        boot::face_process_signals(&terminal).map_err(signals::unheard)?
    };
    let process = Process::take(product, mode, swept, account_store, stop)?;
    for file in &mut c.system_files {
        *file = spelled(file).map_err(|why| why.to_string())?.into_inner();
    }
    let sandbox = sandbox(&c, cwd, had, &process.stop)?;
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
/// With `--base`, a resume keeps only the recorded working directory.
fn sandbox(
    c: &cli::Launch,
    here: CwdPath,
    had: Option<Result<policy::Sandbox, String>>,
    stop: &Scope,
) -> Result<policy::Sandbox, String> {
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
        policy::CapabilityFile::all(files, flag, &here, stop).map_err(|why| why.plain())
    };
    Ok(policy::Sandbox {
        base,
        extend: read(c.extend.as_slice(), "--extend")?.pop().map(Box::new),
        restrict: read(&c.restrict, "--restrict")?,
        cwd: had.and_then(Result::ok).map_or(here, |had| had.cwd),
    })
}

/// The MCP servers that a launch's agents are told of, and what gives the token of one.
type Reach = (McpServers, McpToken);

/// Which MCP servers shells may call: those that the config files as they now hold, what was
/// `approved` of the folders given, and `--extend` name; and any under `dangerous`, of which those
/// `saved` are told. None `offline`. Shells `away`, in a machine or at a place, call only those
/// that have a token.
fn reach(
    process: &Process,
    sandbox: &policy::Sandbox,
    approved: &[policy::CapabilityFile],
    away: bool,
    offline: bool,
) -> Reach {
    let (product, account_store) = (process.product, process.account_store.clone());
    let (now, dangerous) = (account_store.clone(), sandbox.base == "dangerous");
    let saved = process.mcp_servers.clone();
    let typed = approved.iter().chain(sandbox.extend.as_deref());
    let typed: Vec<_> = typed.map(|read| read.grant.clone()).collect();
    // `None` offline, and `Some(None)` where any may be called.
    let named = move || {
        if offline || dangerous {
            return (!offline).then_some(None);
        }
        let held = now.stated().unwrap_or_default();
        let held = held.iter().map(|held| &held.says.grant);
        // What else denies it, the shell's own grant says.
        if held
            .clone()
            .any(|grant| grant.deny.net.iter().flatten().next().is_some())
        {
            return None;
        }
        let allowed = (held.chain(&typed))
            .flat_map(|grant| grant.allow.net.iter().flatten())
            .filter_map(|item| match item {
                Item::One(Server::Mcp(address)) => address.parse().ok(),
                Item::Any => None,
            });
        Some(Some(allowed.collect::<BTreeSet<Address>>()))
    };
    let named = Arc::new(named);
    let listed = Arc::new({
        let named = Arc::clone(&named);
        move || named().map_or_default(|named| named.unwrap_or_else(|| saved.clone()))
    });
    let refused = |why| Err(McpFailure::Refused(why));
    let token = move |address: &Address| {
        if matches!(product.shells, Shells::MachineOnly) {
            return refused(no_servers(product));
        }
        let Some(named) = named() else {
            return refused("this exarchate is offline, so its shells call no MCP server".into());
        };
        let saved = if named.is_none_or(|named| named.contains(address)) {
            account_store
                .mcp_token(address)
                .map_err(McpFailure::Unrun)?
        } else if (account_store.mcp_servers().map_err(McpFailure::Unrun)?).contains(address) {
            return refused(format!(
                "{address} has a saved token, and no config file that this exarchate has allows the \
                 server, so nothing was sent: a person adds {}",
                to_allow(address)
            ));
        } else {
            None
        };
        if away && saved.is_none() {
            return refused(format!(
                "a shell in a machine or at a place calls only servers that a config file allows \
                 and a token is saved for: a person saves one with `exarch login {address}` \
                 and adds {}",
                to_allow(address)
            ));
        }
        Ok(saved)
    };
    (listed, Arc::new(token))
}

/// Process state acquired once per launch.
struct Process {
    product: &'static Product,
    /// Over the config files as they were read when this launch began.
    account_store: AccountStore,
    /// The grants that those files give.
    granted: Vec<policy::CapabilityFile>,
    mcp_servers: BTreeSet<Address>,
    stores: ProviderStores,
    /// The cancellation scope that receives signals until the exarchate takes over.
    stop: ScopeNode,
    /// A served exarchate's pipes to its starter, taken when serving begins.
    /// Closing the starter's end cancels `stop`.
    starter: Cell<Option<StarterPipes>>,
}

/// The pipes between a served exarchate and the window that started it.
type StarterPipes = (PipeReader, File);

impl Process {
    /// The accounts, and what the project of `folder` runs on. With no screen to pick a model on, a
    /// new exarchate that has none ends here.
    fn opened(
        &self,
        on: &cli::ModelFlags,
        folder: &Path,
        resumed: bool,
        mode: Frontend,
    ) -> Result<LaunchAccounts, String> {
        let opened = prepare_provider(self.product.app, on, folder, &self.stores, resumed)?;
        if let (Err(why), false) = (&opened.provider, resumed) {
            return Err(unchosen(
                why.as_deref().unwrap_or("no model is chosen"),
                mode,
            ));
        }
        Ok(opened)
    }

    /// Read the vault, which may hang, so a signal or the starter's going ends the wait.
    fn take(
        product: &'static Product,
        mode: Frontend,
        swept: CredentialStore,
        account_store: AccountStore,
        stop: ScopeNode,
    ) -> Result<Self, String> {
        // A refused grant ends the launch before the vault is read.
        let granted = granted(product, &account_store.stated()?)?;
        let starter = matches!(mode, Frontend::Served { .. })
            .then(|| window::start::aside(stop.clone()))
            .transpose()
            .map_err(|why| format!("could not take the starting window's stream: {why}"))?;
        let mcp_servers = account_store.mcp_servers()?;
        let reading = account_store.clone();
        let store = boot::unless_stopped(&stop, move || reading.read(swept))
            .map_err(|why| format!("could not read the accounts: {why}"))?
            .ok_or("stopped while the accounts were read")?;
        Ok(Self {
            product,
            account_store,
            granted,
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
    let opened = process.opened(&c.on, cwd.as_path(), resume.is_some(), mode)?;
    // Bound first, so that it goes last.
    let (_unbegun, dir, lock, resumed, log) = dir_of(product.app, resume, cwd.as_path(), mode)?;
    let scratch = scratch_of(product.app, bound, &dir, lock)?;
    let own = ral_core::authority::sandbox::pinned_arg0();
    let stack = policy::for_invocation(scratch.spelling(), sandbox, &process.granted, own)
        .map_err(|e| e.with_hints(kept).plain())?;
    // Asked where offline too, since a yes may give the network.
    let search = net_policy::load()?.search;
    let reach = reach(process, sandbox, &[], false, false);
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
            &[cwd.as_path()],
            !mode.is_headless(),
            c.edit,
        )?
    };
    let engine = agent::LaunchEngine::home(Arc::clone(&scratch), cwd.clone(), stack, terminal)
        .map_err(|e| e.with_context("exarch cannot start").plain())?;
    // Only an agent of a window can ask.
    let configs = (!mode.is_headless() && !c.chat).then(|| {
        Arc::new(Mutex::new(configs::Configs {
            product,
            sandbox: sandbox.clone(),
            scratch: scratch.spelling().to_owned(),
            baseline: boot_floor.baseline().clone(),
            account_store: process.account_store.clone(),
            stores: process.stores.clone(),
        }))
    });
    let launching = PendingLaunch {
        sandbox,
        folder: cwd.as_path(),
        log: Cell::new(log),
        c,
        mode,
        dir: &dir,
        opened,
        disk_warn_bytes,
        search,
        reach,
        configs,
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
    let opened = process.opened(&c.on, &project, resume.is_some(), mode)?;
    let (_unbegun, dir, lock, resumed, log) = dir_of(product.app, resume, &project, mode)?;
    let scratch = scratch_of(product.app, bound, &dir, lock)?;
    let floor = ral_core::Runtime::bare(terminal)
        .map_err(|e| e.with_context("this computer cannot run a shell").plain())?;
    let here = folders::HostShells {
        workspace,
        scratch: Arc::clone(&scratch),
        baseline: floor.baseline().clone(),
    };
    let files = &process.granted;
    let config = folders::config_over(files, &folders);
    let (stack, cwd, system) = here.grants_for(product, profile, &config, &folders)?;
    let search = !stack.offline() && net_policy::load()?.search;
    let reach = reach(process, sandbox, &config, false, false);
    let engine = agent::LaunchEngine::home(scratch, cwd, stack, terminal).map_err(|e| e.plain())?;
    let place = folders::ShellBackend::Here(here);
    let shares = folders::Shares::new(product, profile, place, files.clone(), folders);
    let launching = PendingLaunch {
        sandbox,
        folder: &project,
        log: Cell::new(log),
        c,
        mode,
        dir: &dir,
        opened,
        disk_warn_bytes,
        search,
        reach,
        configs: None,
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
    dir: &OwnDir,
    lock: app::ExarchateLock,
) -> Result<Arc<app::Scratch>, String> {
    let scratch = match bound {
        Some(bound) => bound.open(lock),
        None => app::Scratch::start(app, dir, lock),
    };
    (scratch.map(Arc::new)).map_err(|why| format!("scratch for {dir}: {why}"))
}

/// [`Host::start`] or [`Host::resume`], short of the configuration, the prompt and the engine.
type StartFn<'a> = Box<
    dyn FnOnce(agent::LaunchConfig, String, agent::LaunchEngine) -> io::Result<StartedHost> + 'a,
>;

type StartedHost = (Host, Vec<(AgentId, PostId)>);

/// The validated record, admitted state and options for a claimed exarchate.
type ResumeInput = (
    recover::ValidatedTree,
    recover::ResumeEvidence,
    recover::ResumeOptions,
);

/// Bound in this order, so that they fall in the other: stderr is the person's again, and the
/// exarchate is let go, before its folder is cleared and what the log had is told.
type DirParts = (
    Option<exarchates::NewDir>,
    OwnDir,
    app::ExarchateLock,
    Option<ResumeInput>,
    Option<Log>,
);

/// A served exarchate's stderr, on its log, and how long that was before.
type Log = (redirect::Stderr, usize);

/// The exarchate that `resume` opens again, or a new one of the project at `cwd`. A served one's
/// stderr goes to its log, and a detached one that no window could come to is refused here.
fn dir_of(
    app: app::App,
    resume: Option<Resume>,
    cwd: &Path,
    mode: Frontend,
) -> Result<DirParts, String> {
    // In this order, so that a refusal drops the lock before the folder is cleared.
    let (unbegun, dir, lock, from) = if let Some(resume) = resume {
        let from = (resume.tree, resume.admitted, resume.options);
        (None, resume.dir, resume.lock, Some(from))
    } else {
        exarchates::sweep_unbegun(app, cwd);
        let (dir, lock) = app.new_dir(cwd)?;
        (exarchates::NewDir::of(app, cwd, &dir), dir, lock, None)
    };
    let mut log = None;
    if let Frontend::Served { detached, .. } = mode {
        let had = dir.read(app::STDERR_LOG).map_or(0, |log| log.len());
        let stderr = redirect::stderr_to(&dir)
            .map_err(|why| format!("could not redirect the output for {dir}: {why}"))?;
        log = Some((stderr, had));
        if detached {
            window::socket::Socket::bind(app, &name_of(&dir)).map_err(|why| {
                format!("no window could ever come to a detached exarchate: {why}")
            })?;
        }
    }
    Ok((unbegun, dir, lock, from, log))
}

/// The accounts of a launch, and what it is to run on.
struct LaunchAccounts {
    provider_source: Arc<ProviderSource>,
    /// Or why the launch has none, where that is news.
    provider: Result<Arc<Provider>, Option<String>>,
    tuning: Tuning,
    roles: provider::roles::Roles,
}

/// A launch that has its exarchate's folder, until that exarchate is over.
struct PendingLaunch<'a> {
    c: &'a cli::Launch,
    mode: Frontend,
    dir: &'a OwnDir,
    sandbox: &'a policy::Sandbox,
    /// Whose project it is.
    folder: &'a Path,
    /// Taken when serving begins.
    log: Cell<Option<Log>>,
    opened: LaunchAccounts,
    disk_warn_bytes: Option<u64>,
    search: bool,
    reach: Reach,
    /// `None` where no agent may ask for a change of the config.
    configs: Option<Arc<Mutex<configs::Configs>>>,
    process: &'a Process,
}

/// A frontend that is ready for the exarchate's agents to begin.
enum ReadyFrontend {
    Headless(headless::OutputFormat),
    Served {
        log: Log,
        /// The socket for other windows, or the reason they cannot attach.
        socket: Result<window::socket::Socket, String>,
        starter: StarterPipes,
    },
}

impl PendingLaunch<'_> {
    /// Begin the exarchate on the engine that `reach` gets, or go on with the one `resumed`, and
    /// stay until it is over.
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
            let engine = reach(&self.process.stop)?;
            begin(config, system, engine).map_err(|why| why.to_string())
        })?;
        self.attend(entered, host, &staged, |host| host, Host::end)
    }

    /// Ready the frontend, and `open` a new exarchate with its model and its first words, or the
    /// one `resumed`.
    fn begin<T>(
        &self,
        stage: Option<Stage>,
        resumed: Option<ResumeInput>,
        open: impl FnOnce(agent::LaunchConfig, StartFn<'_>) -> Result<T, String>,
    ) -> Result<(ReadyFrontend, T), String> {
        let named = self.opened.provider.as_ref().ok().cloned();
        let provider = named.clone();
        let begin: StartFn<'_> = if let Some((tree, admitted, options)) = resumed {
            // A window shows it from the log.
            if self.mode.is_headless()
                && let Some(warning) = options.shells.warning()
            {
                ral_core::errln!("exarch: {warning}");
            }
            Box::new(move |cfg, system, engine| {
                let named = provider.as_ref();
                Host::resume(cfg, system, engine, named, tree, admitted, &options)
            })
        } else {
            let provider = provider.ok_or("no model is chosen")?;
            Box::new(move |config, system, engine| {
                let grants = RecordedGrants::default();
                Host::start(config, system, engine, provider, grants, stage)
            })
        };
        let entered = self.enter()?;
        let begun = open(self.config(&self.process.stop), begin)?;
        if let Some(provider) = named {
            self.remember(&provider);
        }
        Ok((entered, begun))
    }

    fn enter(&self) -> Result<ReadyFrontend, String> {
        let dir = self.dir;
        Ok(match self.mode {
            Frontend::Headless(format) => ReadyFrontend::Headless(format),
            Frontend::Served { .. } => {
                window::start::console(dir)
                    .map_err(|e| format!("could not redirect the output for {dir}: {e}"))?;
                let starter = self.process.starter.take();
                let socket = window::socket::Socket::bind(self.process.product.app, &name_of(dir));
                ReadyFrontend::Served {
                    log: self.log.take().expect("a served one's log is redirected"),
                    socket: socket.map_err(|why| why.to_string()),
                    starter: starter.expect("a served one is entered once"),
                }
            }
        })
    }

    /// Save the model that the exarchate began on, for the next launch here.
    fn remember(&self, provider: &Provider) {
        if let Ok(project) = self.process.product.app.project(self.folder) {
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
        let (dir, provider_source) = (self.dir, &self.opened.provider_source);
        let info = self.info(host(&living).system_size);
        match entered {
            ReadyFrontend::Headless(format) => {
                if let Some(why) = &info.differs {
                    ral_core::errln!("exarch: {why}");
                }
                let host = host(&living);
                let result = if let &[(root, seed)] = staged {
                    let words = |to| Words::new(&self.process.stop, to);
                    let (mut out, mut err) = (words(Sink::Stdout), words(Sink::Stderr));
                    let terminal = std::io::stderr().is_terminal();
                    let selected = host.directory().selected(root);
                    headless::Headless::new(root, seed, &mut out, &mut err, terminal).run(
                        &host.directory(),
                        &info,
                        selected.as_ref(),
                        dir,
                        format,
                    )
                } else {
                    Err("headless launch did not stage exactly one root submission".into())
                };
                combine_failures(result, &end(living))
            }
            ReadyFrontend::Served {
                log: (stderr, had),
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
                let at = host(&living);
                // What only the start's log heard.
                let log = dir.read(app::STDERR_LOG).unwrap_or_default();
                let new = String::from_utf8_lossy(log.get(had..).unwrap_or_default());
                let told = new.lines().filter_map(|line| line.strip_prefix("exarch: "));
                let told: Vec<_> = told.take(20).map(str::to_owned).collect();
                for why in &told {
                    at.directory().live().trouble(why.clone());
                }
                let exarchate_info = window::messages::ExarchateInfo {
                    folder: shown(info.folder),
                    run: shown(dir.path()),
                    card: card::session::session_card(&info),
                    resumed: at.resumed().clone(),
                    alone,
                    told,
                };
                let account_store = self.process.account_store.clone();
                let reread = Arc::new(move |store: &_| account_store.refresh(store));
                let source = Arc::clone(provider_source);
                let directory = self.answering(at);
                let hub = window::serve::Hub::new(directory, source, exarchate_info, reread);
                let idle =
                    (self.c.exarchate_idle).unwrap_or(IdleLimit::After(product.exarchate_idle));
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
                                hub.end();
                            } else if let Some(line) = since {
                                hub.end_unless_said_since(line);
                            }
                        });
                        drop(handle.hub.serve(input, output, true));
                    });
                    if starter.is_err() {
                        hub.end();
                    }
                    let uncertified = hub.await_roots(idle);
                    let failures = hub.ended(uncertified, end(living));
                    let starter = starter.map(drop);
                    let starter = starter
                        .map_err(|why| format!("the starting window cannot be served: {why}"));
                    combine_failures(starter, &failures)
                })
            }
        }
    }

    /// The directory of `host`, where a window may answer for the config.
    fn answering(&self, host: &Host) -> AgentDirectory {
        let (directory, fleet) = (host.directory(), Arc::downgrade(host.fleet()));
        let Some(configs) = self.configs.clone() else {
            return directory;
        };
        directory.answering(Arc::new(move |id, agent, line, yes| {
            let fleet = fleet.upgrade().ok_or("the exarchate has ended")?;
            (configs.lock_ignore_poison()).answer(&fleet, id, (agent, line), yes)
        }))
    }

    /// The launch details shown on the opening card.
    fn info(&self, system_size: usize) -> SessionInfo<'_> {
        let product = self.process.product;
        SessionInfo {
            system_size,
            system_files: &self.c.system_files,
            sandbox: self.sandbox,
            config: &self.process.granted,
            folder: self.folder,
            at: self.c.at.as_deref(),
            // Synod takes no project's file.
            differs: (!matches!(product.shells, Shells::MachineOnly))
                .then(|| config::change::differs(product.app, self.folder))
                .flatten(),
        }
    }

    /// The launch's configuration under the parsed command line, which `stop` stops.
    fn config(&self, stop: &Scope) -> agent::LaunchConfig {
        let (c, headless) = (self.c, self.mode.is_headless());
        let (mcp_servers, mcp_token) = self.reach.clone();
        agent::LaunchConfig {
            stop: stop.clone(),
            dir: self.dir.clone(),
            returns: headless,
            folder_host: None,
            propose: self.configs.clone().map(|configs| -> agent::Propose {
                Arc::new(move |of, text, why, model| {
                    configs.lock_ignore_poison().propose(of, text, why, model)
                })
            }),
            sandbox: (!self.process.product.shells.is_app()).then(|| self.sandbox.clone()),
            agent_idle: c
                .agent_idle
                .unwrap_or(IdleLimit::After(agent::fleet::AGENT_IDLE)),
            max_tokens: c.on.max_tokens,
            tools: if c.chat {
                provider::Toolset::default()
            } else {
                provider::Toolset::offered(c.thinking_tool)
            },
            resume_on_reset: resumes_on_reset(self.process.product, self.mode),
            disk_warn_bytes: self.disk_warn_bytes,
            fuel: agent::SPAWN_FUEL,
            search: self.search,
            mcp_token,
            mcp_servers,
            provider_source: Arc::clone(&self.opened.provider_source),
            roles: self.opened.roles.clone(),
            saved_model: Mutex::new(agent::SavedModel {
                project: (self.process.product.app.project(self.folder))
                    .map_err(|error| error.to_string()),
                line: 0,
            }),
        }
    }
}

/// Prepare the launch accounts, model, and roles. A resumed exarchate keeps its model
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
    let build = |choice| provider_source.build(&choice, &tuning, on.max_tokens, &admit);
    let provider = match opening {
        // A wrong name ends the launch before anything is made.
        InitialChoice::Named(choice) => Ok(build(choice)?),
        InitialChoice::Restored(choice) => build(choice).map_err(Some),
        InitialChoice::Choose(why) => Err(why),
    };
    Ok(LaunchAccounts {
        provider_source,
        provider,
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

/// Run with every engine at the place `name`. The exarchate, its log and its keys stay here.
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
    let ceiling = policy::ceiling(profile, &process.granted, sandbox.extend.as_deref())
        .map_err(|e| e.plain())?;
    let offline = policy::offline(&ceiling);
    let search = !offline && net_policy::for_profile(profile)?.search;
    let place = process.account_store.place(name)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = process.opened(&c.on, cwd.as_path(), resume.is_some(), mode)?;
    let system = prompt::assemble_remote(&c.system_files, !mode.is_headless(), c.edit)?;
    let app = process.product.app;
    let (_unbegun, dir, _lock, mut resumed, log) = dir_of(app, resume, cwd.as_path(), mode)?;
    let stop = &process.stop;
    if let Some((tree, _, options)) = &mut resumed {
        let engines = tree.replay.engines();
        let unsaid = place::retire(name, place.clone(), dir.clone(), engines, stop)
            .map_err(|e| format!("cannot resume {dir}, whose shells were at '{name}': {e}"))?;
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
        sandbox,
        folder: cwd.as_path(),
        log: Cell::new(log),
        c,
        mode,
        dir: &dir,
        opened,
        disk_warn_bytes,
        search,
        reach: reach(process, sandbox, &[], true, offline),
        configs: None,
        process,
    };
    let reach = |stop: &Scope| {
        place::launch(name, place, dir.clone(), ceiling, stop).map_err(|e| match stop.poll() {
            Ok(()) => e.to_string(),
            Err(_) => format!("the wait for the place '{name}' was stopped"),
        })
    };
    launching.host(stage, resumed, system, None, reach)
}

/// Run with every engine in a machine of the exarchate's own, a new one where it is resumed.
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
    // A machine has another `cwd` than the files mean.
    let at = CwdPath::new(folder.clone()).unwrap_or_else(|_| sandbox.cwd.clone());
    let global = (process.granted.iter())
        .map(|read| read.clone().moored(&at))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|why| why.plain())?;
    let config = folders::config_over(&global, &folders);
    if profile != policy::Profile::Dangerous {
        folders::holds_in_a_machine(&config, &folders)?;
    }
    let ceiling = policy::machine_ceiling(profile, (product.vm_ceiling)(profile)?, &config);
    let offline = policy::offline(&ceiling);
    let net_policy = if offline {
        NetPolicy::offline()
    } else {
        (product.net_policy)(profile)?
    };
    let opened = process.opened(&c.on, &folder, resume.is_some(), mode)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    // Last of the checks: detection may inflate and hash the boot media.
    let media = vm::boot_media(product.app, product.rootfs)?;
    let machines = product.app.machines().map_err(|e| e.to_string())?;
    let hypervisor = vm_manager::detect(media, machines.path().to_owned())
        .map_err(|e| e.worded(|path| ral_core::path::shown(path)).to_string())?;
    // Until here a signal ends the process.
    boot::face_process_signals(&terminal).map_err(signals::unheard)?;
    let (_unbegun, dir, lock, resumed, log) = dir_of(product.app, resume, &folder, mode)?;
    let host_folders: Vec<_> = folders.iter().map(|had| had.folder.root()).collect();
    let system = (product.prompt)(&|| {
        let (files, interactive) = (&c.system_files, !mode.is_headless());
        prompt::assemble_guest(files, &host_folders, interactive, c.edit, profile, offline)
    })?;
    let launching = PendingLaunch {
        sandbox,
        folder: &folder,
        log: Cell::new(log),
        c,
        mode,
        dir: &dir,
        opened,
        disk_warn_bytes,
        search: net_policy.search,
        reach: reach(process, sandbox, &config, true, offline),
        configs: None,
        process,
    };
    let shared = vm::shared_of(&folders);
    let (entered, (guest, staged)) = launching.begin(stage, resumed, |mut config, begin| {
        let booted = vm::boot(product.app, &*hypervisor, net_policy)?;
        vm::Guest::start(&process.stop, booted, ceiling, &shared, |mounts, engine| {
            let place = folders::ShellBackend::Machine(mounts);
            let shares = folders::Shares::new(product, profile, place, global, folders);
            config.folder_host = Some(Mutex::new(Box::new(shares)));
            begin(config, system, engine)
        })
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
    // An app's were chosen by the path that is shared, and exarch's as they were typed.
    let admit = |path: &Path| {
        if product.shells.is_app() {
            product.admit_chosen(path, machine)
        } else {
            product.open(path, machine)
        }
    };
    let (mut folders, left) = match resume {
        Some(resume) if chosen.is_empty() => {
            let had = resume.tree.replay.shared();
            folders::share_again(product, had, profile, machine)
        }
        _ if chosen.is_empty() && !product.shells.is_app() => {
            let here = [(launched_in.as_path(), profile.holds(false, machine))];
            let opened = vm::opening_folders(here, admit).map_err(|why| {
                format!("{why} (Without --folder, the launch directory is shared.)")
            });
            (opened?, vec![])
        }
        _ => {
            let chosen = (chosen.iter())
                .map(|(path, read_only)| (path.as_path(), profile.holds(*read_only, machine)));
            (vm::opening_folders(chosen, admit)?, vec![])
        }
    };
    for shared_folder in &mut folders {
        shared_folder.approved = folders::approved_in(product, &shared_folder.folder)?;
    }
    Ok((folders, left))
}

fn combine_failures(result: Result<(), String>, failures: &[String]) -> Result<(), String> {
    match (result, failures.is_empty()) {
        (result, true) => result,
        (Ok(()), false) => Err(failures.join("\n")),
        (Err(error), false) => Err(format!("{error}\n{}", failures.join("\n"))),
    }
}

fn export(target: &Path, agent: Option<&str>, out: Option<&Path>) -> Result<(), String> {
    let managed = app::ExarchateDir::named(target).map_err(|why| {
        format!(
            "could not open {} for export: {why}",
            ral_core::path::shown(target)
        )
    })?;
    tui::export_exarchate(&managed, agent, out)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{LaunchAccounts, PendingLaunch, Process, Reach, reach};
    use crate::agent::LaunchEngine;
    use crate::app::{self, Scratch};
    use crate::cli::Frontend;
    use crate::exarchate::IdleLimit;
    use crate::host::Host;
    use crate::mcp::Address;
    use crate::provider::ProviderStores;
    use crate::provider::credential::CredentialStore;
    use crate::provider::roles::Roles;
    use crate::provider::scripted::Script;
    use crate::provider::{Provider, ProviderSource, Tuning};
    use clap::Parser;
    use ral_core::authority::grant::value::{Grant, Item, Server, Side};
    use ral_core::path::CwdPath;
    use ral_core::process::until_a_signal;
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    fn process() -> Process {
        Process {
            product: &crate::product::EXARCH_PRODUCT,
            stores: ProviderStores::offline_for_test(CredentialStore::default()),
            stop: until_a_signal(),
            starter: std::cell::Cell::default(),
            granted: Vec::new(),
            mcp_servers: BTreeSet::new(),
            account_store: crate::product::EXARCH_PRODUCT.account_store(),
        }
    }

    #[test]
    fn synods_file_takes_no_grant_in_silence() {
        let grant = Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let says = crate::config::Config {
            grant,
            ..Default::default()
        };
        let path = "providers.ral".into();
        let files = [crate::config::Stated {
            path,
            says,
            before: Vec::new(),
        }];
        let synod = crate::product::Product {
            shells: crate::product::Shells::MachineOnly,
            ..crate::product::EXARCH_PRODUCT
        };
        assert!(
            super::granted(&synod, &files)
                .unwrap_err()
                .contains("Take it out")
        );
        assert_eq!(
            super::granted(&crate::product::EXARCH_PRODUCT, &files)
                .unwrap()
                .len(),
            1
        );
    }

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
    fn a_saved_token_goes_to_a_named_server_alone() {
        crate::tests::with_xdg_home(
            "launch::tests::a_saved_token_goes_to_a_named_server_alone",
            |_| {
                let product = &crate::product::EXARCH_PRODUCT;
                let process = process();
                let [named, unnamed, none] = ["a", "b", "c"].map(|host| {
                    let address = format!("https://{host}.example/mcp");
                    address.parse::<Address>().unwrap()
                });
                let store = product.account_store();
                for address in [&named, &unnamed] {
                    store
                        .save_mcp_token(address, || Ok("the-token".into()))
                        .unwrap();
                }
                let extend = crate::policy::CapabilityFile {
                    path: "x.ral".into(),
                    before: Vec::new(),
                    uses: vec![],
                    grant: Grant {
                        allow: Side {
                            net: Some(vec![Item::One(Server::Mcp(named.to_string()))]),
                            ..Side::default()
                        },
                        ..Grant::default()
                    },
                };
                let mut sandbox = crate::policy::Sandbox::for_test("reasonable");
                sandbox.extend = Some(Box::new(extend));
                let sent = |(_, token): &Reach, at| {
                    let sent = token(at).map(|token| token.is_some());
                    sent.map_err(|why| why.to_string())
                };
                for away in [false, true] {
                    let reach = reach(&process, &sandbox, &[], away, false);
                    assert_eq!(sent(&reach, &named), Ok(true));
                    let refusal = sent(&reach, &unnamed).unwrap_err();
                    assert!(refusal.contains("allow: [net: [`mcp"), "{refusal}");
                    assert_eq!(sent(&reach, &none).is_ok(), !away);
                    assert_eq!((reach.0)(), [named.clone()].into());
                }
                let offline = reach(&process, &sandbox, &[], true, true);
                assert!(sent(&offline, &named).is_err() && (offline.0)().is_empty());
                // A yes that denies the network, as `Configs` restates it.
                let denies = Side {
                    net: Some(vec![Item::Any]),
                    ..Side::default()
                };
                let says = crate::config::Config {
                    grant: Grant {
                        deny: denies,
                        ..Grant::default()
                    },
                    ..Default::default()
                };
                let listening = reach(&process, &sandbox, &[], false, false);
                process
                    .account_store
                    .restate(Ok(vec![crate::config::Stated {
                        path: "config.ral".into(),
                        says,
                        before: Vec::new(),
                    }]));
                assert!(sent(&listening, &named).is_err() && (listening.0)().is_empty());
                process.account_store.restate(Ok(Vec::new()));
                sandbox.base = "dangerous".into();
                let any = reach(&process, &sandbox, &[], false, false);
                assert_eq!(sent(&any, &unnamed), Ok(true));
            },
        );
    }

    #[test]
    fn a_resume_has_what_was_typed_then() {
        let c = crate::cli::Cli::try_parse_from(["exarch", "--resume"]).unwrap();
        let mut had = crate::policy::Sandbox::for_test("read-only");
        had.extend = Some(Box::new(crate::policy::CapabilityFile {
            path: "typed.ral".into(),
            before: Vec::new(),
            uses: vec![],
            grant: Grant::default(),
        }));
        let now = super::sandbox(
            &c.launch,
            had.cwd.clone(),
            Some(Ok(had.clone())),
            &until_a_signal(),
        )
        .unwrap();
        assert_eq!(now, had);
    }

    #[cfg(unix)]
    #[test]
    fn a_projects_denial_of_the_network_withholds_search_and_mcp_at_a_place() {
        let denial = crate::policy::CapabilityFile {
            path: "config.ral".into(),
            before: Vec::new(),
            uses: vec![],
            grant: Grant {
                deny: Side {
                    net: Some(vec![Item::Any]),
                    ..Side::default()
                },
                ..Grant::default()
            },
        };
        let sandbox = crate::policy::Sandbox::for_test("reasonable");
        let config = [denial];
        let profile = crate::policy::Profile::Reasonable;
        let ceiling = crate::policy::ceiling(profile, &config, None).unwrap();
        let offline = crate::policy::offline(&ceiling);
        assert!(offline, "so no search");
        let (_, token) = reach(&process(), &sandbox, &config, true, offline);
        assert!(token(&"https://a.example/mcp".parse().unwrap()).is_err());
    }

    #[test]
    fn an_attach_finds_what_was_approved_for_a_project_by_the_runs_name() {
        crate::tests::with_xdg_home(
            "launch::tests::an_attach_finds_what_was_approved_for_a_project_by_the_runs_name",
            |home| {
                let product = &crate::product::EXARCH_PRODUCT;
                let folder = CwdPath::new(home.join("shop")).unwrap();
                let file = home.join("shop/.exarch/config.ral");
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                let source = "return [providers: [work: [endpoint: 'https://w.example/', \
                              protocol: 'responses']]]";
                std::fs::write(&file, source).unwrap();
                let (mut yes, mut out) = (&b"y\n"[..], Vec::new());
                let fits = |_| Ok(());
                crate::config::change::ask(product.app, &folder, false, fits, &mut yes, &mut out)
                    .unwrap();
                let (dir, _lock) = product.app.new_dir(folder.as_path()).unwrap();
                let project = product.app.project_of(&crate::name_of(&dir));
                let store = product.account_store_of(project, crate::config::Run::Starting);
                let providers = store.settings().unwrap().providers;
                assert_eq!(providers.keys().collect::<Vec<_>>(), ["work"]);
            },
        );
    }

    #[test]
    fn the_fleet_starts_with_the_parsed_agent_idle() {
        let process = process();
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
                dir: &scratch.test_sibling("exarchate").unwrap(),
                sandbox: &sandbox,
                folder: sandbox.cwd.as_path(),
                log: std::cell::Cell::default(),
                opened: LaunchAccounts {
                    provider_source: Arc::new(ProviderSource::scripted([])),
                    provider: Err(None),
                    tuning: Tuning::default(),
                    roles: Roles::default(),
                },
                disk_warn_bytes: None,
                search: false,
                reach: reach(&process, &sandbox, &[], false, false),
                configs: None,
                process: &process,
            }
            .config(&until_a_signal());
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
