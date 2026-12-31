//! Windows on exarchates that live in processes of their own: on this machine over their sockets,
//! at a place over a link that ends in `exarch window` there.

use super::away::Redial;
use super::messages::{Greeting, Past, ToWindow, send};
use super::replica::Replica;
use super::socket::{Reading, SocketStream};
use super::start::named;
use super::{Ends, Opening, Window, WindowEvent, WindowLog, begin, greeted, socket};
use crate::app::{App, EXARCH, ExarchateDir, ExarchateLock, parse_dir_name};
use crate::clock;
use crate::failure::one_line;
use crate::place::{Link, Place, carry};
use crate::provider::credential::CredentialStore;
use std::io::{self, BufRead, BufReader, Write as _};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Terminator for the exarchate list printed by `exarch window`.
const END: &str = ".";
/// How long `exarch dissolve` waits for the end.
const ENDING: Duration = Duration::from_secs(30);
/// How long a link to a place may be silent: several of the exarchate's beats.
const DEADLINE: Duration = Duration::from_secs(20);
/// How often, and how many times, `exarch window` says a blank for an exarchate that has not
/// greeted yet: it may still be beginning, or be reading a long log.
const BLANKS: (Duration, usize) = (Duration::from_secs(5), 12);

/// `exarch window`: carry a window's bytes to `exarchate`'s socket and back, or list what runs
/// here.
pub(crate) fn window(exarchate: Option<&str>) -> Result<(), String> {
    // JSON begins with any blank. Once a link has spoken, ssh asks for no password any more, and
    // the window waits no longer than its `DEADLINE`.
    let blank = || write!(io::stdout(), " ").and_then(|()| io::stdout().flush());
    blank().map_err(|why| why.to_string())?;
    let Some(exarchate) = exarchate else {
        for (exarchate, greeting) in socket::survey(EXARCH).map_err(|why| why.to_string())? {
            ral_core::outln!("{exarchate} {}", greeting.unwrap_or_default());
        }
        ral_core::outln!("{END}");
        return Ok(());
    };
    let to_window = match socket::reach(EXARCH, exarchate) {
        Ok(reached) => Arc::new(reached),
        // Said in the stream, so that a window does not take it for a cut link.
        Err(why) => {
            let refused = ToWindow::Refused(why.to_string());
            return send(&mut io::stdout(), &refused).map_err(|why| why.to_string());
        }
    };
    let to_exarchate = Arc::clone(&to_window);
    let _upward = thread::Builder::new()
        .spawn(move || {
            carry(io::stdin(), &*to_exarchate);
            let _ = to_exarchate.shutdown(Shutdown::Write);
        })
        .map_err(|why| why.to_string())?;
    let (every, times) = BLANKS;
    let mut from_exarchate = BufReader::new(Reading(&to_window));
    let _ = to_window.set_read_timeout(Some(every));
    for _ in 0..times {
        if !from_exarchate
            .fill_buf()
            .is_err_and(|why| socket::outlasted(&why))
        {
            break;
        }
        blank().map_err(|why| why.to_string())?;
    }
    let _ = to_window.set_read_timeout(None);
    carry(from_exarchate, io::stdout());
    Ok(())
}

/// The host application or remote place where exarchates live.
#[derive(Clone)]
pub(crate) enum Machine {
    Here(App),
    At { name: String, place: Place },
}

/// An exarchate that lives, and what it says of itself, or why that is not known.
pub struct LiveExarchate {
    /// Its name where it lives.
    pub name: String,
    greeting: Result<Greeting, String>,
}

/// `words` for the exarch at `place`, over a link of their own.
fn linked(place: &Place, words: &[&str]) -> io::Result<SocketStream> {
    let (near, link) = Link::open(&place.run, words)?;
    Ok(SocketStream::new(near, Some((link, DEADLINE))))
}

impl Machine {
    pub(crate) fn named(at: Option<String>) -> Result<Self, String> {
        let Some(name) = at else {
            return Ok(Self::Here(EXARCH));
        };
        // As `exarch --at` does: of the folder where this is typed.
        let cwd = ral_core::host::cwd();
        let account_store = crate::product::EXARCH_PRODUCT.accounts(cwd.as_ref(), None)?;
        let place = account_store.place(&name)?;
        // An ssh client told to send them would send the providers' keys.
        account_store.swept()?;
        Ok(Self::At { name, place })
    }

    /// For an app, which has taken the keys out of the environment at its start, and has no
    /// project.
    fn at(name: &str) -> Result<Self, String> {
        let place = crate::product::EXARCH_PRODUCT.account_store().place(name)?;
        let name = name.to_owned();
        Ok(Self::At { name, place })
    }

    fn stream(&self, exarchate: &str) -> io::Result<SocketStream> {
        match self {
            Self::Here(app) => Ok(SocketStream::new(socket::reach(*app, exarchate)?, None)),
            Self::At { place, .. } => linked(place, &["window", exarchate]),
        }
    }

    /// A stream to `exarchate` where nobody can be asked for a password, so that a link is given up
    /// when it is silent, from the start.
    pub(crate) fn dial(&self, exarchate: &str) -> io::Result<Ends> {
        let stream = self.stream(exarchate)?;
        stream.limit();
        Ok(stream.ends())
    }

    /// How a window on `exarchate` finds it again, unless it is on this machine.
    pub(crate) fn redial(
        &self,
        exarchate: &str,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Redial> {
        let Self::At { name, .. } = self else {
            return None;
        };
        let (place, machine, exarchate) = (name.clone(), self.clone(), exarchate.to_owned());
        let dial = Arc::new(move || machine.dial(&exarchate));
        Some(Redial {
            place,
            dial,
            notify,
        })
    }

    /// The log of `exarchate` to be kept here, if the place says so and no other window does.
    fn replica(&self, exarchate: &str) -> Option<(Replica, Past)> {
        let kept = matches!(self, Self::At { place, .. } if place.replica == Some(true));
        let replica = || Replica::open(&EXARCH.windows().ok()?, exarchate).ok();
        kept.then(replica).flatten()
    }

    /// A window on `exarchate`, which keeps its [`Self::replica`].
    pub(crate) fn open(&self, exarchate: &str) -> io::Result<Window> {
        Window::on(self.stream(exarchate)?.ends(), self.replica(exarchate))
    }

    /// Those that live there; `asks` if ssh may ask for a password first.
    fn living(&self, asks: bool) -> Result<Vec<LiveExarchate>, String> {
        let found = match self {
            Self::Here(app) => (socket::survey(*app).map_err(|why| why.to_string())?).collect(),
            Self::At { name, place } => {
                listed(place, asks).map_err(|why| format!("the place '{name}': {why}"))?
            }
        };
        let living = |(exarchate, greeting): (String, Option<String>)| LiveExarchate {
            name: exarchate,
            greeting: greeting
                .ok_or_else(|| "it does not answer".into())
                .and_then(|line| greeted(line.into_bytes()).map_err(|why| why.to_string())),
        };
        Ok(found.into_iter().map(living).collect())
    }

    /// The one exarchate that `wanted` means, or the only one there is.
    pub(crate) fn chosen(&self, wanted: Option<&str>) -> Result<String, String> {
        if let Some(exarchate) = wanted
            && parse_dir_name(exarchate).is_some()
        {
            return Ok(exarchate.to_owned());
        }
        let mut living = self.living(true)?;
        let there = self.there();
        if living.is_empty() {
            return Err(format!("no exarchate lives {there}"));
        }
        let list = |living: &[LiveExarchate]| {
            let lines: Vec<String> = living.iter().map(LiveExarchate::line).collect();
            lines.join("\n")
        };
        if let Some(wanted) = wanted {
            let all = list(&living);
            living.retain(|exarchate| exarchate.answers_to(wanted));
            if living.is_empty() {
                return Err(format!(
                    "no exarchate {there} answers to {wanted:?}:\n{all}"
                ));
            }
        }
        if let [one] = &living[..] {
            return Ok(one.name.clone());
        }
        Err(format!(
            "which of these? Give a folder's name, or the beginning of an exarchate's own:\n{}",
            list(&living)
        ))
    }

    /// `command`, as it is typed for this machine.
    pub(crate) fn typed(&self, command: &str) -> String {
        match self {
            Self::Here(_) => format!("exarch {command}"),
            Self::At { name, .. } => format!("exarch {command} --at {name}"),
        }
    }

    /// The notice when `exarchate` has not confirmed that it stopped.
    pub(crate) fn unanswered(&self, exarchate: &str) -> String {
        let list = self.typed("list");
        format!(
            "{exarchate} was told to end and has not said that it has: `{list}` says whether it lives."
        )
    }

    fn there(&self) -> String {
        match self {
            Self::Here(_) => "here".into(),
            Self::At { name, .. } => format!("at '{name}'"),
        }
    }
}

/// A window on `exarchate` of `app`, if it is to be reached here.
pub(crate) fn living(app: App, exarchate: &str) -> Result<Option<Window>, String> {
    let Ok(ends) = Machine::Here(app).dial(exarchate) else {
        return Ok(None);
    };
    Opening::on(ends, None, || {})
        .and_then(|opening| opening.within(socket::PATIENCE))
        .map(Some)
        .or_else(|why| match socket::reach(app, exarchate) {
            // It was just ending.
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(None),
            // It ends, and lets no more windows in.
            _ if why.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            _ => Err(format!(
                "{exarchate} lives, but no window opens on it: {why}"
            )),
        })
}

/// A stream to the exarchate of the folder `dir`: to the one that lives, or else to it restored,
/// in a `machine` if its shells were in one.
///
/// # Errors
/// `dir` is no exarchate's folder, or this program cannot be started again.
pub fn reopen(
    dir: &str,
    machine: bool,
    store: &Mutex<CredentialStore>,
    notify: impl Fn() + Send + 'static,
) -> Result<Opening, String> {
    let found = ExarchateDir::named(dir.as_ref())?;
    let opening = if let Ok(ends) = Machine::Here(found.app).dial(&named(dir)) {
        Opening::on(ends, None, notify)
    } else {
        let mut flags = vec![format!("--resume={dir}").into()];
        flags.extend(machine.then(|| "--vm".into()));
        begin(&flags, store, notify)
    };
    opening.map_err(|why| format!("It could not be opened: {why}"))
}

/// End `dir`'s exarchate of `app` on this machine, given by its folder or the name of that, as
/// `/quit` in a window of it does; what went wrong in that, and what there is to say once it is
/// over.
///
/// # Errors
/// It does not live, or has not said that it ended.
pub fn dissolve(app: App, dir: &str) -> Result<(String, String), String> {
    const UNSAID: &str = "it was told to end and has not said that it has: if it is listed still, \
                          try again";
    let name = named(dir);
    let deadline = Instant::now() + ENDING;
    let Some(mut window) = living(app, &name)? else {
        let reached = || socket::reach(app, &name);
        drop(reached().map_err(|why| why.to_string())?);
        // It is ending already.
        while reached().is_ok() {
            if Instant::now() > deadline {
                return Err(UNSAID.into());
            }
            thread::sleep(Duration::from_millis(100));
        }
        return Ok((String::new(), "The exarchate is dissolved.".into()));
    };
    window.quit();
    let mut wrong = String::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now());
        match left.and_then(|left| window.within(left)) {
            Some(WindowEvent::Trouble(trouble)) => wrong = format!("{wrong}{trouble}\n"),
            Some(WindowEvent::Ended) => {
                return Ok((wrong, dissolved(window.dir(), window.log())));
            }
            None | Some(WindowEvent::Lost(_)) => {
                return Err(wrong + UNSAID);
            }
            Some(_) => {}
        }
    }
}

/// The names of the places that the global config file declares, none where none can be reached.
///
/// # Errors
/// That file cannot be read.
pub fn places() -> Result<Vec<String>, String> {
    if cfg!(windows) {
        return Ok(Vec::new());
    }
    let settings = crate::product::EXARCH_PRODUCT.account_store().settings()?;
    Ok(settings.places.into_keys().collect())
}

/// The exarchates that live at `place`, for an app: nobody is asked for a password.
///
/// # Errors
/// There is no such place, or it does not list them.
pub fn elsewhere(place: &str) -> Result<Vec<LiveExarchate>, String> {
    Machine::at(place)?.living(false)
}

/// A stream to `exarchate` at `place`, for an app, whose window heals from the start.
///
/// # Errors
/// There is no such place, or `exarchate` is no exarchate's name.
pub fn reach(
    place: &str,
    exarchate: &str,
    notify: impl Fn() + Send + Sync + 'static,
) -> Result<Opening, String> {
    // It becomes a word of a command line there.
    if parse_dir_name(exarchate).is_none() {
        return Err(format!("{exarchate:?} is no exarchate's name"));
    }
    let machine = Machine::at(place)?;
    let notify = Arc::new(notify);
    let told = Arc::clone(&notify);
    let opening = (machine.dial(exarchate))
        .and_then(|ends| Opening::on(ends, machine.replica(exarchate), move || told()))
        .map_err(|why| format!("It could not be opened: {why}"))?;
    let redial = machine.redial(exarchate, notify);
    Ok(Opening { redial, ..opening })
}

/// Run names and details listed by `exarch window` at `place`.
fn listed(place: &Place, asks: bool) -> io::Result<Vec<(String, Option<String>)>> {
    let link = linked(place, &["window"])?;
    if !asks {
        link.limit();
    }
    let mut found = Vec::new();
    for line in BufReader::new(link).lines() {
        let line = line?;
        let line = line.trim_start();
        if line == END {
            return Ok(found);
        }
        let exarchate =
            (line.split_once(' ')).filter(|(exarchate, _)| parse_dir_name(exarchate).is_some());
        let Some((exarchate, greeting)) = exarchate else {
            let said = one_line(line);
            return Err(io::Error::other(format!("it answers with {said:?}")));
        };
        let greeting = (!greeting.is_empty()).then(|| greeting.to_owned());
        found.push((exarchate.to_owned(), greeting));
    }
    Err(io::Error::other(
        "the link ended before the list of its exarchates did",
    ))
}

impl LiveExarchate {
    /// Its folder, its model if it has an agent, and whether that works.
    ///
    /// # Errors
    /// Why that is not known.
    pub fn told(&self) -> Result<(&str, Option<&str>, bool), &str> {
        let Greeting {
            run_info, session, ..
        } = self.greeting.as_ref().map_err(String::as_str)?;
        let model = session.as_ref().map(|session| session.model.as_str());
        let works = (session.as_ref()).is_some_and(|session| session.state.pending());
        Ok((&run_info.folder, model, works))
    }

    /// Whether `wanted` is its folder, that one's name, or the beginning of its own.
    fn answers_to(&self, wanted: &str) -> bool {
        self.name.starts_with(wanted)
            || self.greeting.as_ref().is_ok_and(|greeting| {
                let folder = greeting.run_info.folder.as_str();
                folder == wanted || ral_core::path::basename(folder) == wanted
            })
    }

    /// Its line in a list: what another machine says may hold anything.
    fn line(&self) -> String {
        let said = match &self.greeting {
            Err(why) => why.clone(),
            Ok(Greeting {
                now,
                run_info,
                session,
                ..
            }) => {
                let doing = session.as_ref().map(|session| {
                    let since = clock::hms(now.saturating_sub(session.since) / 1000);
                    format!("{}  {} for {since}", session.model, session.state.label())
                });
                let doing = doing.as_deref().unwrap_or("no agent");
                format!("{}  {doing}", run_info.folder)
            }
        };
        one_line(&format!("{}  {said}", self.name))
    }
}

/// `exarch list`.
pub(crate) fn list(at: Option<String>) -> Result<(), String> {
    let machine = Machine::named(at)?;
    let living = machine.living(true)?;
    if living.is_empty() {
        ral_core::errln!("no exarchate lives {}", machine.there());
    }
    for exarchate in &living {
        ral_core::outln!("{}", exarchate.line());
    }
    Ok(())
}

pub(crate) fn restored(log: &WindowLog) -> &'static str {
    if log.resumable() {
        "; `--resume` restores it"
    } else {
        ""
    }
}

/// What to say of the dissolved exarchate. Where it can be resumed, returns once its lock
/// has had a chance to come free.
pub(crate) fn dissolved(dir: &str, log: &WindowLog) -> String {
    // The folder of one to which nothing was said goes only if its lock is free.
    if log.said() {
        let _ = ExarchateDir::named(dir.as_ref())
            .map(|it| ExarchateLock::by(&it.dir, ExarchateLock::deadline()));
    }
    format!("The exarchate is dissolved{}.", restored(log))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_no_exarchates_name_is_not_put_on_a_remote_command_line() {
        let why = reach("box", "two words", || {}).map(drop).unwrap_err();
        assert!(why.contains("no exarchate's name"), "{why}");
    }
}
