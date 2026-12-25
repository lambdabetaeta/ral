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
pub(crate) mod headless;
pub mod host;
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

use clap::Parser;
use host::{Host, Stage};
use provider::models::Ask;
use provider::state::{Opening, State, opening};
use provider::{Bureau, Choice, Holdings, Provider, Tuning};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use ral_core::process::{AmbientForward, Scope, SessionScope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt as _;
use record::{AgentId, PostId, Resumed, recover};
use runs::Resume;
use std::{collections::BTreeMap, io, path::Path, sync::Arc};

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
    pub profile: &'a str,
    pub extend: Option<&'a std::path::Path>,
    pub restrict_files: &'a [std::path::PathBuf],
    pub cwd: &'a ral_core::path::CwdPath,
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
/// frontend fails.
pub fn run() -> Result<(), String> {
    let mut c = cli::Cli::parse();
    let mode = Frontend::of(&c);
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
            cli::Command::Export { run, agent, out } => {
                export(&run, agent.as_deref(), out.as_deref())
            }
            cli::Command::Place { restrict, task } => place::serve(&restrict, task),
            #[cfg(unix)]
            cli::Command::Start(_) => window::start::start(),
            #[cfg(unix)]
            cli::Command::Serve(flags) => launch(*flags, Frontend::Served, None),
            #[cfg(unix)]
            cli::Command::Attach { run, at, vi } => attach(at, run.as_deref(), vi),
            #[cfg(unix)]
            cli::Command::Runs { at } => window::attach::runs(at),
            #[cfg(unix)]
            cli::Command::Window { run } => window::attach::window(run.as_deref()),
            #[cfg(not(unix))]
            cli::Command::Start(_)
            | cli::Command::Serve(_)
            | cli::Command::Attach { .. }
            | cli::Command::Runs { .. }
            | cli::Command::Window { .. } => Err(
                "on Windows a run has only its own window yet, and that window no other run".into(),
            ),
        };
    }
    launch(c.launch, mode, c.prompt)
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
    if c.vm {
        #[cfg(feature = "vm")]
        return run_vm(&c, mode, stage);
        #[cfg(not(feature = "vm"))]
        return Err(
            "--vm is unavailable: this exarch binary was built without the `vm` feature".into(),
        );
    }
    let at = c.at.take();
    #[cfg(not(unix))]
    if let Some(name) = at {
        return Err(format!(
            "--at {name} is unavailable: exarch reaches no place from Windows yet"
        ));
    }
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    // Before the accounts are looked for, and without making anything.
    let resume = (c.resume.take())
        .map(|target| {
            policy::parse_profile(&c.profile).map_err(|e| e.plain())?;
            let options = resume_options(mode, stage.as_ref());
            runs::select(cwd.as_path(), target.as_deref(), options, at.as_deref())
        })
        .transpose()?;
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    let holdings = holdings()?;
    let host = |stage, resume| match at.as_deref() {
        #[cfg(unix)]
        Some(name) => run_at(&c, mode, &cwd, &holdings, stage, resume, name),
        _ => run_local(&c, mode, &cwd, &holdings, terminal, stage, resume),
    };
    match host(stage, resume)? {
        None => Ok(()),
        Some(Taken::Resume(resume)) => host(None, Some(*resume)).map(drop),
        #[cfg(unix)]
        Some(Taken::Window(run, window)) => {
            let vi = matches!(mode, Frontend::Terminal { vi: true });
            watch(&window::attach::Machine::Here, &run, *window, vi, watching)
        }
    }
}

/// What he took up in the window instead of founding one.
enum Taken {
    Resume(Box<Resume>),
    #[cfg(unix)]
    Window(String, Box<window::Window>),
}

#[derive(Clone, Copy)]
enum Frontend {
    Headless(headless::OutputFormat),
    Terminal {
        vi: bool,
    },
    /// No window of its own: they come to its socket, and go.
    #[cfg(unix)]
    Served,
}

impl Frontend {
    fn of(c: &cli::Cli) -> Self {
        if c.is_headless() {
            Self::Headless(c.output_format)
        } else {
            Self::Terminal { vi: c.vi }
        }
    }

    fn is_headless(self) -> bool {
        matches!(self, Self::Headless(_))
    }
}

fn run_local(
    c: &cli::Launch,
    mode: Frontend,
    cwd: &CwdPath,
    holdings: &Holdings,
    terminal: TerminalState,
    stage: Option<Stage>,
    resume: Option<Resume>,
) -> Result<Option<Taken>, String> {
    let bound = (resume.as_ref())
        .map(|Resume { app, run, .. }| {
            app::Scratch::check_resume(*app, run).map_err(|e| format!("scratch for {run}: {e}"))
        })
        .transpose()?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let search = net_policy::load()?.search;
    let opened = prepare_provider(c, cwd, holdings, resume.is_some())?;
    // Bound first, so that it goes last.
    let (_unbegun, run, lock, resumed) = run_of(resume, cwd.as_path())?;
    let scratch = match bound {
        Some(bound) => bound.open(lock),
        None => app::Scratch::found(app::EXARCH, &run, lock),
    }
    .map_err(|e| format!("scratch for {run}: {e}"))?;
    let scratch = Arc::new(scratch);
    let invocation = policy::for_invocation(
        cwd,
        scratch.spelling(),
        &c.profile,
        c.extend.as_deref(),
        &c.restrict,
        ral_core::authority::sandbox::pinned_arg0(),
    )
    .map_err(|e| e.plain())?;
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
            cwd,
            !mode.is_headless(),
            c.edit,
        )?
    };
    let engine = agent::LaunchEngine::home(
        Arc::clone(&scratch),
        cwd.clone(),
        invocation.stack,
        terminal,
    )
    .map_err(|e| e.with_context("exarch cannot start").plain())?;
    let launching = Launching {
        info: session_info(c, cwd, None, &system, &invocation.restricts),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        stop: signals::stop(),
    };
    let engine = |_: &Scope| Ok(engine.clone());
    launching.host(stage, resumed, system, engine)
}

/// The name of `run`'s folder, which is the run's own.
#[cfg(unix)]
fn run_name(run: &OwnDir) -> String {
    ral_core::path::file_name(run.path()).map_or_default(ral_core::path::shown)
}

/// `exarch attach`: a window on a run, until he leaves it or the run is over.
#[cfg(unix)]
fn attach(at: Option<String>, wanted: Option<&str>, vi: bool) -> Result<(), String> {
    let machine = window::attach::Machine::named(at)?;
    let run = machine.chosen(wanted)?;
    let dial = || machine.dial(&run);
    let window =
        window::Window::open(&dial).map_err(|why| format!("could not attach to {run}: {why}"))?;
    watch(&machine, &run, window, vi, || {
        // From here a terminal that closes ends the window, and not the process before it has
        // kept the draft.
        let (_mode, terminal, _warn) = TerminalState::probe_from_env();
        boot::face_process_signals(&terminal);
        watching()
    })
}

/// The screen of a window that has no folder of its own.
#[cfg(unix)]
fn watching() -> Result<tui::Screen, String> {
    tui::enter(&app::EXARCH.own(ral_core::path::XdgKind::Cache)?)
}

/// Show `window`, on `run`, until he leaves it or the run is over.
#[cfg(unix)]
fn watch(
    machine: &window::attach::Machine,
    run: &str,
    window: window::Window,
    vi: bool,
    screen: impl FnOnce() -> Result<tui::Screen, String>,
) -> Result<(), String> {
    use tui::Left;
    let dial = || machine.dial(run);
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let ctx = tui::CommandCtx {
        bureau: None,
        cwd: &cwd,
        dial: &dial,
        runs: &|| {
            Err(
                "this window has an exarchate: /quit ends it and keeps it in the list, /detach \
                 leaves it alive; then `exarch` and /resume"
                    .into(),
            )
        },
    };
    let again = machine.typed(&format!("attach {run}"));
    match tui::run(screen, window, &ctx, vi, None) {
        Ok(Left::Over) => ral_core::outln!("{run} is over."),
        Ok(Left::Quit) => ral_core::outln!(
            "{run} was told to end and has not said that it has: `{}` says whether it lives.",
            machine.typed("runs")
        ),
        Ok(Left::Detached) => ral_core::outln!("You have left {run}. To come back: {again}"),
        Err(why) => {
            return Err(format!(
                "{why}\nWhether {run} lives, `{}` says. To come back: {again}",
                machine.typed("runs")
            ));
        }
    }
    Ok(())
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

/// A run's host, and the posts that were staged as it began.
type Begun = (Host, Vec<(AgentId, PostId)>);

/// What a claimed run is resumed from.
type ToResume = (
    recover::ValidatedTree,
    recover::Admitted,
    recover::ResumeOptions,
);

type RunOf = (Option<app::Unbegun>, OwnDir, app::RunLock, Option<ToResume>);

/// The run that `resume` opens again, or a new one of the project at `cwd`.
fn run_of(resume: Option<Resume>, cwd: &Path) -> Result<RunOf, String> {
    if let Some(Resume {
        app: _,
        run,
        lock,
        tree,
        admitted,
        options,
    }) = resume
    {
        return Ok((None, run, lock, Some((tree, admitted, options))));
    }
    let (run, lock) = app::EXARCH.new_run(cwd)?;
    Ok((app::Unbegun::of(cwd, &run), run, lock, None))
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
    /// What the process's signals stop, until the run hears them.
    stop: (SessionScope, AmbientForward),
}

/// A frontend that is ready for the run's agents to begin.
enum Entered {
    Headless(headless::OutputFormat),
    Terminal {
        vi: bool,
        screen: tui::Screen,
        /// Without one, why no other window can come.
        #[cfg(unix)]
        socket: Result<window::socket::Socket, String>,
    },
    #[cfg(unix)]
    Served {
        stderr: tui::StderrRedirect,
        socket: window::socket::Socket,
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
        reach: impl Fn(&Scope) -> Result<agent::LaunchEngine, String> + Sync,
    ) -> Result<Option<Taken>, String> {
        let Some((tree, admitted, options)) = resumed else {
            let reaching =
                (self.info.at).map(|name| format!("Reaching the place '{name}' for your message…"));
            let start = |provider, stage, stop: &Scope| {
                let (grants, engine) = (RecordedGrants::default(), reach(stop)?);
                unstopped(stop)?;
                let system = system.clone();
                Host::start(self.config(), system, engine, provider, grants, stage)
                    .map_err(|e| e.to_string())
            };
            return self.first(stage, reaching.as_deref(), start, |entered, begun| {
                self.stay(entered, begun)
            });
        };
        let choice = self.opened.choice.as_ref().ok();
        let named = (choice.map(|choice| self.build(choice, &self.opened.tuning))).transpose()?;
        let (engine, entered) = (reach(&self.stop.0)?, self.enter(None)?);
        let resumed = Host::resume(
            self.config(),
            system,
            engine,
            named.as_ref(),
            tree,
            admitted,
            &options,
        )
        .map_err(|e| self.uninitialized(e))?;
        if let Some(provider) = named {
            self.remember(&provider);
        }
        self.stay(entered, resumed).map(|()| None)
    }

    fn uninitialized(&self, why: impl std::fmt::Display) -> String {
        format!("run initialization of {}: {why}", self.run)
    }

    /// Attend the run until it is over.
    fn stay(&self, entered: Entered, (host, staged): Begun) -> Result<(), String> {
        let result = self.attend(entered, &host, &staged);
        let port = host.port();
        let failures = host.end();
        self.report_and_combine(result, &port, &failures)
    }

    fn build(&self, choice: &Choice, tuning: &Tuning) -> Result<Arc<Provider>, String> {
        let (cap, admit) = (self.c.max_tokens, provider::unrecorded());
        self.opened.bureau.build(choice, tuning, cap, &admit)
    }

    /// `start` a new run with its model and its first words, and `stay` until it is over. A
    /// terminal has a window from the first: there he says what is lacking, has his words back
    /// where the run does not begin, and may leave instead or take up another. `reaching` is said
    /// there of a wait.
    fn first<T: Send>(
        &self,
        stage: Option<Stage>,
        reaching: Option<&str>,
        start: impl Fn(Arc<Provider>, Option<Stage>, &Scope) -> Result<T, String> + Sync,
        stay: impl FnOnce(Entered, T) -> Result<(), String>,
    ) -> Result<Option<Taken>, String> {
        let begin = |choice: &Choice, tuning: &Tuning, stage, stop: &Scope| {
            let provider = self.build(choice, tuning)?;
            unstopped(stop)?;
            let begun = start(Arc::clone(&provider), stage, stop)?;
            self.remember(&provider);
            Ok(begun)
        };
        let Frontend::Terminal { vi } = self.mode else {
            let choice = (self.opened.choice.as_ref()).map_err(|why| {
                unchosen(why.as_deref().unwrap_or("no model is chosen"), self.mode)
            })?;
            let entered = self.enter(None)?;
            let begun = begin(choice, &self.opened.tuning, stage, &self.stop.0)?;
            return stay(entered, begun).map(|()| None);
        };
        let window = window::Window::before(about(&self.info, BTreeMap::new()))
            .map_err(|why| format!("the window cannot open: {why}"))?;
        let ctx = tui::CommandCtx {
            bureau: Some(&self.opened.bureau),
            cwd: self.info.cwd,
            dial: &|| Err(io::Error::other("the run has not begun")),
            runs: &|| self.others(),
        };
        // With a log there is a run, though it failed: its words are not to be sent again.
        let begin = |choice: &Choice, tuning: &Tuning, text, stop: &Scope| {
            let begun = begin(choice, tuning, Some(Stage::Prompt(text)), stop);
            let logged = !matches!(self.run.try_stat(record::RECORD), Ok(None));
            if begun.is_err() && !logged {
                return begun.map(Ok);
            }
            Ok(begun)
        };
        let went = tui::before(
            tui::enter(self.run)?,
            window,
            (&ctx, vi),
            tui::Before::new(self.opened.choice.clone(), self.opened.tuning.clone()),
            stage.map(|stage| stage.seed().1.to_owned()),
            (reaching, begin),
            |name| self.take(name),
        )?;
        match went {
            tui::Went::Left => Ok(None),
            tui::Went::Taken(another) => Ok(Some(another)),
            tui::Went::Begun(screen, Ok(begun)) => {
                stay(self.enter(Some(screen))?, begun).map(|()| None)
            }
            tui::Went::Begun(screen, Err(why)) => {
                screen.keep();
                Err(self.uninitialized(why))
            }
        }
    }

    /// What `/resume` lists: those of this folder that a terminal began.
    fn others(&self) -> Result<Vec<runs::Entry>, String> {
        if self.c.vm || self.c.chat {
            return Err(
                "this window is for a machine or a chat, and no earlier exarchate goes on there: \
                 open a plain `exarch` for /resume"
                    .into(),
            );
        }
        let Some(project) = app::EXARCH.existing_project(self.info.cwd.as_path())? else {
            return Ok(Vec::new());
        };
        let mut others = runs::list(&project, self.info.at)?;
        others.retain(|entry| entry.folders.is_none());
        Ok(others)
    }

    /// Take up the exarchate `name` of this folder: a window on it if it lives, or else its log.
    fn take(&self, name: &str) -> Result<Taken, String> {
        #[cfg(unix)]
        if let Some(window) = window::attach::living(name)? {
            return Ok(Taken::Window(name.into(), Box::new(window)));
        }
        let own = keeps_model(self.c)?;
        let project = app::EXARCH
            .existing_project(self.info.cwd.as_path())?
            .ok_or("it is gone")?;
        let options = resume_options(self.mode, None);
        let resume = runs::claim(app::EXARCH, project.dir(name)?, options, self.info.at)?;
        if own {
            resume.runnable(&self.opened.bureau)?;
        }
        Ok(Taken::Resume(Box::new(resume)))
    }

    /// Ready the frontend, on `screen` where there is one already.
    fn enter(&self, screen: Option<tui::Screen>) -> Result<Entered, String> {
        let run = self.run;
        #[cfg(unix)]
        let socket = || {
            window::socket::Socket::bind(&run_name(run))
                .map_err(|why| format!("no window can attach to this run: {why}"))
        };
        Ok(match self.mode {
            Frontend::Headless(format) => Entered::Headless(format),
            Frontend::Terminal { vi } => Entered::Terminal {
                vi,
                screen: screen.map_or_else(|| tui::enter(run), Ok)?,
                #[cfg(unix)]
                socket: socket(),
            },
            #[cfg(unix)]
            Frontend::Served => Entered::Served {
                stderr: tui::stderr_to(run)
                    .map_err(|e| format!("could not redirect stderr for {run}: {e}"))?,
                socket: socket()?,
            },
        })
    }

    /// Save the model that the run began on, for the next launch here.
    fn remember(&self, provider: &Provider) {
        if let Ok(project) = app::EXARCH.project(self.info.cwd.as_path()) {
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
                let selected = host.port().selected(root);
                headless::Headless::new(root, &mut out, &mut err).run(
                    &host.port(),
                    host.feed(),
                    info,
                    selected.as_ref(),
                    run,
                    seed,
                    format,
                )
            }
            Entered::Terminal {
                vi,
                screen,
                #[cfg(unix)]
                socket,
            } => {
                #[cfg(unix)]
                let warning = socket.as_ref().err().cloned();
                #[cfg(not(unix))]
                let warning = None;
                let hub = hub(host, info, bureau);
                hub.host(host.feed(), |dial| {
                    let ctx = tui::CommandCtx {
                        bureau: Some(bureau),
                        cwd: info.cwd,
                        dial,
                        runs: &|| {
                            Err(
                                "this window has an exarchate: /quit ends it and keeps it in the \
                                 list; then `exarch` and /resume"
                                    .into(),
                            )
                        },
                    };
                    let shown = || {
                        let window = window::Window::open(dial)
                            .map_err(|why| format!("the window cannot open: {why}"))?;
                        tui::run(|| Ok(screen), window, &ctx, vi, warning).map(drop)
                    };
                    #[cfg(unix)]
                    if let Ok(socket) = &socket {
                        return hub.open_to(socket, shown);
                    }
                    shown()
                })
            }
            #[cfg(unix)]
            Entered::Served { mut stderr, socket } => {
                let folder = ral_core::path::file_name(info.cwd.as_path());
                let name = failure::one_line(&folder.map_or_default(ral_core::path::shown));
                let hub = hub(host, info, bureau);
                hub.host(host.feed(), |_| {
                    hub.open_to(&socket, || {
                        (stderr.keep())
                            .and_then(|()| {
                                window::start::ready(&format!("{name} {}", run_name(run)))
                            })
                            .map_err(|why| {
                                format!("nobody heard that the run had started: {why}")
                            })?;
                        hub.wait_over();
                        Ok(())
                    })
                })
            }
        }
    }

    /// The launch's configuration under the parsed command line.
    fn config(&self) -> agent::LaunchConfig {
        let (c, headless) = (self.c, self.mode.is_headless());
        agent::LaunchConfig {
            run_dir: self.run.clone(),
            returns: headless,
            admission: agent::Admission::Free,
            helper_idle: c.helper_idle,
            max_tokens: c.max_tokens,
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

    fn report_and_combine(
        &self,
        result: Result<(), String>,
        port: &port::Port,
        failures: &[String],
    ) -> Result<(), String> {
        if let Frontend::Terminal { .. } = self.mode {
            tui::report(self.run, port.usage());
        }
        combine_failures(result, failures)
    }
}

/// The accounts and the model that the launch opens on, and the roles minted on its bureau. A run
/// that is `resumed` keeps its own model unless `c` names one.
fn prepare_provider(
    c: &cli::Launch,
    cwd: &CwdPath,
    holdings: &Holdings,
    resumed: bool,
) -> Result<Opened, String> {
    let own = resumed && keeps_model(c)?;
    let available = holdings.store.lock_ignore_poison().available();
    let state = app::EXARCH.existing_project(cwd.as_path())?;
    let saved = state.as_ref().and_then(provider::state::load);
    let tuning = Tuning::at(c.effort.as_deref())?;
    let admit = provider::unrecorded();
    let listing =
        |account: &provider::Account, ask: Ask<'_>| holdings.catalog.listing(account, ask, &admit);
    let opening = if own {
        Opening::Choose(None)
    } else {
        opening(
            c.provider.as_deref(),
            c.model.as_deref(),
            c.via.as_ref(),
            saved.as_ref(),
            &available,
            listing,
        )?
    };
    let roles =
        provider::roles::bindings(&c.role, &c.role_provider, &c.role_via, &available, listing)?;
    let bureau = Arc::new(Bureau::Live(holdings.clone()));
    let roles = provider::roles::Roles::mint(roles, &bureau, &tuning, c.max_tokens)?;
    let choice = match opening {
        Opening::Named(choice) => {
            // A wrong name ends the launch before anything is made.
            let _ = bureau.build(&choice, &tuning, c.max_tokens, &admit)?;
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

/// Whether an exarchate that `c` resumes keeps its own model.
fn keeps_model(c: &cli::Launch) -> Result<bool, String> {
    let own = c.model.is_none();
    if own && (c.provider.is_some() || c.effort.is_some() || c.max_tokens.is_some()) {
        return Err(
            "a resumed exarchate keeps its own model, with its account, effort and output limit: \
             to change one of them, pass --model NAME too"
                .into(),
        );
    }
    Ok(own)
}

fn unstopped(stop: &Scope) -> Result<(), String> {
    stop.poll().map_err(|_| "stopped".into())
}

/// The accounts there are. It takes the providers' keys out of the environment, so it comes once,
/// and before any link is started.
fn holdings() -> Result<Holdings, String> {
    let store = wallet::Wallet::of(app::EXARCH, config::CONFIG_FILE, config::LABEL)
        .map_err(|error| error.to_string())?
        .prepare()?;
    Ok(Holdings::new(store, app::EXARCH))
}

/// What a launch without a window to choose a model in is told.
fn unchosen(why: &str, mode: Frontend) -> String {
    let whom = if mode.is_headless() {
        "for a headless run"
    } else {
        "to `exarch start`, which has no screen to pick one on"
    };
    format!(
        "{why}: pass --model NAME {whom}. Its provider needs an API key in the environment (e.g. \
         ANTHROPIC_API_KEY), one stored with /providers, or a plan signed in to with `exarch login`"
    )
}

/// What the window's opening card says of the launch.
fn session_info<'a>(
    c: &'a cli::Launch,
    cwd: &'a ral_core::path::CwdPath,
    at: Option<&'a str>,
    system: &str,
    restrict_files: &'a [std::path::PathBuf],
) -> SessionInfo<'a> {
    SessionInfo {
        system_size: system.len(),
        system_files: &c.system_files,
        profile: &c.profile,
        extend: c.extend.as_deref(),
        restrict_files,
        cwd,
        at,
    }
}

fn about(info: &SessionInfo<'_>, resumed: BTreeMap<AgentId, Resumed>) -> window::words::About {
    window::words::About {
        folder: ral_core::path::shown(info.cwd),
        card: card::session::session_card(info),
        resumed,
    }
}

/// What serves the windows of `host`'s run.
fn hub(host: &Host, info: &SessionInfo<'_>, bureau: &Arc<Bureau>) -> Arc<window::serve::Hub> {
    let about = about(info, host.resumed().clone());
    let project = (app::EXARCH.project(info.cwd.as_path())).map_err(|error| error.to_string());
    let save = window::serve::saving_in(project);
    let hub = window::serve::Hub::new(host.port(), Arc::clone(bureau), about, save);
    Arc::new(hub)
}

/// Run with every engine at the place `name`. The run, its log and its keys stay here.
#[cfg(unix)]
fn run_at(
    c: &cli::Launch,
    mode: Frontend,
    cwd: &CwdPath,
    holdings: &Holdings,
    stage: Option<Stage>,
    resume: Option<Resume>,
    name: &str,
) -> Result<Option<Taken>, String> {
    let profile = policy::parse_profile(&c.profile).map_err(|e| e.plain())?;
    let ceiling = policy::profile_grant(profile).map_err(|e| e.plain())?;
    let search = net_policy::for_profile(profile)?.search;
    let place = config::place(name)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    let opened = prepare_provider(c, cwd, holdings, resume.is_some())?;
    let system = prompt::assemble_far(&c.system_files, !mode.is_headless(), c.edit)?;
    let (_unbegun, run, _lock, mut resumed) = run_of(resume, cwd.as_path())?;
    let stop = signals::stop();
    if let Some((tree, _, options)) = &mut resumed {
        let engines = tree.replay.engines();
        let unsaid = place::retire(name, place.clone(), run.clone(), engines, &stop.0)
            .map_err(|e| format!("cannot resume {run}, whose shells were at '{name}': {e}"))?;
        let place = name.to_owned();
        options.shells = match unsaid {
            None => recover::Shells::Ended { place },
            Some(why) => recover::Shells::Unsaid {
                place,
                why: why.to_string(),
            },
        };
        // The window shows it from the log.
        if mode.is_headless()
            && let Some(warning) = options.shells.warning()
        {
            ral_core::errln!("exarch: {warning}");
        }
    }
    let launching = Launching {
        info: session_info(c, cwd, Some(name), &system, &[]),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search,
        stop,
    };
    let reach = |stop: &Scope| {
        place::launch(name, place.clone(), run.clone(), ceiling.clone(), stop).map_err(|e| {
            match stop.poll() {
                Ok(()) => e.to_string(),
                Err(_) => format!("the wait for the place '{name}' was stopped"),
            }
        })
    };
    launching.host(stage, resumed, system, reach)
}

#[cfg(feature = "vm")]
fn run_vm(c: &cli::Launch, mode: Frontend, stage: Option<Stage>) -> Result<(), String> {
    let shown: vm_manager::Spelling = |path| ral_core::path::shown(path);
    let profile = policy::parse_profile(&c.profile).map_err(|e| e.plain())?;
    let flavor = vm_manager::RootfsFlavor::Dev;
    // First, so a host that cannot run a machine refuses before anything is set up.
    vm::available(app::EXARCH, flavor)?;
    let launch_cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let folders = opening_shares(&c.folders, launch_cwd.as_path(), profile)?;
    let ceiling = policy::profile_grant(profile).map_err(|e| e.plain())?;
    let net_policy = net_policy::for_profile(profile)?;
    let opened = prepare_provider(c, &launch_cwd, &holdings()?, false)?;
    let disk_warn_bytes = config::disk_warn_bytes()?;
    // Last of the checks: detection may inflate and hash the boot media.
    let hypervisor = vm_manager::detect(vm::boot_media(app::EXARCH, flavor)?)
        .map_err(|e| e.worded(shown).to_string())?;
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    boot::face_process_signals(&terminal);
    // `--vm` conflicts with `--resume`, so the run is a new one.
    let (_unbegun, run, _lock, _) = run_of(None, launch_cwd.as_path())?;
    let host_folders: Vec<std::path::PathBuf> =
        folders.values().map(|share| share.folder.clone()).collect();
    let system = prompt::assemble_guest(
        &c.system_files,
        &host_folders,
        !mode.is_headless(),
        c.edit,
        profile,
    )?;
    let launching = Launching {
        info: session_info(c, &launch_cwd, None, &system, &[]),
        c,
        mode,
        run: &run,
        opened,
        disk_warn_bytes,
        search: net_policy.search,
        stop: signals::stop(),
    };
    let start = |provider, stage, stop: &Scope| {
        let booted = vm::boot(app::EXARCH, &*hypervisor, net_policy.clone())?;
        // Nothing stops a boot, so it is asked once that is over.
        unstopped(stop)?;
        let (config, system, ceiling) = (launching.config(), system.clone(), ceiling.clone());
        vm::Guest::start(booted, config, system, ceiling, provider, &folders, stage)
    };
    launching.first(
        stage,
        Some("Starting the machine for your message…"),
        start,
        |entered, (guest, staged)| {
            let result = launching.attend(entered, guest.host(), &staged);
            let port = guest.host().port();
            let failures = guest.end().err();
            launching.report_and_combine(result, &port, failures.as_slice())
        },
    )?;
    Ok(())
}

/// The folders a `--vm` launch opens with: each of `chosen`, else the launch directory, as
/// [`vm::opening_folders`] admits them, read-only wherever `profile` confines writes.
///
/// # Errors
/// [`vm::opening_folders`]'s.
#[cfg(feature = "vm")]
fn opening_shares(
    chosen: &[(std::path::PathBuf, bool)],
    launch_cwd: &std::path::Path,
    profile: policy::Profile,
) -> Result<std::collections::BTreeMap<vm_manager::FolderName, vm_manager::Share>, String> {
    let chosen: Vec<_> = if chosen.is_empty() {
        vec![(launch_cwd, false)]
    } else {
        (chosen.iter())
            .map(|(path, read_only)| (path.as_path(), *read_only))
            .collect()
    };
    Ok(
        vm::opening_folders(chosen, vm::Folder::admit, profile.confines_writes())?
            .into_iter()
            .map(|(name, folder, read_only)| {
                let share = vm_manager::Share {
                    folder: folder.root().as_path().to_path_buf(),
                    read_only,
                };
                (name, share)
            })
            .collect(),
    )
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
    use super::{Frontend, Host, Launching, Opened, session_info};
    use crate::agent::LaunchEngine;
    use crate::app::{self, Scratch};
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
            .current_dir(home.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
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
        let found = |args: &[&str]| {
            let scratch = Arc::new(Scratch::for_test(app::EXARCH, "launch-config").unwrap());
            let c = crate::cli::Cli::try_parse_from(
                std::iter::once("exarch").chain(args.iter().copied()),
            )
            .unwrap();
            let cwd = ral_core::test_helper::process_cwd();
            let cfg = Launching {
                c: &c.launch,
                mode: Frontend::of(&c),
                run: &scratch.test_sibling("run").unwrap(),
                info: session_info(&c.launch, &cwd, None, "", &[]),
                opened: Opened {
                    bureau: Arc::new(Bureau::scripted([])),
                    choice: Err(None),
                    tuning: Tuning::default(),
                    roles: Roles::default(),
                },
                disk_warn_bytes: None,
                search: false,
                stop: crate::signals::stop(),
            }
            .config();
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
                    .map(|(name, share)| (name.as_str().to_owned(), share.read_only))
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
