//! Helpers shared by core's tests and by hosts' tests under `test-util`.

pub mod confinement;
pub mod deep;
pub mod subprocess;
#[cfg(all(test, unix))]
pub(crate) mod terminal;

use crate::authority::grant::freeze::{PathBase, WrittenPath};
use crate::authority::grant::value::{Grant, Side, listed};
#[cfg(test)]
use crate::data::datum::Datum;
#[cfg(test)]
use crate::data::{FOValue, json};
use crate::environ::EnvVars;
#[cfg(test)]
use crate::fact::{DecodeFailure, Projection};
#[cfg(test)]
use std::fmt::Debug;
#[cfg(unix)]
use std::io::Write as _;
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Unix process-control fixtures bypass bundled tools, which musl cannot serve before `main`.
pub const SLEEP: &str = if cfg!(unix) { "/bin/sleep" } else { "sleep" };

/// Timeout for tests that expect a wait to be interrupted.
pub const NEVER_RETURNS: Duration = crate::process::POLL_SLICE.saturating_mul(100);

/// The first `Some` that `probe` answers within `within`, polled every 10ms;
/// `None` if it never came.
pub fn eventually<T>(within: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + within;
    loop {
        if let found @ Some(_) = probe() {
            return found;
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Have `cmd` hear what a suite run under `nohup`, or a shell's `&`, ignores:
/// ral leaves ignored what its parent did.
#[cfg(unix)]
pub fn heeding_signals(cmd: &mut Command) -> &mut Command {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: `signal` is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM] {
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        })
    }
}

/// An executable at `path` holding `bytes`, written by a child: a writable
/// descriptor of ours, inherited by another test's fork, makes Linux refuse to
/// run the file.
///
/// # Panics
/// If the file cannot be written.
#[cfg(unix)]
pub fn plant_program(path: &Path, bytes: impl AsRef<[u8]>) {
    write_program(path, Stdio::piped(), bytes.as_ref());
}

/// [`plant_program`] with the bytes of the file `from`.
///
/// # Panics
/// If `from` cannot be read or `to` cannot be written.
#[cfg(unix)]
pub fn copy_program(from: &Path, to: &Path) {
    let from = std::fs::File::open(from).expect("open the program to copy");
    write_program(to, from.into(), &[]);
}

/// `bytes` go down `stdin` where it is a pipe.
#[cfg(unix)]
fn write_program(path: &Path, stdin: Stdio, bytes: &[u8]) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", r#"/bin/cat >"$1" && /bin/chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(stdin)
        .spawn()
        .expect("spawn the writer of a program");
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(bytes).expect("feed the writer of a program");
    }
    let status = child.wait().expect("await the writer of a program");
    assert!(status.success(), "writing {}: {status}", path.display());
}

/// A fixed call site for fixtures that need one.
pub fn site() -> crate::source::CallSite {
    crate::source::CallSite {
        script: "test.ral".into(),
        line: 1,
        col: 1,
    }
}

/// `at` in a text of its own, registered nowhere.
#[cfg(test)]
pub(crate) fn passage(name: &str, text: &str, at: std::ops::Range<u32>) -> crate::source::Passage {
    use crate::source::{FileId, Passage, Source, SourceOrigin, Span};
    Passage {
        source: std::sync::Arc::new(Source::from_text(SourceOrigin::named(name), text)),
        span: Span::new(FileId::DUMMY, at.start, at.end),
    }
}

#[cfg(test)]
pub(crate) fn with_field(mut record: FOValue, key: &str, value: FOValue) -> FOValue {
    let FOValue::Map { entries } = &mut record else {
        panic!("expected a record containing {key:?}")
    };
    entries
        .iter_mut()
        .find(|(name, _)| name == key)
        .unwrap_or_else(|| panic!("missing fixture field {key:?}"))
        .1 = value;
    record
}

/// A decode path as ral would spell it: `` `tag `` steps into a payload, a number
/// into an element, any other word into a field.
#[cfg(test)]
pub(crate) fn steps(path: &str) -> Vec<Projection> {
    let steps = path.split('.').filter(|step| !step.is_empty());
    steps
        .map(|step| match (step.strip_prefix('`'), step.parse::<u64>()) {
            (Some(tag), _) => Projection::Payload(tag.into()),
            (None, Ok(index)) => Projection::Index(index.into()),
            (None, Err(_)) => Projection::Field(step.into()),
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn round_trip<T: Datum + Clone + PartialEq + Debug>(value: &T) -> T {
    let datum = value.clone().encode();
    assert_eq!(T::decode(&datum).as_ref(), Ok(value));
    let decoded =
        json::from_datum_slice(&json::to_datum_vec(datum)).expect("valid transport datum");
    assert_eq!(&decoded, value);
    decoded
}

#[cfg(test)]
pub(crate) fn decode_error<T: Datum + Debug>(value: &FOValue) -> DecodeFailure {
    T::decode(value).unwrap_err()
}

/// Core's schemes without host additions.
pub fn core_schemes() -> crate::typecheck::SessionSchemes {
    crate::typecheck::SessionSchemes::new(crate::Builtins::default().manifest())
}

/// A complete rc at its declared blanks, with selected values replaced.
///
/// # Panics
/// If an override names an unknown key or repeats a key, or an rc key has no blank.
pub fn rc_source(overrides: &[(&str, &str)]) -> String {
    use crate::typecheck::table::RC;

    let table = &RC;
    for (i, (label, _)) in overrides.iter().enumerate() {
        assert!(
            table.keys.iter().any(|key| key.label == *label),
            "unknown rc override {label:?}"
        );
        assert!(
            !overrides[..i].iter().any(|(seen, _)| seen == label),
            "duplicate rc override {label:?}"
        );
    }
    let fields = table
        .keys
        .iter()
        .map(|key| {
            let blank = key.blank.expect("every rc key declares its blank");
            let value = overrides
                .iter()
                .find(|(label, _)| *label == key.label)
                .map_or(blank, |(_, value)| *value);
            format!("    {}: {value},", key.label)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("return [\n{fields}\n]")
}

/// `plugins.ral` listing `list`.
pub fn plugins_source(list: &str) -> String {
    format!("return [plugins: {list}]")
}

/// Resolve a grant, including paths that do not yet exist.
///
/// # Panics
/// If a spelling cannot be resolved.
pub fn layer(grant: Grant) -> crate::authority::policy::Layer {
    decoded(grant).expect("a test grant resolves")
}

/// An extension that takes writing `places` away and leaves reading them.
///
/// # Panics
/// If a place cannot be walked.
pub fn writes_denied(places: &[&std::path::Path]) -> crate::authority::policy::Extension {
    let deny = Side {
        write: listed(places.iter().map(absolute)),
        ..Side::default()
    };
    let grant = Grant {
        deny,
        ..Grant::default()
    };
    grant
        .resolve_extension("test grant", &resolver())
        .expect("a test place walks")
}

/// A resolver at [`process_cwd`] with no environment overrides.
fn resolver() -> crate::authority::grant::freeze::GrantResolver {
    crate::authority::grant::freeze::GrantResolver::at(EnvVars::new(), process_cwd())
}

/// Resolve `grant` at [`process_cwd`] using the host's `PATH`.
///
/// # Errors
/// Grant resolution failed.
#[allow(
    clippy::needless_pass_by_value,
    reason = "tests write the grant in place"
)]
pub fn decoded(grant: Grant) -> Result<crate::authority::policy::Layer, crate::error::Error> {
    grant.resolve("test grant", &resolver())
}

/// An `absolute` grant path, preserving the payload for classification by the resolver.
///
/// # Panics
/// If the spelling is not UTF-8.
pub fn absolute(path: impl AsRef<Path>) -> WrittenPath {
    PathBase::Absolute.path(crate::path::utf8(path.as_ref()).expect("a test path is UTF-8"))
}

/// The stack of `layers` over the ambient root.
pub fn stack(
    layers: impl IntoIterator<Item = crate::authority::policy::Layer>,
) -> crate::authority::policy::GrantStack {
    let mut stack = crate::authority::policy::GrantStack::root();
    layers.into_iter().for_each(|layer| stack.push(layer));
    stack
}

/// Walk an absolute path and retain its handle.
///
/// # Panics
/// If `path` is not absolute or its walk fails.
pub fn located(path: impl AsRef<Path>) -> crate::path::Located {
    let spelled =
        crate::path::LexicalPath::absolute(path.as_ref()).expect("a test names an absolute path");
    crate::path::walk(&spelled, crate::path::LeafMode::Follow).expect("a test path walks")
}

/// A fixture directory addressed by slash-separated names.
#[derive(Debug)]
pub struct Tree(std::path::PathBuf);

impl Tree {
    /// Create empty files and their parents under `dir`. A trailing `/` names a directory.
    ///
    /// # Panics
    /// If `dir` is missing or a name cannot be laid.
    pub fn lay(dir: &Path, names: impl IntoIterator<Item: AsRef<str>>) -> Self {
        let tree = Self(real(dir).as_path().to_path_buf());
        for name in names {
            let name = name.as_ref();
            let at = tree.path(name);
            let parent = if name.ends_with('/') {
                Some(&*at)
            } else {
                at.parent()
            };
            std::fs::create_dir_all(parent.expect("a name has a place")).expect("a test dir");
            if !name.ends_with('/') {
                std::fs::write(&at, "").expect("a test file");
            }
        }
        tree
    }

    /// A synthetic tree beneath a nonexistent name in the temp directory.
    ///
    /// # Panics
    /// If the temp dir is not an existing, absolute path.
    pub fn nowhere() -> Self {
        Self(real(std::env::temp_dir()).as_path().join("ral-nowhere"))
    }

    /// The real path of the tree's root.
    pub fn root(&self) -> &Path {
        &self.0
    }

    /// Where the `/`-rooted `spelled` lies on disk.
    pub fn path(&self, spelled: &str) -> std::path::PathBuf {
        let parts = spelled.split('/').filter(|part| !part.is_empty());
        parts.fold(self.0.clone(), |path, part| path.join(part))
    }

    /// [`Self::path`] as the text a grant or a check names it by.
    ///
    /// # Panics
    /// If the path is not UTF-8, which a tempdir's is.
    pub fn at(&self, spelled: &str) -> String {
        crate::path::utf8(&self.path(spelled))
            .expect("a test tree is UTF-8")
            .to_owned()
    }
}

/// The resolved position of an existing object.
///
/// # Panics
/// If `path` is not absolute or names nothing the walk reaches.
pub fn real(path: impl AsRef<Path>) -> crate::path::RealPath {
    let spelled =
        crate::path::LexicalPath::absolute(path.as_ref()).expect("a test names an absolute path");
    crate::path::RealPath::of(&spelled).expect("a test names what exists")
}

/// Walk an absolute path, retaining a lexical suffix for components that do not exist.
///
/// # Panics
/// If `path` is not absolute or its walk fails.
pub fn trace(path: impl AsRef<Path>) -> crate::path::Trace {
    let spelled =
        crate::path::LexicalPath::absolute(path.as_ref()).expect("a test names an absolute path");
    crate::path::walk_lenient(&spelled, crate::path::LeafMode::Follow).expect("a test path walks")
}

/// Whether `stack` lets the program at `path` run.
///
/// # Panics
/// As [`trace`].
pub fn admits_exec(
    stack: &crate::authority::policy::GrantStack,
    baseline: &crate::authority::policy::Baseline,
    path: impl AsRef<Path>,
) -> bool {
    let path = path.as_ref();
    stack.admit_name(baseline, path, &trace(path)).is_ok()
}

/// The test process's working directory, which a test shell is rooted at.
///
/// # Panics
/// If the process has none, which no test can run without.
pub fn process_cwd() -> crate::path::CwdPath {
    crate::host::cwd().expect("the test process has a working directory")
}

/// The test process's own environment, for a confined program.
#[cfg(all(test, unix))]
pub(crate) fn environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let root = crate::authority::policy::GrantStack::root();
    EnvVars::new().for_child(&process_cwd(), &root).vars()
}

/// A shell at [`process_cwd`] without environment overrides or the prelude.
pub fn core_shell() -> crate::Shell {
    crate::Shell::fresh(core_runtime().into(), process_cwd(), true)
}

/// Core builtins booted with default env vars and the prelude at [`process_cwd`].
///
/// # Panics
/// If the host's baseline does not resolve, which no test can run without.
pub fn fresh_shell() -> crate::Shell {
    crate::shell::boot::boot_shell(
        crate::io::terminal::TerminalState::default(),
        crate::shell::boot::BakedPrelude::runtime(),
        &crate::Builtins::default(),
        process_cwd(),
    )
    .expect("a test host resolves its baseline")
}

/// A [`core_shell`] whose host also declares `builtins`.
///
/// # Panics
/// If the host's baseline does not resolve, which no test can run without.
#[cfg(test)]
pub(crate) fn shell_with(builtins: &'static [crate::builtin::BuiltinEntry]) -> crate::Shell {
    crate::Builtins {
        statics: vec![builtins],
        ..crate::Builtins::default()
    }
    .shell(crate::io::terminal::TerminalState::default(), process_cwd())
    .expect("a test host resolves its baseline")
}

/// `boom`, a builtin that panics `boom`.
#[cfg(test)]
pub(crate) static BOOM: [crate::builtin::BuiltinEntry; 1] = [crate::builtin::BuiltinEntry::new(
    std::borrow::Cow::Borrowed("boom"),
    |_| crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(crate::ty::Ty::unit())),
    "test-only: panic",
    crate::builtin::BuiltinBody::Static(|_, _, _| panic!("boom")),
)];

/// A runtime without host additions.
///
/// # Panics
/// If the host's baseline does not resolve, which no test can run without.
pub fn core_runtime() -> crate::Runtime {
    crate::Builtins::default()
        .runtime(crate::io::terminal::TerminalState::default())
        .expect("a test host resolves its baseline")
}

/// What a test standing in for a trampoline refuses with.
#[cfg(all(test, unix))]
pub(crate) const REFUSAL: crate::fact::LaunchFailure =
    crate::fact::LaunchFailure::Warrant(crate::fact::WarrantFailure::MissingSeals);

/// The launch failure `why` refuses with.
///
/// # Panics
/// If `why` is no refusal, or a refusal for other than a launch failure.
#[cfg(all(test, unix))]
pub(crate) fn refusal(why: crate::process::Unstarted) -> crate::fact::LaunchFailure {
    match why {
        crate::process::Unstarted::Refused(error) => match error.reason {
            crate::fact::Reason::Launch(failure) => *failure,
            other => panic!("refused for {other:?}, not a launch failure"),
        },
        other => panic!("{other:?}, not a refusal"),
    }
}
