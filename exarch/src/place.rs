//! A place: another machine, or a container, where an agent's engine runs.
//!
//! A place is an argv that runs exarch there. Each engine has a link, one process of that argv
//! whose stdin and stdout carry the engine's frames, and at the far end a keeper
//! ([`keeper`]), which starts the engine and sweeps up after it. The link may be silent for as long
//! as [`LIVENESS`] says, and what is under way there goes on.

#[cfg(target_os = "linux")]
pub(crate) mod keeper;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod messages;
#[cfg(windows)]
mod unsupported;

#[cfg(unix)]
pub(crate) use link::{Link, launch, retire};
#[cfg(windows)]
pub(crate) use unsupported::Link;

use crate::record::Token;
use clap::Subcommand;
use ral_core::data::datum::Datum;
#[cfg(unix)]
use ral_core::protocol::channel::Liveness;
use ral_core::syntax::in_sentence;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;
#[cfg(unix)]
use std::time::Duration;

/// What a link is held to, at both its ends: long enough for a lost network, or a short sleep.
#[cfg(unix)]
pub(crate) const LIVENESS: Liveness = Liveness {
    interval: Duration::from_secs(2),
    deadline: Duration::from_mins(15),
    patience: Duration::from_secs(40),
};

/// A place as `config.ral` declares it: the argv that runs exarch there, the directory
/// its agents start in, and whether a window keeps on this disk the log of an exarchate there.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct Place {
    pub run: Vec<String>,
    pub cwd: String,
    #[datum(optional)]
    pub replica: Option<bool>,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { run, cwd, replica } = self;
        let run: Vec<_> = run.iter().map(|word| in_sentence(word)).collect();
        let (run, cwd) = (run.join(" "), in_sentence(cwd));
        write!(f, "`{run}` for agents in {cwd}")?;
        let kept = replica.is_some_and(|kept| kept);
        f.write_str(if kept { " whose log is kept here" } else { "" })
    }
}

/// Copy until either side ends. `std::io::copy` may splice, which held frames back for seconds.
pub(crate) fn carry(mut from: impl Read, mut to: impl Write) {
    let mut buffer = vec![0; 1 << 16];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) => {
                if (to.write_all(&buffer[..n]).and_then(|()| to.flush())).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// What `exarch place` is asked for.
#[derive(Subcommand, Debug)]
pub(crate) enum Task {
    /// Start an engine and keep it while the link lasts.
    Run { run: Token, id: Token },
    /// End engines and say of each whether it is gone.
    End { run: Token, ids: Vec<Token> },
    /// Clear what an exarchate that has ended leaves.
    Clear { run: Token },
    /// Be the engine, on descriptor 3.
    Engine { scratch: String },
}

/// `exarch place`, beneath the ceiling in `restrict`.
#[cfg(target_os = "linux")]
pub(crate) fn serve(restrict: &[PathBuf], task: Option<Task>) -> Result<(), String> {
    // It fails where this leads one already. At a place reached without a connection, by `sudo`
    // say, this would else die with the link's group.
    let _ = rustix::process::setsid();
    match task.map_or_else(asked, Ok)? {
        Task::Run { run, id } => keeper::run(&run, &id, restrict),
        Task::End { run, ids } => keeper::end(&run, &ids),
        Task::Clear { run } => keeper::clear(&run),
        Task::Engine { scratch } => keeper::engine(restrict, &scratch),
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn serve(_restrict: &[PathBuf], _task: Option<Task>) -> Result<(), String> {
    Err(
        "only a Linux machine can be a place: no other kernel lets exarch sweep up after an engine"
            .into(),
    )
}

/// What the holder of an ssh key asked for, where `exarch place` is that key's forced command.
#[cfg(target_os = "linux")]
fn asked() -> Result<Task, String> {
    let line = ral_core::host::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    let words: Vec<&str> = line.split_whitespace().collect();
    let verb = words.iter().rposition(|&word| word == "place");
    match verb.map_or(&[][..], |place| &words[place + 1..]) {
        ["run", name, id] => Ok(Task::Run {
            run: name.parse()?,
            id: id.parse()?,
        }),
        ["end", name, ids @ ..] => Ok(Task::End {
            run: name.parse()?,
            ids: ids.iter().map(|id| id.parse()).collect::<Result<_, _>>()?,
        }),
        ["clear", name] => Ok(Task::Clear { run: name.parse()? }),
        _ => Err("`exarch place` keeps engines for an exarch elsewhere: start that one with `exarch --at NAME`".into()),
    }
}
