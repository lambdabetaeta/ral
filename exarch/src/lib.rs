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
pub(crate) mod enquiry;
pub(crate) mod headless;
pub mod host;
pub(crate) mod latch;
pub(crate) mod library;
pub mod net_policy;
pub mod policy;
pub mod port;
pub mod prompt;
pub mod provider;
pub mod record;
pub(crate) mod schedule;
pub(crate) mod shell_eval;
pub(crate) mod signals;
mod site;
pub(crate) mod skill;
#[cfg(all(unix, test))]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod test_helper;
pub(crate) mod tui;
#[cfg(feature = "vm")]
pub mod vm;
pub mod wallet;

use clap::Parser;
use host::Host;
use provider::state::{Opening, opening};
use provider::{Bureau, Choice, Holdings, Pool};
use ral_core::own::OwnDir;
use ral_core::path::XdgKind;
use std::sync::Arc;

/// The one boot recipe table, for the identity engine and the `--engine` child
/// alike.
pub static INSTALLERS: [ral_core::engine::EngineInstaller; 1] =
    [ral_core::engine::EngineInstaller {
        tag: shell_eval::builtins::INSTALLER_TAG,
        runtime: boot::engine_runtime,
        root: boot::engine_root,
        narrow: policy::base_layer,
    }];

/// The full pre-`main` dispatch for a `main`: core's
/// [`serve_process`](ral_core::invocation::serve_process) over exarch's
/// [`INSTALLERS`], and the exit its answer calls for
/// ([`exit_if_served`](ral_core::invocation::exit_if_served)).
///
/// Returns only when this process is no re-exec child, so a `main` calls it as
/// its first real statement.  A `#[ctor]` calls
/// [`exit_if_re_exec_child_before_main`] instead, which differs only in where
/// it reads argv.
pub fn exit_if_re_exec_child() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process(&INSTALLERS));
}

/// [`exit_if_re_exec_child`] for a `#[ctor]`: core's
/// [`serve_process_before_main`](ral_core::invocation::serve_process_before_main)
/// over the same [`INSTALLERS`], and the same exit.
///
/// The pipeline anchor re-execs the running binary, which under `cargo test` is
/// the libtest harness, so its flag must be served before libtest sees argv and
/// rejects it.  A constructor runs before `main`, where std has argv on some
/// platforms and not others, hence the separate form; it is the body of every
/// [`pre_main_ctor!`] and not otherwise called.
#[doc(hidden)]
pub fn exit_if_re_exec_child_before_main() {
    ral_core::invocation::exit_if_served(ral_core::invocation::serve_process_before_main(
        &INSTALLERS,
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
    pub base: &'a str,
    pub extend: Option<&'a std::path::Path>,
    pub restrict_files: &'a [std::path::PathBuf],
    pub cwd: &'a ral_core::path::CwdPath,
}

/// The binary's entry point, lifted into the library so integration tests can
/// link the whole crate.
///
/// It parses the CLI, composes the capability lattice, builds a [`Host`] and
/// [`provider::Provider`], and hands off to a frontend.
///
/// # Errors
/// Returns `Err` if the CLI is misused, if no provider is available, or if
/// loading the provider config, resolving the model selection, building the
/// capability policy, setting up the scratch/log directories, or the chosen
/// frontend fails.
pub fn run() -> Result<(), String> {
    let mut c = cli::Cli::parse();
    let headless = c.is_headless();
    // Subcommands act and exit before the provider-availability check below,
    // since `login` is how the OpenAI provider becomes available.
    if let Some(command) = c.command.take() {
        return match command {
            cli::Command::Login {
                service,
                account,
                device_auth,
            } => provider::oauth::login(service, account, device_auth),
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
            cli::Command::Export { session, out } => {
                let (snapshot, _lock) = tui::inactive_snapshot(&session).map_err(|e| {
                    format!("could not export {}: {e}", ral_core::path::shown(&session))
                })?;
                match &out {
                    Some(dest) => tui::export_to(&snapshot, dest, tui::Format::Plain),
                    None => {
                        tui::export(&snapshot, &mut std::io::stdout().lock(), tui::Format::Plain)
                    }
                }
                .map_err(|e| format!("could not export {}: {e}", ral_core::path::shown(&session)))
            }
        };
    }
    let seed = cli::load_seed(c.prompt.take(), c.file.take())?;
    if c.vm {
        #[cfg(feature = "vm")]
        {
            return run_vm(&c, seed);
        }
        #[cfg(not(feature = "vm"))]
        {
            return Err(
                "--vm is unavailable: this exarch binary was built without the `vm` feature".into(),
            );
        }
    }

    let launch_cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let state_dir = app::EXARCH
        .project(launch_cwd.as_path())
        .map_err(|error| error.to_string())?;
    let prepared = prepare_provider(&c, &state_dir)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;

    // Before the policy freezes: a `scratch` place in a profile anchors to it.
    let scratch =
        Arc::new(app::Scratch::new(app::EXARCH).map_err(|e| format!("scratch dir: {e}"))?);
    let invocation = policy::for_invocation(
        &launch_cwd,
        scratch.spelling(),
        &c.base,
        c.extend.as_deref(),
        &c.restrict,
        ral_core::authority::sandbox::pinned_arg0(),
    )
    .map_err(|e| e.plain())?;
    let (_mode, terminal, _warn) = ral_core::io::terminal::TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    // Held for the whole run: the lock is the launcher's, not the node's.
    let (run, _run_lock, resumes) = resolve_run(launch_cwd.as_path(), c.resume.take())?;
    if headless && resumes {
        let open = record::AgentLog::human_children(
            &run.dir("sessions").map_err(|error| error.to_string())?,
        )
        .map_err(|e| format!("could not inspect {run}: {e}"))?
        .len();
        if open != 1 {
            return Err(format!(
                "a headless run reopens exactly one session; this run has {open} open: resume it in the TUI, which reopens all of them"
            ));
        }
    }
    let config_dir = app::EXARCH.xdg_dir(XdgKind::Config);
    // The boot's own reads are judged under the baseline of a runtime built here,
    // before any is made; a host that cannot resolve its baseline boots nothing.
    let boot_floor = ral_core::Runtime::bare(terminal)
        .map_err(|e| e.with_context("exarch cannot start").plain())?;
    // Chat registers no tools, so there is nothing for a system prompt to say.
    let system = if c.chat {
        prompt::CHAT_SYSTEM.to_string()
    } else {
        prompt::assemble(
            &c.system_files,
            &invocation.stack,
            boot_floor.baseline(),
            app::EXARCH,
            &launch_cwd,
            config_dir.as_deref(),
            !headless,
            c.edit,
        )?
    };
    let system_size = system.len();
    let search = net_policy::load()?.search;
    let (opened, roles) = prepared.open(&c, (!headless).then_some(&run))?;
    let config = launch_config(
        &c,
        system,
        run,
        disk_warn_bytes,
        search,
        &opened.bureau,
        roles,
    );
    let engine = agent::RootEngine::Identity {
        scratch,
        cwd: launch_cwd.clone(),
        grants: invocation.stack,
        terminal,
    };
    let host = if resumes {
        Host::resume(config, engine, &opened.provider)
    } else {
        Host::found(config, engine, Arc::clone(&opened.provider))
    }
    .map_err(|e| format!("session init: {e}"))?;

    let info = SessionInfo {
        system_size,
        system_files: &c.system_files,
        base: &c.base,
        extend: c.extend.as_deref(),
        restrict_files: &invocation.restricts,
        cwd: &launch_cwd,
    };
    let result = attend(&c, &host, &info, opened, seed);
    let port = host.port();
    let failures = host.end();
    report_and_combine(result, &port, &failures)
}

/// A launch's provider, judged before anything is set up and opened once the run exists.
struct PreparedProvider {
    holdings: Holdings,
    available: Vec<provider::Account>,
    state_dir: OwnDir,
    tuning: provider::Tuning,
    opening: Opening,
    roles: Vec<(String, Choice)>,
}

/// What a frontend drives the session with.
struct OpenedProvider {
    bureau: Arc<Bureau>,
    provider: Arc<provider::Provider>,
    /// The terminal a model picker already took, which the TUI keeps.
    screen: Option<tui::TerminalGuard>,
}

fn prepare_provider(c: &cli::Cli, state_dir: &OwnDir) -> Result<PreparedProvider, String> {
    let store = wallet::Wallet::of(app::EXARCH, config::CONFIG_FILE, config::LABEL)
        .map_err(|error| error.to_string())?
        .prepare()?;
    let available = store.available();
    if available.is_empty() {
        return Err(
            "no provider available: set a provider API key (e.g. ANTHROPIC_API_KEY, \
             OPENAI_API_KEY, OPENROUTER_API_KEY, DEEPSEEK_API_KEY), then store others with /providers"
                .into(),
        );
    }
    let holdings = Holdings::new(store, app::EXARCH);
    let saved = provider::state::load(state_dir);
    let mut tuning = provider::Tuning::initial();
    if let Some(rung) = c.effort.as_deref() {
        tuning.effort = provider::effort_by_label(rung)?;
    }
    let opening = opening(
        c.provider.as_deref(),
        c.model.as_deref(),
        c.via.as_ref(),
        saved.as_ref(),
        &available,
        |account| provider::models::listing_of(&holdings.catalog, &account.id),
    )?;
    let roles = provider::roles::bindings(
        &c.role,
        &c.role_provider,
        &c.role_via,
        &available,
        |account| provider::models::listing_of(&holdings.catalog, &account.id),
    )?;
    Ok(PreparedProvider {
        holdings,
        available,
        state_dir: state_dir.clone(),
        tuning,
        opening,
        roles,
    })
}

impl PreparedProvider {
    /// The opened provider, and the roles minted on its bureau for the launch.
    fn open(
        self,
        c: &cli::Cli,
        attended: Option<&OwnDir>,
    ) -> Result<(OpenedProvider, provider::roles::Roles), String> {
        let bureau = Arc::new(Bureau::Live {
            engine: Pool::new(),
            holdings: self.holdings,
        });
        let roles = provider::roles::Roles::mint(self.roles, &bureau, &self.tuning, c.max_tokens)?;
        let (provider, screen) = open(self.opening, &self.tuning, attended, &bureau, c.max_tokens)?;
        let _ = provider::state::save(
            &self.state_dir,
            &provider::state::State::of(&provider, &self.available),
        );
        Ok((
            OpenedProvider {
                bureau,
                provider,
                screen,
            },
            roles,
        ))
    }
}

/// Drive `host`'s session through the frontend the command line chose.
fn attend(
    c: &cli::Cli,
    host: &Host,
    info: &SessionInfo<'_>,
    opened: OpenedProvider,
    seed: Option<String>,
) -> Result<Option<tui::Leaving>, String> {
    let OpenedProvider {
        bureau,
        provider,
        screen,
    } = opened;
    if c.is_headless() {
        let children = host.children();
        let [root] = children[..] else {
            return Err("a headless run holds exactly one session".into());
        };
        let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
        return headless::Headless::new(root, &mut out, &mut err)
            .run(
                &host.port(),
                host.feed(),
                info,
                &provider,
                seed,
                c.output_format,
            )
            .map(|()| None);
    }
    let screen = screen.map_or_else(|| tui::enter(host.run_dir()), Ok)?;
    tui::run(screen, host.port(), host.feed(), info, &bureau, seed, c.vi).map(Some)
}

fn report_and_combine(
    result: Result<Option<tui::Leaving>, String>,
    port: &port::Port,
    failures: &[String],
) -> Result<(), String> {
    if let Ok(Some(leaving)) = &result {
        leaving.report(port.usage());
    }
    combine_failures(result.map(drop), failures)
}

#[cfg(feature = "vm")]
fn run_vm(c: &cli::Cli, seed: Option<String>) -> Result<(), String> {
    let shown: vm_manager::Spelling = |path| ral_core::path::shown(path);
    let headless = c.is_headless();
    let base = policy::parse_base(&c.base).map_err(|e| e.plain())?;
    // First, so a host that cannot run a machine refuses before anything is set up.
    let hypervisor =
        vm_manager::detect(vm::boot_media(app::EXARCH, vm_manager::RootfsFlavor::Dev)?)
            .map_err(|e| e.worded(shown).to_string())?;
    let launch_cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let folders = opening_folders(&c.folders, launch_cwd.as_path(), base)?;
    let ceiling = policy::base_value(base).map_err(|e| e.plain())?;
    let net_policy = net_policy::for_base(base)?;
    let state_dir = app::EXARCH
        .project(launch_cwd.as_path())
        .map_err(|error| error.to_string())?;
    let prepared = prepare_provider(c, &state_dir)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let audit = app::EXARCH
        .own(XdgKind::State)
        .and_then(netgate::AuditLog::open)
        .map_err(|e| format!("network audit ledger: {e}"))?;
    let (_mode, terminal, _warn) = ral_core::io::terminal::TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    // `--vm` conflicts with `--resume`, so the run is a new one.
    let (run, _run_lock, _) = resolve_run(launch_cwd.as_path(), None)?;
    let host_folders: Vec<std::path::PathBuf> =
        folders.values().map(|share| share.folder.clone()).collect();
    let system = prompt::assemble_guest(
        &c.system_files,
        &host_folders,
        app::EXARCH.xdg_dir(XdgKind::Config).as_deref(),
        !headless,
        c.edit,
        matches!(base, policy::Base::Confined),
    )?;
    let system_size = system.len();
    let (opened, roles) = prepared.open(c, (!headless).then_some(&run))?;
    let config = launch_config(
        c,
        system,
        run,
        disk_warn_bytes,
        net_policy.search,
        &opened.bureau,
        roles,
    );
    let booted = hypervisor
        .boot()
        .map_err(|e| format!("could not start a machine: {}", e.worded(shown)))?;
    let guest = vm::Guest::start(
        booted,
        config,
        ceiling,
        Arc::clone(&opened.provider),
        netgate::Config {
            policy: Arc::new(net_policy),
            audit,
            dialer: Arc::new(netgate::System),
        },
        &folders,
    )?;

    let info = SessionInfo {
        system_size,
        system_files: &c.system_files,
        base: &c.base,
        extend: None,
        restrict_files: &[],
        cwd: &launch_cwd,
    };
    let result = attend(c, guest.host(), &info, opened, seed);
    let port = guest.host().port();
    report_and_combine(result, &port, guest.end().err().as_slice())
}

/// The folders a `--vm` launch opens with: each of `chosen`, else the launch directory, admitted
/// and named in order, read-only where asked or where `base` confines writes.
///
/// # Errors
/// Refuses more folders than a machine shares, a folder [`vm::Folder::admit`] refuses, and one
/// that meets a folder before it.
#[cfg(feature = "vm")]
fn opening_folders(
    chosen: &[(std::path::PathBuf, bool)],
    launch_cwd: &std::path::Path,
    base: policy::Base,
) -> Result<std::collections::BTreeMap<vm_manager::FolderName, vm_manager::Share>, String> {
    let launch = [(launch_cwd.to_path_buf(), false)];
    let chosen = if chosen.is_empty() {
        &launch[..]
    } else {
        chosen
    };
    if chosen.len() > vm_manager::MAX_FOLDERS {
        return Err(format!(
            "At most {} folders can be shared at once, and {} were given with --folder.",
            vm_manager::MAX_FOLDERS,
            chosen.len()
        ));
    }
    let mut admitted: Vec<(vm_manager::FolderName, vm::Folder, bool)> = Vec::new();
    for (path, read_only) in chosen {
        let folder = vm::Folder::admit(path)?;
        folder.clear_of(admitted.iter().map(|(name, folder, _)| (name, folder)))?;
        let name = folder.mint(&admitted.iter().map(|(name, ..)| name).collect::<Vec<_>>());
        admitted.push((name, folder, *read_only || base.confines_writes()));
    }
    Ok(admitted
        .into_iter()
        .map(|(name, folder, read_only)| {
            let share = vm_manager::Share {
                folder: folder.root().as_path().to_path_buf(),
                read_only,
            };
            (name, share)
        })
        .collect())
}

/// The launch's configuration under the parsed command line.
fn launch_config(
    c: &cli::Cli,
    system: String,
    run_dir: OwnDir,
    disk_warn_bytes: Option<u64>,
    search: bool,
    bureau: &Arc<Bureau>,
    roles: provider::roles::Roles,
) -> agent::LaunchConfig {
    let headless = c.is_headless();
    agent::LaunchConfig {
        system,
        run_dir,
        returns: headless,
        admission: agent::Admission::Free,
        helper_idle: c.helper_idle,
        max_tokens: c.max_tokens,
        tools: if c.chat {
            provider::Toolset::default()
        } else {
            provider::Toolset::offered(c.thinking_tool)
        },
        allow_schedule: c.allow_schedule,
        resume_on_reset: !headless,
        disk_warn_bytes,
        fuel: agent::SPAWN_FUEL,
        search,
        factory: None,
        bureau: Arc::clone(bureau),
        roles,
    }
}

fn combine_failures(result: Result<(), String>, failures: &[String]) -> Result<(), String> {
    match (result, failures.is_empty()) {
        (result, true) => result,
        (Ok(()), false) => Err(failures.join("\n")),
        (Err(error), false) => Err(format!("{error}\n{}", failures.join("\n"))),
    }
}

/// Resolve a fresh or resumable run directory, retaining the lock for the
/// process that owns it; the flag says whether its open sessions are to be
/// resumed.
///
/// A named run is reopened from the held state directory ([`OwnDir::within`]),
/// so only a run exarch keeps is accepted.
#[allow(
    clippy::option_option,
    reason = "the CLI distinguishes absent, bare, and named resume"
)]
fn resolve_run(
    cwd: &std::path::Path,
    resume: Option<Option<std::path::PathBuf>>,
) -> Result<(OwnDir, app::RunLock, bool), String> {
    if let Some(target) = resume {
        if let Some(target) = target {
            let run = app::EXARCH
                .own(XdgKind::State)
                .map_err(|error| error.to_string())?
                .within(&app::normalize_resume_target(&target)?)
                .map_err(|error| error.to_string())?;
            return match lock_resumable(&run)? {
                Ok(lock) => Ok((run, lock, true)),
                Err(Declined::NoOpenSession) => Err(format!(
                    "--resume target {run} has no open session; pass a run directory with a sessions/<n>/{} that was not closed with /close",
                    record::RECORD
                )),
                Err(Declined::InUse) => Err(format!(
                    "--resume target {run} is already running; its lock is held by another exarch"
                )),
            };
        }
        let project = app::EXARCH
            .project(cwd)
            .map_err(|error| error.to_string())?;
        let candidates = app::resume_candidates(&project)
            .map_err(|error| format!("could not inspect resumable runs: {error}"))?;
        for name in candidates {
            let run = project.dir(&name).map_err(|error| error.to_string())?;
            if let Ok(lock) = lock_resumable(&run)? {
                return Ok((run, lock, true));
            }
        }
        return Err(format!(
            "--resume found no unlocked run with an open session under {project}"
        ));
    }

    let run = app::EXARCH
        .new_run(cwd)
        .map_err(|error| format!("log dir: {error}"))?;
    let lock = app::RunLock::try_acquire(&run)
        .map_err(|error| format!("could not lock {run}: {error}"))?;
    Ok((run, lock, false))
}

/// Why a run is not to be resumed.
enum Declined {
    /// Every session of it was closed, or none recorded.
    NoOpenSession,
    /// Another exarch holds its lock.
    InUse,
}

/// `run`'s lock, taken to resume it: the lock, or why the run is declined.
///
/// # Errors
/// A run that cannot be inspected or locked.
fn lock_resumable(run: &OwnDir) -> Result<Result<app::RunLock, Declined>, String> {
    let open = run
        .dir("sessions")
        .map_err(std::io::Error::from)
        .and_then(|sessions| record::AgentLog::human_children(&sessions))
        .map_err(|error| format!("cannot inspect {run}: {error}"))?;
    if open.is_empty() {
        return Ok(Err(Declined::NoOpenSession));
    }
    match app::RunLock::try_acquire(run) {
        Ok(lock) => Ok(Ok(lock)),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(Err(Declined::InUse)),
        Err(error) => Err(format!("cannot resume {run}: {error}")),
    }
}

/// The provider a launch opens with: `opening` built, or — when it names no
/// choice, or a remembered one no longer stands — one chosen on a screen taken
/// in `attended`, the run directory of a launch with a human at it. That
/// screen is handed back for the session to keep.
///
/// # Errors
/// If a named choice does not build, if a choice is needed with no human to
/// make it, or if the user backs out of the picker.
fn open(
    opening: Opening,
    tuning: &provider::Tuning,
    attended: Option<&OwnDir>,
    bureau: &Bureau,
    max_tokens: Option<u32>,
) -> Result<(Arc<provider::Provider>, Option<tui::TerminalGuard>), String> {
    let build = |choice: Choice| bureau.build(choice, tuning, max_tokens);
    let choose = |among, why: Option<String>| {
        let Some(run) = attended else {
            return Err(format!(
                "{}: pass --model NAME for a headless run",
                why.as_deref().unwrap_or("no model chosen")
            ));
        };
        let mut screen = tui::enter(run)?;
        let pick = tui::choose(&mut screen, bureau, among, tuning, why)?;
        let provider = bureau.build(pick.choice, &pick.tuning, max_tokens)?;
        Ok((provider, Some(screen)))
    };
    match opening {
        Opening::Named(choice) => Ok((build(choice)?, None)),
        Opening::Restored(choice, among) => match build(choice) {
            Ok(provider) => Ok((provider, None)),
            Err(why) => choose(
                among,
                Some(format!("could not restore the saved model: {why}")),
            ),
        },
        Opening::Choose(among, why) => choose(among, why),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{Declined, Host, launch_config, lock_resumable};
    use crate::agent::RootEngine;
    use crate::app::{self, Scratch};
    use crate::provider::roles::Roles;
    use crate::provider::scripted::Script;
    use crate::provider::{Bureau, Provider};
    use crate::record::{AgentId, AgentLog, Opening, Selected};
    use clap::Parser;
    use ral_core::own::OwnDir;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn the_parsed_helper_idle_reaches_the_founded_fleet() {
        let dir = ral_core::own::OwnDir::for_test("launch-config").unwrap();
        let found = |args: &[&str]| {
            let c = crate::cli::Cli::try_parse_from(
                std::iter::once("exarch").chain(args.iter().copied()),
            )
            .unwrap();
            let cfg = launch_config(
                &c,
                "system".into(),
                (*dir).clone(),
                None,
                false,
                &Arc::new(Bureau::scripted([])),
                Roles::default(),
            );
            let engine = RootEngine::Identity {
                scratch: Arc::new(Scratch::for_test(app::EXARCH, "launch-config").unwrap()),
                cwd: ral_core::host::cwd().unwrap(),
                grants: ral_core::authority::policy::GrantStack::default(),
                terminal: ral_core::io::terminal::TerminalState::default(),
            };
            let provider = Arc::new(Provider::scripted("test-model", Script::new()));
            Host::found(cfg, engine, provider).unwrap()
        };
        for (args, idle) in [
            (&[][..], crate::agent::fleet::HELPER_IDLE),
            (&["--helper-idle", "90m"][..], Duration::from_mins(90)),
        ] {
            let host = found(args);
            assert_eq!(host.fleet().launch.idle, idle);
            assert_eq!(host.end(), [] as [String; 0]);
        }
    }

    #[cfg(feature = "vm")]
    #[test]
    fn opening_folders_are_admitted_named_in_order_and_kept_apart() {
        use super::opening_folders;
        use crate::policy::Base;
        let tmp = tempfile::tempdir().unwrap();
        let alpha = tmp.path().join("alpha");
        let beta = tmp.path().join("beta");
        let other_beta = tmp.path().join("other").join("beta");
        for dir in [&alpha.join("sub"), &beta, &other_beta] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let named = |chosen: &[(std::path::PathBuf, bool)], launch: &std::path::Path, base| {
            opening_folders(chosen, launch, base).map(|folders| {
                (folders.iter())
                    .map(|(name, share)| (name.as_str().to_owned(), share.read_only))
                    .collect::<Vec<_>>()
            })
        };
        let chosen = [(alpha.clone(), false), (beta, true), (other_beta, false)];
        assert_eq!(
            named(&chosen, tmp.path(), Base::Reasonable).unwrap(),
            [
                ("alpha".to_owned(), false),
                ("beta".to_owned(), true),
                ("beta 2".to_owned(), false)
            ]
        );
        assert_eq!(
            named(&[], &alpha, Base::ReadOnly).unwrap(),
            [("alpha".to_owned(), true)],
            "the launch directory is shared, and a confining base makes it read-only"
        );
        let nested = [(alpha.clone(), false), (alpha.join("sub"), false)];
        assert!(named(&nested, tmp.path(), Base::Reasonable).is_err());
        let many: Vec<_> = (0..=vm_manager::MAX_FOLDERS)
            .map(|i| (tmp.path().join(format!("extra-{i}")), false))
            .collect();
        let why = named(&many, tmp.path(), Base::Reasonable).unwrap_err();
        assert!(why.contains("At most"), "{why}");
    }

    fn is_locked(run: &OwnDir) -> bool {
        app::RunLock::try_acquire(run).is_err()
    }

    #[test]
    fn a_run_is_resumable_only_when_it_has_an_open_session_and_a_free_lock() {
        let project = OwnDir::for_test("lock-resumable").expect("a project directory");
        let closed = project.make_dir("closed").unwrap();
        closed.make_dir("sessions").unwrap();
        assert!(matches!(
            lock_resumable(&closed),
            Ok(Err(Declined::NoOpenSession))
        ));
        assert!(!is_locked(&closed), "a declined run's lock is not taken");

        let run = project.make_dir("open").unwrap();
        AgentLog::create(
            &run.make_dir("sessions").unwrap(),
            AgentId::new(0),
            Opening {
                parent: None,
                name: "main",
                returns: false,
                selected: &Selected::for_test("test-model"),
                system: "system",
                inherited: None,
            },
        )
        .expect("an open session");
        let Ok(Ok(lock)) = lock_resumable(&run) else {
            panic!("an open, unlocked run is resumable")
        };
        assert!(is_locked(&run));
        assert!(matches!(lock_resumable(&run), Ok(Err(Declined::InUse))));
        drop(lock);
        assert!(!is_locked(&run));
        assert!(matches!(lock_resumable(&run), Ok(Ok(_))));
    }
}
