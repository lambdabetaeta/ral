//! Helpers shared by core's tests and by hosts' tests under `test-util`.

pub mod confinement;
pub mod deep;
pub mod subprocess;
#[cfg(all(test, unix))]
pub(crate) mod terminal;

use crate::authority::grant::freeze::{PathBase, WrittenPath};
use crate::authority::grant::value::Grant;
#[cfg(test)]
use crate::data::datum::Datum;
#[cfg(test)]
use crate::data::{FOValue, json};
use crate::environ::EnvVars;
#[cfg(test)]
use crate::fact::{DecodeFailure, JsonInputFailure};
#[cfg(test)]
use std::fmt::Debug;
use std::path::Path;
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

/// A fixed call site for fixtures that need one.
pub fn site() -> crate::source::CallSite {
    crate::source::CallSite {
        script: "test.ral".into(),
        line: 1,
        col: 1,
    }
}

/// Dynamic environment encoded without handler frames.
#[cfg(test)]
pub(crate) fn dynamic_env_datum<H>(dynamic_env: &crate::shell::runtime::DynamicEnv<H>) -> FOValue {
    dynamic_env.with_handlers(()).encode()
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

#[cfg(test)]
pub(crate) fn json_refusal<T: Datum + Debug>(bytes: &[u8]) -> DecodeFailure {
    match json::from_datum_slice::<T>(bytes).unwrap_err() {
        JsonInputFailure::Decode(error) => error,
        JsonInputFailure::Syntax(error) => panic!("expected a decode refusal, got {error:?}"),
    }
}

/// Core's schemes without host additions.
pub fn core_schemes() -> crate::typecheck::SessionSchemes {
    crate::typecheck::SessionSchemes::new(crate::HostSurface::default().manifest())
}

/// A complete rc at its declared blanks, with selected values replaced.
///
/// # Panics
/// If an override names an unknown key or repeats a key, or an rc key has no blank.
pub fn rc_source(overrides: &[(&str, &str)]) -> String {
    use crate::typecheck::table::{Form, declared};

    let table = declared(Form::Rc);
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

/// Resolve a grant, including paths that do not yet exist.
///
/// # Panics
/// If a spelling cannot be resolved.
pub fn layer(grant: Grant) -> crate::authority::policy::Grant<crate::authority::policy::Resolved> {
    decoded(grant).expect("a test grant resolves")
}

/// Resolve `grant` at [`process_cwd`] using the host's `PATH`.
///
/// # Errors
/// Grant resolution failed.
#[allow(
    clippy::needless_pass_by_value,
    reason = "tests write the grant in place"
)]
pub fn decoded(
    grant: Grant,
) -> Result<crate::authority::policy::Grant<crate::authority::policy::Resolved>, crate::error::Error>
{
    grant.resolve(
        "test grant",
        &crate::authority::grant::freeze::GrantResolver::at(EnvVars::new(), process_cwd()),
    )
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
    layers: impl IntoIterator<
        Item = crate::authority::policy::Grant<crate::authority::policy::Resolved>,
    >,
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

/// The test process's working directory, which a test shell is rooted at.
///
/// # Panics
/// If the process has none, which no test can run without.
pub fn process_cwd() -> crate::path::CwdPath {
    crate::host::cwd().expect("the test process has a working directory")
}

/// A shell at [`process_cwd`] without environment overrides or the prelude.
pub fn core_shell() -> crate::Shell {
    crate::Shell::fresh(core_runtime().into(), process_cwd(), true)
}

/// Core's surface booted with default env vars and the prelude at [`process_cwd`].
///
/// # Panics
/// If the host's baseline does not resolve, which no test can run without.
pub fn fresh_shell() -> crate::Shell {
    crate::shell::boot::boot_shell(
        crate::io::terminal::TerminalState::default(),
        crate::shell::boot::BakedPrelude::runtime(),
        &crate::HostSurface::default(),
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
    crate::HostSurface {
        statics: vec![builtins],
        ..crate::HostSurface::default()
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
    crate::HostSurface::default()
        .runtime(crate::io::terminal::TerminalState::default())
        .expect("a test host resolves its baseline")
}

/// What a test standing in for a trampoline refuses with.
#[cfg(all(test, unix))]
pub(crate) const REFUSAL: crate::fact::LaunchFailure =
    crate::fact::LaunchFailure::Warrant(crate::fact::WarrantFailure::Magic);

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

/// One `Reason` of every family, with extreme counts and non-ASCII text.
#[cfg(test)]
pub(crate) fn reason_families() -> Vec<crate::fact::Reason> {
    use crate::fact::*;
    vec![
        Reason::process("missing", Failure::NotFound),
        Reason::process(
            "denied",
            Failure::not_runnable("denied", Unrunnable::PermissionDenied),
        ),
        Reason::TimedOut,
        Reason::Cancelled,
        Reason::raised("authored failure"),
        Reason::Denied(Box::new(Denial::exec_run(
            "git".into(),
            Withholding::MissingAllowance(SingleOrNested::Nested),
        ))),
        Reason::Io(Box::new(IoFailure {
            operation: IoOperation::Read,
            subject: IoSubject::Path(crate::text::quote_native(std::ffi::OsStr::new("input"))),
            cause: IoCause::new(IoLeaf::Torn),
        })),
        Reason::Invalid(Box::new(
            InvalidFailure::new("test".into(), InvalidCause::Empty).index(u64::MAX.into()),
        )),
        Reason::Evaluation(Box::new(EvalFailure::MissingBinding("binding".into()))),
        Reason::Evaluation(Box::new(EvalFailure::WithheldHandle(
            "parent worker".into(),
        ))),
        Reason::State(Box::new(StateFailure::CaptureLimit(u64::MAX.into()))),
        Reason::Launch(Box::new(LaunchFailure::BatchImage("build.cmd".into()))),
        Reason::Protocol(Box::new(ProtocolFailure::UnknownDefinition(
            "example".into(),
        ))),
        Reason::host(&TestCause::Plain("plain host failure".into())),
        Reason::Invariant(Box::new(InvariantFailure::UnappliedFunction)),
        Reason::host(&TestCause::Advised {
            message: "host failure with unicode ß".into(),
            advice: vec!["first host advice".into(), "second host advice".into()],
        }),
        Reason::Invalid(Box::new(
            InvalidFailure::new(
                "load-plugin".into(),
                DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::Map),
                    found: Found::Int(7),
                },
            )
            .field("zoxide"),
        )),
    ]
}
