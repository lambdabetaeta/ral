//! Starts and resumes exarchates for a window, from its command line.

use crate::cli::Frontend;
use crate::host::Stage;
use crate::product::{EXARCH_PRODUCT, Product};
use crate::provider::{self, Choice, ProviderSource, ProviderStores, Tuning};
use crate::record::recover;
use crate::window::{Window, attach, messages::RunInfo, start};
use crate::{app, card, cli, runs};
use clap::ArgMatches;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use ral_core::sync::LockExt as _;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// A window without a model refuses actions that need an agent.
pub(crate) const NO_MODEL: &str = "There is no agent without a model: /model picks one, /login \
                                   signs in to a plan, /providers takes a key";

pub(crate) struct Launcher {
    pub(crate) matches: ArgMatches,
    pub(crate) launch: cli::Launch,
    pub(crate) cwd: CwdPath,
    pub(crate) stores: ProviderStores,
    pub(crate) provider_source: Arc<ProviderSource>,
    /// Initial tuning for the model picker.
    pub(crate) tuning: Tuning,
}

/// The window to show next, or the flags to start one with.
pub(crate) enum NextWindow {
    /// An exarchate to be started by these flags.
    Flags(Vec<OsString>),
    Window(Box<Window>),
}

impl Launcher {
    /// Start with `choice`, or show the model picker with the reason it is needed.
    pub(crate) fn start_new(
        &self,
        choice: Result<Choice, Option<String>>,
    ) -> Result<NextWindow, String> {
        let why = match choice.and_then(|choice| self.flags_on(&choice).map_err(Some)) {
            Ok(flags) => return Ok(NextWindow::Flags(flags)),
            Err(why) => why.unwrap_or_else(|| "no model is chosen".into()),
        };
        let wait = if self.matches.contains_id("file") {
            ". What --file says waits, and is said to the first agent there is"
        } else {
            ""
        };
        let why = card::Span::plain(format!("{why}. {NO_MODEL}{wait}"));
        let model = card::Field {
            label: "model".into(),
            value: card::FieldVal::inline(vec![why]),
        };
        let window = Window::before(RunInfo {
            folder: ral_core::path::shown(&self.cwd),
            run: String::new(),
            card: card::Card(vec![card::Mark::Fields { rows: vec![model] }]),
            resumed: BTreeMap::new(),
            alone: None,
        });
        let window = window.map_err(|why| format!("the window cannot open: {why}"))?;
        Ok(NextWindow::Window(Box::new(window)))
    }

    fn flags_on(&self, choice: &Choice) -> Result<Vec<OsString>, String> {
        let (cap, admit) = (self.launch.on.max_tokens, provider::unrecorded());
        let _ = (self.provider_source).build(choice, &self.tuning, cap, &admit)?;
        let mut flags = cli::again(&self.matches, &["file", "vi", "provider", "model", "via"]);
        flags.push(format!("--provider={}", choice.account.id.as_str()).into());
        flags.push(format!("--model={}", choice.model).into());
        let via = choice.via.as_ref();
        flags.extend(via.map(|via| format!("--via={}", via.tags().join(",")).into()));
        Ok(flags)
    }

    pub(crate) fn start(&self, flags: &[OsString]) -> Result<Window, String> {
        if self.launch.vm {
            ral_core::errln!("Starting the machine…");
        } else if let Some(place) = &self.launch.at {
            ral_core::errln!("Reaching the place '{place}'…");
        }
        start::opened(flags, &self.stores.store.lock_ignore_poison())
    }

    /// The exarchate that `--resume` names, or the last used that is fit; attached to if it lives.
    pub(crate) fn resumed(
        &self,
        target: Option<&Path>,
        deadline: Instant,
    ) -> Result<NextWindow, String> {
        let location = self.launch.location();
        let (_, run) = runs::chosen(self.cwd.as_path(), target, false, &location, deadline)?;
        let name = crate::run_name(&run);
        let Some(window) = attach::living(app::EXARCH, &name)? else {
            runs::released(&run, deadline)?;
            return Ok(self.restored(&run, &["resume", "file", "vi"]));
        };
        let mut less = vec!["resume", "ask", "file", "vi"];
        // Its agents work there.
        if recover::launch_header(&run).is_ok_and(|head| head.location == location) {
            less.extend(["at", "vm", "chat"]);
        }
        let flags = cli::again(&self.matches, &less);
        if flags.is_empty() {
            return Ok(NextWindow::Window(Box::new(window)));
        }
        Err(format!(
            "{name} lives, and keeps the settings it started with, whatever {} says: leave that out, or end \
             it first (`exarch dissolve {name}`)",
            flags.join(" ".as_ref()).display(),
        ))
    }

    fn restored(&self, run: &OwnDir, less: &[&str]) -> NextWindow {
        let mut resume = OsString::from("--resume=");
        resume.push(run.path());
        let mut flags = cli::again(&self.matches, less);
        flags.push(resume);
        NextWindow::Flags(flags)
    }

    /// Those of this folder that a terminal began, but for `but`.
    pub(crate) fn others(&self, but: &str) -> Result<Vec<runs::RunSummary>, String> {
        let project = app::EXARCH.existing_project(self.cwd.as_path())?;
        let location = self.launch.location();
        let mut others = runs::list(app::EXARCH, project.as_slice(), false, Some(&location))?;
        others.retain(|entry| entry.folders.is_none() && entry.name != but);
        Ok(others)
    }

    fn folder(&self, name: &str) -> Result<OwnDir, String> {
        let project = app::EXARCH.existing_project(self.cwd.as_path())?;
        Ok(project.ok_or("it is gone")?.dir(name)?)
    }

    /// The exarchate `name` of this folder: a window on it if it lives, or else its log.
    pub(crate) fn take(&self, name: &str) -> Result<NextWindow, String> {
        if let Some(window) = attach::living(app::EXARCH, name)? {
            return Ok(NextWindow::Window(Box::new(window)));
        }
        let served = Frontend::Served {
            detached: false,
            words_follow: false,
        };
        let options = resume_options(&EXARCH_PRODUCT, served, None);
        let (run, location) = (self.folder(name)?, self.launch.location());
        let deadline = app::RunLock::deadline();
        let claimed = runs::claim(app::EXARCH, run, options, &location, deadline)?;
        claimed.runnable(&self.provider_source)?;
        let _ = claimed.sandbox()?;
        let model = cli::model_flags();
        let mut less = vec!["resume", "carry_on", "file", "vi"];
        less.extend(["base", "extend", "restrict", "folders"]);
        less.extend(model.iter().map(String::as_str));
        Ok(self.restored(&claimed.run, &less))
    }
}

/// The apps do not show that work is booked.
pub(crate) fn resumes_on_reset(product: &Product, mode: Frontend) -> bool {
    !mode.is_headless() && !product.shells.is_app()
}

pub(crate) fn resume_options(
    product: &Product,
    mode: Frontend,
    stage: Option<&Stage>,
) -> recover::ResumeOptions {
    recover::ResumeOptions {
        now: app::now_unix_ms(),
        headless: mode.is_headless(),
        seed: stage.map(|s| {
            let (kind, text) = s.seed();
            (kind, text.to_owned())
        }),
        resume_on_reset: resumes_on_reset(product, mode),
        shells: recover::OldShellStatus::Here,
    }
}
