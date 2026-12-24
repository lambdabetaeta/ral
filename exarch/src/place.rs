//! A place: another machine, or a container, where an agent's engine runs.
//!
//! A place is an argv that runs exarch there. Each engine has a link, one process of that argv
//! whose stdin and stdout carry the engine's frames, and at the far end a keeper
//! ([`keeper`]), which starts the engine and sweeps up after it.

#[cfg(target_os = "linux")]
pub(crate) mod keeper;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod words;

#[cfg(unix)]
pub(crate) use link::launch;

#[cfg(unix)]
use crate::app::random_stem;
use clap::Subcommand;
use ral_core::record;
use std::path::PathBuf;
use std::str::FromStr;

/// A place as `config.ral` declares it: the argv that runs exarch there, and the directory
/// its agents start in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub run: Vec<String>,
    pub cwd: String,
}
record!(Place {
    run: "run",
    cwd: "cwd"
});

/// 128 random bits in hexadecimal, which no shell on the way need quote: the name of a run or
/// of an engine at a place, or the secret an engine's keeper shares with the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Token(String);

impl Token {
    const LEN: usize = 32;

    #[cfg(unix)]
    fn mint() -> std::io::Result<Self> {
        random_stem().map(Self)
    }

    #[cfg(unix)]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Token {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if crate::app::valid_stem(text) {
            Ok(Self(text.to_owned()))
        } else {
            Err(format!(
                "expected {} lowercase hexadecimal digits",
                Self::LEN
            ))
        }
    }
}

/// What `exarch place` is asked for.
#[derive(Subcommand, Debug)]
pub(crate) enum Task {
    /// Start an engine and keep it while the link lasts.
    Run { run: Token, id: Token },
    /// End an engine and say whether it is gone.
    End { run: Token, id: Token },
    /// Clear what a run that has ended leaves.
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
        Task::End { run, id } => keeper::end(&run, &id),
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
    match line.split_whitespace().collect::<Vec<_>>()[..] {
        [.., "place", "run", run, id] => Ok(Task::Run {
            run: run.parse()?,
            id: id.parse()?,
        }),
        [.., "place", "end", run, id] => Ok(Task::End {
            run: run.parse()?,
            id: id.parse()?,
        }),
        [.., "place", "clear", run] => Ok(Task::Clear { run: run.parse()? }),
        _ => Err("`exarch place` keeps engines for an exarch elsewhere: start that one with `exarch --at NAME`".into()),
    }
}
