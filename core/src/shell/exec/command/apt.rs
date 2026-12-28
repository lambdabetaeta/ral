//! `apt` and `apt-get` in a guest: the engine installs, as root. Everything
//! else is the program, run as any command is.

use super::{Command, Origin, Prepared, Program, lookup_path};
use crate::authority::guard::Denial;
use crate::authority::policy::Admitted;
use crate::authority::sandbox::{Confinement, ProgramImage, ProgramLaunch};
use crate::error::Error;
use crate::fact::{CountRule, Failure, InvalidCause, InvalidFailure, Reason};
use crate::io::Source;
use crate::process::jail::{self, Identity};
use crate::process::{Ownership, Placement};
use crate::shell::runtime::{Break, CommandOrigin, Mooring, Settled, Shell, Value};
use std::borrow::Cow;
use std::ffi::OsString;
use std::path::PathBuf;

/// Options `install` and `update` may carry: what is so already.
const TAKEN: [&str; 4] = ["-y", "-q", "-qq", "--no-install-recommends"];

const UP_TO_DATE: &[u8] =
    b"the package index is the release's, which never changes, so it cannot be out of date\n";

/// What the words after `apt` ask for.
#[derive(Debug, PartialEq, Eq)]
enum AptRequest<'a> {
    /// Package names, at least one, each by [`is_package_name`].
    Install(Vec<&'a str>),
    Update,
    Program,
}

fn parse<'a>(words: &[&'a str]) -> Result<AptRequest<'a>, InvalidCause> {
    let mut rest = words.iter().copied().filter(|word| !TAKEN.contains(word));
    match rest.next() {
        Some("install") => {
            let names: Vec<_> = rest.collect();
            match names.iter().find(|word| !is_package_name(word)) {
                Some(word) => Err(InvalidCause::PackageName((*word).to_owned())),
                None if names.is_empty() => Err(InvalidCause::Arity {
                    expected: CountRule::AtLeast(1u64.into()),
                    got: 0u64.into(),
                }),
                None => Ok(AptRequest::Install(names)),
            }
        }
        Some("update") if rest.next().is_none() => Ok(AptRequest::Update),
        Some(option)
            if option.starts_with('-')
                && rest.find(|word| !word.starts_with('-')) == Some("install") =>
        {
            Err(InvalidCause::PackageName(option.to_owned()))
        }
        _ => Ok(AptRequest::Program),
    }
}

/// Debian's grammar, less a final `-`, which to apt means *remove*. It spells
/// no option, path, version or pattern.
fn is_package_name(word: &str) -> bool {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    word.len() >= 2
        && word.starts_with(alphanumeric)
        && word.chars().all(|c| alphanumeric(c) || "+-.".contains(c))
        && !word.ends_with('-')
}

/// The builtin `name`, `apt` or `apt-get`.
pub(in crate::shell) fn apt(
    name: &'static str,
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    // The row takes words, so the machine has judged them.
    let argv = Value::render_argv(args);
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    let refused = |cause| {
        let failure = InvalidFailure::new(format!("{name} install"), cause);
        Error::new(failure)
    };
    match parse(&words).map_err(refused)? {
        AptRequest::Program => shell.run_external(name, args, mooring),
        AptRequest::Update => {
            shell.write_stdout(UP_TO_DATE)?;
            Ok(Value::UNIT)
        }
        AptRequest::Install(packages) => install(name, args, &packages, mooring, shell),
    }
}

/// Whoever may run the file typed, dpkg and apt-get may install, unless the run
/// is offline. Each is judged by its path: `PATH` is the script's to set.
fn install(
    name: &'static str,
    args: &[Value],
    packages: &[&str],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let mut judge = |program: &str| {
        let file = PathBuf::from(format!("/usr/bin/{program}"));
        let grants = &shell.dynamic_env.grants;
        Command {
            shown: program.to_owned(),
            origin: Origin::Path,
            state: lookup_path(&file, program, grants, shell.baseline()),
        }
        .admit(mooring, shell)
    };
    let (typed, dpkg, apt_get) = (judge(name)?, judge("dpkg")?, judge("apt-get")?);
    if shell.dynamic_env.grants.offline() {
        return Err(shell.exec_refused(Denial::offline(name.to_owned()), mooring));
    }
    let origin = CommandOrigin::External;
    typed.with_record(args, origin, None, mooring, shell, |typed, shell| {
        let _ = typed.state?;
        let (dpkg, apt_get) = (dpkg.state?, apt_get.state?);
        // What an interrupted install left. How dpkg ends says nothing of this
        // install; a stop, a failed launch or a leaf not emptied ends it here.
        let repair = ["--configure", "-a"].map(Cow::Borrowed);
        match as_root("dpkg", dpkg, &repair, mooring, shell) {
            Ok(_) => {}
            Err(Break::Error(error)) if ended(&error) => {}
            Err(other) => return Err(other),
        }
        let argv: Vec<Cow<'_, str>> = [
            "install",
            "-y",
            "--no-remove",
            "--no-install-recommends",
            "-o",
            "APT::Cmd::Pattern-Only=true",
            "-o",
            "Dpkg::Use-Pty=0",
        ]
        .into_iter()
        .chain(packages.iter().copied())
        .map(Cow::Borrowed)
        .collect();
        as_root("apt-get", apt_get, &argv, mooring, shell).map_err(|b| b.map_error(explain))
    })
}

/// Whether `error` is the ending of a program that ran.
fn ended(error: &Error) -> bool {
    matches!(&error.reason, Reason::Process(process)
        if matches!(process.failure, Failure::Exited(_) | Failure::Signaled(_)))
}

/// apt-get's one status for every failure of its own.
fn explain(error: Error) -> Error {
    match &error.reason {
        Reason::Process(process) if process.failure == Failure::Exited(100) => error.with_hints([
            "if apt does not know a name, find the package with `apt search WORD`",
            "a package whose own script failed is tried again by each later install, which exits \
             100 while it fails, though what it names is installed and runs",
            "if another install holds the lock, wait for it to end and run this one again",
        ]),
        _ => error,
    }
}

/// Run `program` as root: jailed with no grant's projection, in the closed
/// environment, with no input, on the run's own output.
fn as_root(
    shown: &str,
    program: Admitted,
    args: &[Cow<'_, str>],
    mooring: &Mooring,
    shell: &Shell,
) -> Settled<Value> {
    let jail = jail::guest().expect("`apt` is a builtin in a guest alone");
    let image = ProgramImage::from(program);
    let mut launch = image.launch(args)?;
    launch
        .seclude(environment())
        .limit_session(shell.session.child_limits);
    let confinement = Confinement::Guest {
        jail,
        projection: None,
    };
    confinement.apply_guest_jail(
        &mut launch,
        Identity::Root,
        Ownership::Kept,
        shell.dynamic_env.grants.offline(),
        shown,
        args,
    )?;
    Prepared {
        launch: ProgramLaunch::Direct(launch),
        confinement,
        program: Program {
            shown: shown.to_owned(),
            origin: Origin::Path,
            image,
            interpreter: None,
        },
    }
    .run_placed(
        Placement::command(shell.target_group(mooring)),
        &Source::Empty,
        shell,
    )
}

/// All a package program sees. The proxy is the engine's own.
fn environment() -> impl Iterator<Item = (&'static str, OsString)> {
    let fixed = [
        ("PATH", "/usr/sbin:/usr/bin:/sbin:/bin"),
        ("HOME", "/root"),
        ("LANG", "C.UTF-8"),
        ("DEBIAN_FRONTEND", "noninteractive"),
    ];
    let proxy = ["https_proxy", "HTTPS_PROXY", "no_proxy", "NO_PROXY"]
        .into_iter()
        .filter_map(|key| Some((key, crate::host::var_os(key)?)));
    fixed
        .into_iter()
        .map(|(key, value)| (key, value.into()))
        .chain(proxy)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
