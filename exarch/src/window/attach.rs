//! Windows on runs that live in processes of their own: on this machine over their sockets, at a
//! place over a link that ends in `exarch window` there.

use super::found::named;
use super::socket::Half;
use super::words::Greeting;
use super::{Ends, News, Opening, Window, begin, greeted, socket};
use crate::app::{App, EXARCH, ManagedRun, parse_run_name};
use crate::failure::one_line;
use crate::place::{Link, Place, carry};
use crate::provider::credential::CredentialStore;
use crate::record::{Setting, recover};
use crate::{clock, config};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What ends the list of runs that `exarch window` writes.
const END: &str = ".";
/// How long `exarch dissolve` waits for the end.
const ENDING: Duration = Duration::from_secs(30);

/// `exarch window`: carry a window's bytes to `run`'s socket and back, or list what runs here.
pub(crate) fn window(run: Option<&str>) -> Result<(), String> {
    let Some(run) = run else {
        let runs = socket::survey(EXARCH).map_err(|why| why.to_string())?;
        for (run, greeting) in runs {
            ral_core::outln!("{run} {}", greeting.unwrap_or_default());
        }
        ral_core::outln!("{END}");
        return Ok(());
    };
    let down = Arc::new(socket::reach(EXARCH, run).map_err(|why| why.to_string())?);
    let up = Arc::clone(&down);
    let _upward = thread::spawn(move || {
        carry(io::stdin(), &*up);
        let _ = up.shutdown(Shutdown::Write);
    });
    carry(&*down, io::stdout());
    Ok(())
}

/// Where runs live.
pub(crate) enum Machine {
    Here,
    At { name: String, place: Place },
}

/// A run that lives, and what it says of itself, or why that is not known.
struct Living {
    run: String,
    greeting: Result<Greeting, String>,
}

/// `words` for the exarch at `place`, over a link of their own.
fn linked(place: &Place, words: &[&str]) -> io::Result<Half> {
    let (near, link) = Link::open(&place.run, words)?;
    Ok(Half::new(near, Some(link)))
}

fn ends(half: Half) -> Ends {
    (Box::new(half.clone()), Box::new(half))
}

/// A stream to `run` of `app`, which lives on this machine.
fn near(app: App, run: &str) -> io::Result<Ends> {
    Ok(ends(Half::new(socket::reach(app, run)?, None)))
}

impl Machine {
    pub(crate) fn named(at: Option<String>) -> Result<Self, String> {
        let Some(name) = at else {
            return Ok(Self::Here);
        };
        let place = config::place(&name)?;
        // An ssh client told to send them would send the providers' keys.
        crate::house::HOUSE.wallet()?.swept()?;
        Ok(Self::At { name, place })
    }

    pub(crate) fn dial(&self, run: &str) -> io::Result<Ends> {
        match self {
            Self::Here => near(EXARCH, run),
            Self::At { place, .. } => linked(place, &["window", run]).map(ends),
        }
    }

    fn runs(&self) -> Result<Vec<Living>, String> {
        let runs = match self {
            Self::Here => socket::survey(EXARCH).map_err(|why| why.to_string())?,
            Self::At { name, place } => {
                listed(place).map_err(|why| format!("the place '{name}': {why}"))?
            }
        };
        let living = |(run, greeting): (String, Option<String>)| Living {
            run,
            greeting: greeting
                .ok_or_else(|| "it does not answer".into())
                .and_then(|line| greeted(line.into_bytes()).map_err(|why| why.to_string())),
        };
        Ok(runs.into_iter().map(living).collect())
    }

    /// The one run that `wanted` means, or the only one there is.
    pub(crate) fn chosen(&self, wanted: Option<&str>) -> Result<String, String> {
        if let Some(run) = wanted
            && parse_run_name(run).is_some()
        {
            return Ok(run.to_owned());
        }
        let mut runs = self.runs()?;
        let there = self.there();
        if runs.is_empty() {
            return Err(format!("no exarchate lives {there}"));
        }
        let list = |runs: &[Living]| {
            let lines: Vec<String> = runs.iter().map(Living::line).collect();
            lines.join("\n")
        };
        if let Some(wanted) = wanted {
            let all = list(&runs);
            runs.retain(|run| run.answers_to(wanted));
            if runs.is_empty() {
                return Err(format!(
                    "no exarchate {there} answers to {wanted:?}:\n{all}"
                ));
            }
        }
        if let [one] = &runs[..] {
            return Ok(one.run.clone());
        }
        Err(format!(
            "which of these? Give a folder's name, or the beginning of an exarchate's own:\n{}",
            list(&runs)
        ))
    }

    /// `command`, as it is typed for this machine.
    pub(crate) fn typed(&self, command: &str) -> String {
        match self {
            Self::Here => format!("exarch {command}"),
            Self::At { name, .. } => format!("exarch {command} --at {name}"),
        }
    }

    /// What is said of `run`, which was told to end and may live on.
    pub(crate) fn unanswered(&self, run: &str) -> String {
        let list = self.typed("list");
        format!(
            "{run} was told to end and has not said that it has: `{list}` says whether it lives."
        )
    }

    fn there(&self) -> String {
        match self {
            Self::Here => "here".into(),
            Self::At { name, .. } => format!("at '{name}'"),
        }
    }
}

/// What `open` makes of a stream to `run` of `app`, if it is to be reached here.
pub(crate) fn living<T>(
    app: App,
    run: &str,
    open: impl FnOnce(Ends) -> io::Result<T>,
) -> Result<Option<T>, String> {
    let Ok(stream) = socket::reach(app, run) else {
        return Ok(None);
    };
    // Its greeting has a limit in time, and a window's has none.
    (socket::greeting(stream))
        .and_then(|_| open(near(app, run)?))
        .map(Some)
        .or_else(|why| match socket::reach(app, run) {
            // It was just ending.
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(None),
            // It dissolved as this window came.
            _ if why.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            _ => Err(format!("{run} lives, but no window opens on it: {why}")),
        })
}

/// A window on what [`living`] reaches, once it has greeted.
pub(crate) fn window_on(ends: Ends) -> io::Result<Window> {
    Window::on(ends, || {})
}

/// A stream to the exarchate of the folder `run`, as its greeting names it: to the one that lives,
/// or else to it restored.
///
/// # Errors
/// `run` is no exarchate's folder, or this program cannot be started again.
pub fn reopen(
    run: &str,
    store: &Mutex<CredentialStore>,
    notify: impl Fn() + Clone + Send + 'static,
) -> Result<Opening, String> {
    let managed = ManagedRun::named(run.as_ref())?;
    let open = |ends| Opening::on(ends, notify.clone());
    if let Some(opening) = living(managed.app, &crate::run_name(&managed.run), open)? {
        return Ok(opening);
    }
    let mut flags = vec![OsString::from(format!("--resume={run}"))];
    if recover::head(&managed.run).is_ok_and(|head| head.setting == Setting::Machine) {
        flags.push("--vm".into());
    }
    begin(&flags, store, notify).map_err(|why| format!("could not reopen it: {why}"))
}

/// End the exarchate of `app` whose folder, or its name, is `run`, which lives here, as `/quit` in
/// a window of it does; what there is to say once it is over, or why it is not known to be.
///
/// # Errors
/// It does not live, or has not said that it ended.
pub fn dissolve(app: App, run: &str) -> Result<String, String> {
    let name = named(run);
    let mut window =
        living(app, &name, window_on)?.ok_or_else(|| socket::silent(&name).to_string())?;
    window.quit();
    let deadline = Instant::now() + ENDING;
    let mut said = String::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now());
        match left.and_then(|left| window.within(left)) {
            Some(News::Trouble(trouble)) => said = format!("{said}{trouble}\n"),
            Some(News::Over) => return Ok(said + &crate::dissolved(window.run(), window.seen())),
            None | Some(News::Lost(_)) => return Err(said + &Machine::Here.unanswered(&name)),
            Some(_) => {}
        }
    }
}

/// What `exarch window` lists at `place`.
fn listed(place: &Place) -> io::Result<Vec<(String, Option<String>)>> {
    let mut runs = Vec::new();
    for line in BufReader::new(linked(place, &["window"])?).lines() {
        let line = line?;
        if line == END {
            return Ok(runs);
        }
        let run = (line.split_once(' ')).filter(|(run, _)| parse_run_name(run).is_some());
        let Some((run, greeting)) = run else {
            let said = one_line(&line);
            return Err(io::Error::other(format!("it answers with {said:?}")));
        };
        let greeting = (!greeting.is_empty()).then(|| greeting.to_owned());
        runs.push((run.to_owned(), greeting));
    }
    Err(io::Error::other(
        "the link ended before the list of its runs did",
    ))
}

impl Living {
    /// Whether `wanted` is its folder, that one's name, or the beginning of its own.
    fn answers_to(&self, wanted: &str) -> bool {
        self.run.starts_with(wanted)
            || self.greeting.as_ref().is_ok_and(|greeting| {
                let folder = greeting.about.folder.as_str();
                folder == wanted || ral_core::path::basename(folder) == wanted
            })
    }

    /// Its line in a list: what another machine says may hold anything.
    fn line(&self) -> String {
        let said = match &self.greeting {
            Err(why) => why.clone(),
            Ok(Greeting {
                now,
                about,
                session,
                ..
            }) => {
                let doing = session.as_ref().map(|session| {
                    let since = clock::hms(now.saturating_sub(session.since) / 1000);
                    let state = if session.state.pending() {
                        "working"
                    } else {
                        "at rest"
                    };
                    format!("{}  {state} for {since}", session.model)
                });
                let doing = doing.as_deref().unwrap_or("no session");
                format!("{}  {doing}", about.folder)
            }
        };
        one_line(&format!("{}  {said}", self.run))
    }
}

/// `exarch list`.
pub(crate) fn list(at: Option<String>) -> Result<(), String> {
    let machine = Machine::named(at)?;
    let runs = machine.runs()?;
    if runs.is_empty() {
        ral_core::errln!("no exarchate lives {}", machine.there());
    }
    for run in &runs {
        ral_core::outln!("{}", run.line());
    }
    Ok(())
}
