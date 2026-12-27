//! Windows on runs that live in processes of their own: on this machine over their sockets, at a
//! place over a link that ends in `exarch window` there.

use super::socket::Half;
use super::start::named;
use super::words::Greeting;
use super::{Ends, Opening, Window, WindowEvent, begin, greeted, socket};
use crate::app::{App, EXARCH, ManagedRun, parse_run_name};
use crate::failure::one_line;
use crate::place::{Link, Place, carry};
use crate::provider::credential::CredentialStore;
use crate::{clock, config};
use std::io::{self, BufRead, BufReader};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Terminator for the run list printed by `exarch window`.
const END: &str = ".";
/// How long `exarch dissolve` waits for the end.
const ENDING: Duration = Duration::from_secs(30);
/// How long a read or a write of a window's link to a place may wait; well over the exarchate's
/// beat.
const DEADLINE: Duration = Duration::from_secs(20);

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
    let to_window = Arc::new(socket::reach(EXARCH, run).map_err(|why| why.to_string())?);
    let to_run = Arc::clone(&to_window);
    let _upward = thread::spawn(move || {
        carry(io::stdin(), &*to_run);
        let _ = to_run.shutdown(Shutdown::Write);
    });
    carry(&*to_window, io::stdout());
    Ok(())
}

/// The host application or remote place where runs live.
pub(crate) enum Machine {
    Here(App),
    At { name: String, place: Place },
}

/// A run that lives, and what it says of itself, or why that is not known.
struct LiveRun {
    run: String,
    greeting: Result<Greeting, String>,
}

/// `words` for the exarch at `place`, over a link of their own.
fn linked(place: &Place, words: &[&str]) -> io::Result<Half> {
    let (near, link) = Link::open(&place.run, words)?;
    Ok(Half::new(near, Some(link)))
}

impl Machine {
    pub(crate) fn named(at: Option<String>) -> Result<Self, String> {
        let Some(name) = at else {
            return Ok(Self::Here(EXARCH));
        };
        let place = config::place(&name)?;
        // An ssh client told to send them would send the providers' keys.
        crate::product::EXARCH_PRODUCT.account_store()?.swept()?;
        Ok(Self::At { name, place })
    }

    pub(crate) fn dial(&self, run: &str) -> io::Result<Ends> {
        self.dial_with_deadline(run, DEADLINE)
    }

    /// A link to a place is given up after `deadline`; a socket here never, as it cannot go silent
    /// while its exarchate lives.
    fn dial_with_deadline(&self, run: &str, deadline: Duration) -> io::Result<Ends> {
        let half = match self {
            Self::Here(app) => Half::new(socket::reach(*app, run)?, None),
            Self::At { place, .. } => linked(place, &["window", run])?.with_deadline(deadline)?,
        };
        Ok((Box::new(half.clone()), Box::new(half)))
    }

    fn runs(&self) -> Result<Vec<LiveRun>, String> {
        let runs = match self {
            Self::Here(app) => socket::survey(*app).map_err(|why| why.to_string())?,
            Self::At { name, place } => {
                listed(place).map_err(|why| format!("the place '{name}': {why}"))?
            }
        };
        let living = |(run, greeting): (String, Option<String>)| LiveRun {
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
        let list = |runs: &[LiveRun]| {
            let lines: Vec<String> = runs.iter().map(LiveRun::line).collect();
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
            Self::Here(_) => format!("exarch {command}"),
            Self::At { name, .. } => format!("exarch {command} --at {name}"),
        }
    }

    /// The notice when `run` has not confirmed that it stopped.
    pub(crate) fn unanswered(&self, run: &str) -> String {
        let list = self.typed("list");
        format!(
            "{run} was told to end and has not said that it has: `{list}` says whether it lives."
        )
    }

    fn there(&self) -> String {
        match self {
            Self::Here(_) => "here".into(),
            Self::At { name, .. } => format!("at '{name}'"),
        }
    }
}

/// A window on `run` of `app`, if it is to be reached here.
pub(crate) fn living(app: App, run: &str) -> Result<Option<Window>, String> {
    let Ok(stream) = socket::reach(app, run) else {
        return Ok(None);
    };
    // Its greeting has a limit in time, and a window's has none.
    (socket::greeting(stream))
        .and_then(|_| Window::open(&|| Machine::Here(app).dial(run)))
        .map(Some)
        .or_else(|why| match socket::reach(app, run) {
            // It was just ending.
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(None),
            // It dissolved as this window came.
            _ if why.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            _ => Err(format!("{run} lives, but no window opens on it: {why}")),
        })
}

/// A stream to the exarchate of the folder `run`: to the one that lives, or else to it restored,
/// in a `machine` if its shells were in one.
///
/// # Errors
/// `run` is no exarchate's folder, or this program cannot be started again.
pub fn reopen(
    run: &str,
    machine: bool,
    store: &Mutex<CredentialStore>,
    notify: impl Fn() + Send + 'static,
) -> Result<Opening, String> {
    let found = ManagedRun::named(run.as_ref())?;
    let opening = if let Ok(ends) = Machine::Here(found.app).dial(&named(run)) {
        Opening::on(ends, notify)
    } else {
        let mut flags = vec![format!("--resume={run}").into()];
        flags.extend(machine.then(|| "--vm".into()));
        begin(&flags, store, notify)
    };
    opening.map_err(|why| format!("It could not be opened: {why}"))
}

/// End the exarchate `run` of `app` on this machine, given by its folder or the name of that, as
/// `/quit` in a window of it does; what went wrong in that, and what there is to say once it is over.
///
/// # Errors
/// It does not live, or has not said that it ended.
pub fn dissolve(app: App, run: &str) -> Result<(String, String), String> {
    let name = named(run);
    let mut window = living(app, &name)?.ok_or_else(|| socket::silent(&name).to_string())?;
    window.quit();
    let deadline = Instant::now() + ENDING;
    let mut wrong = String::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now());
        match left.and_then(|left| window.within(left)) {
            Some(WindowEvent::Trouble(trouble)) => wrong = format!("{wrong}{trouble}\n"),
            Some(WindowEvent::Ended) => {
                return Ok((wrong, crate::dissolved(window.run(), window.log())));
            }
            None | Some(WindowEvent::Lost(_)) => {
                let unsaid = "it was told to end and has not said that it has: if it is listed \
                              still, try again";
                return Err(wrong + unsaid);
            }
            Some(_) => {}
        }
    }
}

/// Run names and details listed by `exarch window` at `place`.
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
        "the link ended before the list of its exarchates did",
    ))
}

impl LiveRun {
    /// Whether `wanted` is its folder, that one's name, or the beginning of its own.
    fn answers_to(&self, wanted: &str) -> bool {
        self.run.starts_with(wanted)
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
                    let state = if session.state.pending() {
                        "working"
                    } else {
                        "at rest"
                    };
                    format!("{}  {state} for {since}", session.model)
                });
                let doing = doing.as_deref().unwrap_or("no agent");
                format!("{}  {doing}", run_info.folder)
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

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::record::Cursor;
    use crate::window::window_log::tests::WAIT;
    use crate::window::words::{RunInfo, SHAPE, ToWindow, send};
    use std::collections::BTreeMap;

    /// What a window hears first from a place whose exarchate greets and then does `then`.
    fn heard(then: &str) -> WindowEvent {
        let mut greeting = Vec::new();
        let word = ToWindow::Greeting(Greeting {
            shape: SHAPE,
            now: 0,
            run_info: RunInfo::for_test(BTreeMap::new()),
            session: None,
            written: Cursor::start(),
        });
        send(&mut greeting, &word).unwrap();
        let script = format!("printf %s \"$1\"; {then}");
        let greeting = String::from_utf8(greeting).unwrap();
        let run = ["sh", "-c", &script, "ssh", &greeting].map(str::to_owned);
        let place = Place {
            run: run.to_vec(),
            cwd: "/".into(),
        };
        let at = Machine::At {
            name: "box".into(),
            place,
        };
        let deadline = Duration::from_secs(1);
        let mut window = Window::open(&|| at.dial_with_deadline("run", deadline)).unwrap();
        window.within(WAIT).expect("the window heard nothing")
    }

    fn lost(then: &str) -> String {
        match heard(then) {
            WindowEvent::Lost(why) => why,
            _ => panic!("the link was not lost"),
        }
    }

    #[test]
    fn a_far_link_that_goes_silent_or_is_cut_is_lost_in_words() {
        assert_eq!(
            lost("sleep 60"),
            "the link to the exarchate was lost: nothing came from it for 1 s"
        );
        assert_eq!(
            lost(r#"printf '{"certified":1}'"#),
            "the link to the exarchate was lost: the stream ended before the exarchate was over"
        );
    }

    #[test]
    fn a_quiet_far_link_that_beats_stays() {
        let beats = r#"for i in 1 2 3 4 5 6 7 8; do sleep 0.25; echo '{"beat":{}}'; done"#;
        let then = format!(r#"{beats}; echo '{{"ended":{{}}}}'; sleep 60"#);
        assert!(matches!(heard(&then), WindowEvent::Ended));
    }
}
