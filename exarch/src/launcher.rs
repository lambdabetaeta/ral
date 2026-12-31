//! Starts and resumes exarchates for a window, from its command line.

use crate::cli::Frontend;
use crate::host::Stage;
use crate::product::{EXARCH_PRODUCT, Product};
use crate::provider::{
    self, ModelSelection, PickByName, Provider, ProviderSource, ProviderStores, Tuning,
};
use crate::record::recover;
use crate::window::{Window, attach, messages::ExarchateInfo, start};
use crate::{app, card, cli, exarchates};
use clap::ArgMatches;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use ral_core::process::Scope;
use ral_core::sync::LockExt as _;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Instant;

/// A window without a model refuses actions that need an agent.
pub(crate) const NO_MODEL: &str = "There is no agent without a model: /model picks one, /login \
                                   signs in to a plan, /providers takes a key";

pub(crate) struct Launcher {
    pub(crate) matches: ArgMatches,
    pub(crate) launch: cli::Launch,
    /// Where the exarchate works.
    pub(crate) folder: CwdPath,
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
    /// Start on `provider`'s model, or show the model picker with the reason it is needed.
    pub(crate) fn start_new(
        &self,
        provider: Result<Arc<Provider>, Option<String>>,
    ) -> Result<NextWindow, String> {
        let why = match provider {
            Ok(provider) => return Ok(NextWindow::Flags(self.flags_on(provider.selected()))),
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
        let window = Window::before(ExarchateInfo {
            folder: ral_core::path::shown(&self.folder),
            run: String::new(),
            card: card::Card(vec![card::Mark::Fields { rows: vec![model] }]),
            resumed: BTreeMap::new(),
            alone: None,
            told: Vec::new(),
        });
        let window = window.map_err(|why| format!("the window cannot open: {why}"))?;
        Ok(NextWindow::Window(Box::new(window)))
    }

    /// The provider of the model picked.
    pub(crate) fn picked(&self, pick: &PickByName) -> Result<Arc<Provider>, String> {
        let choice = self.provider_source.choice(pick)?;
        let (cap, admit) = (self.launch.on.max_tokens, provider::unrecorded());
        (self.provider_source).build(&choice, &self.tuning, cap, &admit)
    }

    fn flags_on(&self, on: &ModelSelection) -> Vec<OsString> {
        let mut flags = cli::again(&self.matches, &["file", "vi", "provider", "model", "via"]);
        flags.push(format!("--provider={}", on.account).into());
        flags.push(format!("--model={}", on.model).into());
        let via = on.via.as_ref();
        flags.extend(via.map(|via| format!("--via={}", via.tags().join(",")).into()));
        flags
    }

    pub(crate) fn start(&self, flags: &[OsString], stop: &Scope) -> Result<Window, String> {
        if self.launch.vm {
            ral_core::errln!("Starting the machine…");
        } else if let Some(place) = &self.launch.at {
            ral_core::errln!("Reaching the place '{place}'…");
        }
        start::opened(flags, &self.stores.store.lock_ignore_poison(), stop)
    }

    /// The exarchate of `dir`, which `--resume` means; attached to if it lives.
    pub(crate) fn resumed(&self, dir: &OwnDir, deadline: Instant) -> Result<NextWindow, String> {
        let name = crate::name_of(dir);
        let Some(window) = attach::living(app::EXARCH, &name)? else {
            exarchates::released(dir, deadline)?;
            return Ok(self.restored(dir, &["resume", "file", "vi"]));
        };
        let mut less = vec!["resume", "ask", "file", "vi"];
        // Its agents work there.
        if recover::launch_header(dir).is_ok_and(|head| head.location == self.launch.location()) {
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

    fn restored(&self, dir: &OwnDir, less: &[&str]) -> NextWindow {
        let mut flags = cli::again(&self.matches, less);
        flags.push(resume_flag(dir));
        NextWindow::Flags(flags)
    }

    /// Those of this folder that a terminal began, but for `but`.
    pub(crate) fn others(&self, but: &str) -> Result<Vec<exarchates::Summary>, String> {
        let Some(project) = app::EXARCH.existing_project(self.folder.as_path())? else {
            return Ok(Vec::new());
        };
        let location = self.launch.location();
        let mut others = exarchates::list(app::EXARCH, &project, false, Some(&location))?;
        others.retain(|entry| entry.folders.is_none() && entry.name != but);
        Ok(others)
    }

    fn folder(&self, name: &str) -> Result<OwnDir, String> {
        let project = app::EXARCH.existing_project(self.folder.as_path())?;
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
        let (dir, location) = (self.folder(name)?, self.launch.location());
        let deadline = app::ExarchateLock::deadline();
        let claimed = exarchates::claim(app::EXARCH, dir, options, &location, deadline)?;
        claimed.runnable(&self.provider_source)?;
        let _ = claimed.sandbox()?;
        let model = cli::model_flags();
        let mut less = vec!["resume", "carry_on", "file", "vi"];
        less.extend(["base", "extend", "restrict", "folders"]);
        less.extend(model.iter().map(String::as_str));
        Ok(self.restored(&claimed.dir, &less))
    }
}

pub(crate) fn resume_flag(dir: &OwnDir) -> OsString {
    let mut flag = OsString::from("--resume=");
    flag.push(dir.path());
    flag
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
