//! What a window gets exarchates by: the command line that it was opened with.

use crate::provider::{self, Bureau, Choice, Holdings, Tuning};
use crate::window::{Window, attach, found, words::About};
use crate::{Frontend, app, card, cli, runs};
use clap::ArgMatches;
use ral_core::own::OwnDir;
use ral_core::path::CwdPath;
use ral_core::sync::LockExt as _;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

/// What a window that has no model says of everything that needs an agent.
pub(crate) const NO_MODEL: &str = "There is no agent without a model: /model picks one, /login \
                                   signs in to a plan, /providers takes a key";

pub(crate) struct Founder {
    pub(crate) matches: ArgMatches,
    pub(crate) launch: cli::Launch,
    pub(crate) cwd: CwdPath,
    pub(crate) holdings: Holdings,
    pub(crate) bureau: Arc<Bureau>,
    /// What a picker opens on.
    pub(crate) tuning: Tuning,
}

/// What is to be shown next.
pub(crate) enum Wanted {
    /// An exarchate to be founded by these flags.
    Flags(Vec<OsString>),
    Window(Box<Window>),
}

impl Founder {
    /// A new one on `choice` if that can be had now, or else a window to pick another in; an error
    /// is why there is no choice, where that is news.
    pub(crate) fn anew(&self, choice: Result<Choice, Option<String>>) -> Result<Wanted, String> {
        let why = match choice.and_then(|choice| self.flags_on(&choice).map_err(Some)) {
            Ok(flags) => return Ok(Wanted::Flags(flags)),
            Err(why) => why.unwrap_or_else(|| "no model is chosen".into()),
        };
        let why = card::Span::plain(format!("{why}. {NO_MODEL}"));
        let model = card::Field {
            label: "model".into(),
            value: card::FieldVal::Inline(vec![why]),
        };
        let window = Window::before(About {
            folder: ral_core::path::shown(&self.cwd),
            run: String::new(),
            card: card::Card(vec![card::Mark::Fields { rows: vec![model] }]),
            resumed: BTreeMap::new(),
            alone: None,
        });
        let window = window.map_err(|why| format!("the window cannot open: {why}"))?;
        Ok(Wanted::Window(Box::new(window)))
    }

    fn flags_on(&self, choice: &Choice) -> Result<Vec<OsString>, String> {
        let (cap, admit) = (self.launch.on.max_tokens, provider::unrecorded());
        let _ = (self.bureau).build(choice, &self.tuning, cap, &admit)?;
        let mut flags = cli::again(&self.matches, &["file", "vi", "provider", "model", "via"]);
        flags.push(format!("--provider={}", choice.account.id.as_str()).into());
        flags.push(format!("--model={}", choice.model).into());
        let via = choice.via.as_ref();
        flags.extend(via.map(|via| format!("--via={}", via.tags().join(",")).into()));
        Ok(flags)
    }

    pub(crate) fn found(&self, flags: &[OsString]) -> Result<Window, String> {
        if self.launch.vm {
            ral_core::errln!("Starting the machine…");
        } else if let Some(place) = &self.launch.at {
            ral_core::errln!("Reaching the place '{place}'…");
        }
        found::opened(flags, &self.holdings.store.lock_ignore_poison())
    }

    /// The exarchate that `--resume` names, or the last used that is fit; attached to if it lives.
    pub(crate) fn resumed(&self, target: Option<&Path>) -> Result<Wanted, String> {
        let at = self.launch.at.as_deref();
        let run = if let Some(target) = target {
            app::ManagedRun::named(target)?.run
        } else if let Some(entry) = (self.others("")?.into_iter()).find(|entry| {
            if entry.lives {
                entry.unfit.is_none() && entry.words.is_some()
            } else {
                (self.folder(&entry.name)).is_ok_and(|run| !runs::passed_over(&run, at))
            }
        }) {
            self.folder(&entry.name)?
        } else {
            return Ok(Wanted::Flags(cli::again(&self.matches, &["file", "vi"])));
        };
        let name = crate::run_name(&run);
        let Some(window) = attach::living(&name)? else {
            return Ok(self.restored(&run, &["resume", "file", "vi"]));
        };
        let mut less = vec!["resume", "file", "vi"];
        // One that is not named was looked for at that place.
        less.extend(target.is_none().then_some("at"));
        let flags = cli::again(&self.matches, &less);
        if flags.is_empty() {
            return Ok(Wanted::Window(Box::new(window)));
        }
        Err(format!(
            "{name} lives, and stays as it was founded, whatever {} says: leave that out, or end \
             it first (`exarch attach {name}`, then /quit)",
            flags.join(" ".as_ref()).display(),
        ))
    }

    fn restored(&self, run: &OwnDir, less: &[&str]) -> Wanted {
        let mut resume = OsString::from("--resume=");
        resume.push(run.path());
        let mut flags = cli::again(&self.matches, less);
        flags.push(resume);
        Wanted::Flags(flags)
    }

    /// Those of this folder that a terminal began, but for `but`.
    pub(crate) fn others(&self, but: &str) -> Result<Vec<runs::Entry>, String> {
        if self.launch.vm || self.launch.chat {
            return Err(
                "this window is for a machine or a chat, and no earlier exarchate goes on there: \
                 open a plain `exarch` for /resume"
                    .into(),
            );
        }
        let Some(project) = app::EXARCH.existing_project(self.cwd.as_path())? else {
            return Ok(Vec::new());
        };
        let mut others = runs::list(&project, self.launch.at.as_deref())?;
        others.retain(|entry| entry.folders.is_none() && entry.name != but);
        Ok(others)
    }

    fn folder(&self, name: &str) -> Result<OwnDir, String> {
        let project = app::EXARCH.existing_project(self.cwd.as_path())?;
        Ok(project.ok_or("it is gone")?.dir(name)?)
    }

    /// The exarchate `name` of this folder: a window on it if it lives, or else its log.
    pub(crate) fn take(&self, name: &str) -> Result<Wanted, String> {
        if let Some(window) = attach::living(name)? {
            return Ok(Wanted::Window(Box::new(window)));
        }
        let served = Frontend::Served {
            detached: false,
            words_follow: false,
        };
        let options = crate::resume_options(served, None);
        let (run, at) = (self.folder(name)?, self.launch.at.as_deref());
        let claimed = runs::claim(app::EXARCH, run, options, at)?;
        claimed.runnable(&self.bureau)?;
        let model = cli::model_flags();
        let less = ["resume", "carry_on", "file", "vi"].into_iter();
        let less: Vec<&str> = less.chain(model.iter().map(String::as_str)).collect();
        Ok(self.restored(&claimed.run, &less))
    }
}
