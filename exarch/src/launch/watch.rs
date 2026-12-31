//! The windows on an exarchate: plain `exarch`, and `exarch attach`.

use super::prepare_provider;
use crate::account_store::AccountStore;
use crate::config::Run;
use crate::launcher::{Launcher, NextWindow};
use crate::provider::{PickByName, ProviderSource, ProviderStores};
use crate::record::AgentCommand;
use crate::record::{self, AgentId, UserMessage};
use crate::window::{
    self,
    attach::{Machine, dissolved, restored},
};
use crate::{app, boot, cli, exarchates, product, tui};
use clap::ArgMatches;
use ral_core::io::terminal::TerminalState;
use ral_core::process::until_a_signal;
use ral_core::syntax::quoted_any;
use std::io::{self, IsTerminal};
use std::sync::Arc;

/// Plain `exarch`: a window on an exarchate that it starts or takes up, and on each that he goes
/// to from there.
pub(super) fn windowed(
    matches: ArgMatches,
    mut launch: cli::Launch,
    vi: bool,
) -> Result<(), String> {
    let mut words = cli::load_seed(None, launch.file.take())?;
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let deadline = app::ExarchateLock::deadline();
    let dir = super::resumed_dir(&launch, &cwd, deadline)?;
    let folder = exarchates::works_in(dir.as_ref(), &cwd);
    let account_store = product::EXARCH_PRODUCT.accounts(Some(&folder), Some(&launch))?;
    let reread = || {
        let project = app::EXARCH.existing_project(folder.as_path());
        let now = product::EXARCH_PRODUCT.account_store_of(project, Run::Living);
        account_store.restate(now.stated());
    };
    let stores = ProviderStores::new(account_store.prepare()?, app::EXARCH);
    let opened = prepare_provider(
        app::EXARCH,
        &launch.on,
        folder.as_path(),
        &stores,
        dir.is_some(),
    )?;
    let launcher = Launcher {
        matches,
        launch,
        folder: folder.clone(),
        stores,
        provider_source: opened.provider_source,
        tuning: opened.tuning,
    };
    let mut next_window = match dir {
        Some(dir) => launcher.resumed(&dir, deadline)?,
        None => launcher.start_new(opened.provider)?,
    };
    if !io::stdout().is_terminal() {
        return Err("a window needs a terminal, and --prompt or --detach none".into());
    }
    // Until here a signal ends the process.
    let (_mode, terminal, _warn) = TerminalState::probe_from_env();
    let mut stop = boot::face_process_signals(&terminal).map_err(crate::signals::unheard)?;
    let (mut picked, mut unsent) = (None::<Box<PickByName>>, Vec::new());
    loop {
        // Whether this window started the exarchate, or only visits it.
        let (window, ours) = match next_window {
            NextWindow::Window(window) => (Ok(*window), false),
            NextWindow::Flags(flags) => (launcher.start(&flags, &stop), true),
        };
        let begin = |window: &mut window::Window, root| {
            if window.started() {
                // No flag says all of it.
                if let Some(pick) = picked.take() {
                    window.command(root, AgentCommand::Model(*pick));
                }
                // Never by the box, where they could be a command.
                if let Some(words) = words.take() {
                    window.post(root, words);
                }
            }
            std::mem::take(&mut unsent)
        };
        let (here, provider_source) = (Machine::Here(app::EXARCH), Ok(&*launcher.provider_source));
        let accounts = (&account_store, &reread as _, provider_source);
        let left = window.and_then(|window| {
            watch(
                &here,
                Some((&launcher, ours)),
                window,
                accounts,
                vi,
                tui::enter,
                begin,
            )
        });
        // What no window came to show; the words are in the history.
        for message in &unsent {
            tui::not_kept(&message.pictures);
        }
        // Before a picked model's provider is built, so that a Ctrl-C meanwhile is heard.
        stop = until_a_signal();
        match left? {
            tui::WindowExit::For(next) => (next_window, picked) = (next, None),
            tui::WindowExit::Picked(pick, text) => {
                next_window = launcher.start_new(launcher.picked(&pick).map_err(Some))?;
                (picked, unsent) = (Some(pick), vec![text]);
            }
            tui::WindowExit::Ended if words.is_some() => {
                return Err(
                    "the exarchate ended before what --file says could be said to it".into(),
                );
            }
            tui::WindowExit::Ended | tui::WindowExit::Quit | tui::WindowExit::Detached => {
                return Ok(());
            }
        }
    }
}

/// `exarch attach`: a window on an exarchate, until he leaves it or the exarchate is over.
pub(super) fn attach(at: Option<String>, wanted: Option<&str>, vi: bool) -> Result<(), String> {
    let machine = Machine::named(at)?;
    // First, since the accounts are those of the project that it lies in; this starts no thread.
    let name = machine.chosen(wanted)?;
    let product = &product::EXARCH_PRODUCT;
    let (account_store, provider_source) = match machine {
        // Before any thread; a keychain is asked only once a command needs it.
        Machine::Here(app) => {
            let project = app.project_of(&name);
            let account_store = product.account_store_of(project, Run::Starting);
            let live = |store| ProviderSource::Live(ProviderStores::new(store, app));
            let provider_source = account_store.swept().map(live);
            (account_store, provider_source)
        }
        Machine::At { .. } => (product.account_store(), Err(ELSEWHERE.into())),
    };
    let window = machine
        .open(&name)
        .map_err(|why| format!("could not attach to {name}: {why}"))?;
    let provider_source = provider_source.as_ref().map_err(String::as_str);
    let screen = || {
        // From here a terminal that closes ends the window, and not the process before it has
        // kept the draft.
        let (_mode, terminal, _warn) = TerminalState::probe_from_env();
        boot::face_process_signals(&terminal).map_err(crate::signals::unheard)?;
        tui::enter()
    };
    // One that is lost before anything is shown ends with that.
    let begin = |window: &mut window::Window, _| {
        window.heal(machine.redial(&name, Arc::new(|| {})));
        Vec::new()
    };
    let reread = || {
        if let Machine::Here(app) = &machine {
            let now = product.account_store_of(app.project_of(&name), Run::Living);
            account_store.restate(now.stated());
        }
    };
    let accounts = (&account_store, &reread as _, provider_source);
    watch(&machine, None, window, accounts, vi, screen, begin).map(drop)
}

/// What [`tui::CommandCtx`] says of the accounts.
type Accounts<'a> = (
    &'a AccountStore,
    &'a dyn Fn(),
    Result<&'a ProviderSource, &'a str>,
);

/// Show `window` until he leaves it or the exarchate is over, and say what becomes of that; for
/// the rest as [`tui::run`].
fn watch(
    machine: &window::attach::Machine,
    launcher: Option<(&Launcher, bool)>,
    window: window::Window,
    (account_store, reread, provider_source): Accounts<'_>,
    vi: bool,
    screen: impl FnOnce() -> Result<tui::TerminalGuard, String>,
    begin: impl FnOnce(&mut window::Window, AgentId) -> Vec<UserMessage>,
) -> Result<tui::WindowExit, String> {
    use tui::WindowExit;
    let ours = launcher.is_some_and(|(_, ours)| ours);
    let launcher = launcher.map(|(launcher, _)| launcher);
    let cwd = ral_core::host::cwd().ok_or("launch cwd: unavailable")?;
    let window::messages::ExarchateInfo {
        run: dir, alone, ..
    } = window.info().clone();
    let name = window::start::named(&dir);
    let started = window.started();
    let dial = || match &alone {
        Some(why) => Err(io::Error::other(why.clone())),
        None => machine.dial(&name),
    };
    let ctx = tui::CommandCtx {
        provider_source,
        account_store,
        reread,
        cwd: &cwd,
        dial: &dial,
        launcher,
    };
    let list = machine.typed("list");
    let again = machine.typed(&format!("attach {name}"));
    let (left, log) = tui::run(screen, window, &ctx, vi, begin).map_err(|why| {
        let ended = launcher.map_or_default(|launcher| {
            let flag = launcher.launch.location().flag();
            let dir = quoted_any(&dir);
            format!(". If it has ended: exarch{flag} --resume {dir}")
        });
        format!("{why}\nWhether {name} lives, `{list}` says. To come back: {again}{ended}")
    })?;
    match left {
        _ if !started => {}
        WindowExit::Ended => {
            if launcher.is_some() && log.said() {
                let at = ral_core::path::shown_at_home(&dir);
                ral_core::outln!("Record: {at}/{}\n{}", record::RECORD, log.spent());
            }
            ral_core::outln!("{}", dissolved(&dir, &log));
        }
        WindowExit::Quit => ral_core::outln!("{}", machine.unanswered(&name)),
        _ if ours && !log.said() || alone.is_some() => {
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

/// What `/login` and `/providers` say in a window on an exarchate of another machine.
const ELSEWHERE: &str = "keys and sign-ins are changed on the exarchate's own machine: type \
                         `exarch attach` there, and /login or /providers in that window";
