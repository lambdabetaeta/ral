//! Boot a host shell. The host's build script writes the blob from
//! [`bake_prelude`] to `OUT_DIR`; [`baked_prelude!`](crate::baked_prelude)
//! embeds it. Tests can use `BakedPrelude::runtime`.

use crate::authority::policy::Baseline;
use crate::builtin::{BuiltinEntry, BuiltinTable, Set, language_constants};
use crate::environ::EnvVars;
use crate::error::Error;
use crate::io::Source;
use crate::io::terminal::TerminalState;
use crate::ir::{CompKind, Phrase, Toplevel};
use crate::path::CwdPath;
use crate::shell::evaluator::{Mode, run_phrases};
use crate::shell::runtime::{Env, Mooring, PreludeMap, Runtime, Shell};
use crate::site::{Silent, site};
use crate::typecheck::Manifest;
use std::sync::{Arc, OnceLock};

/// A baked prelude. Decode the annotated [`Toplevel`] on first access and
/// [share](Self::seat) the evaluated bindings across runtimes using this bake.
pub struct BakedPrelude {
    ir: &'static [u8],
    comp: OnceLock<Arc<Toplevel>>,
    map: OnceLock<Arc<PreludeMap>>,
}

impl BakedPrelude {
    /// Wrap the embedded postcard blob. Can be used in a `static`.
    pub const fn from_blob(ir: &'static [u8]) -> Self {
        Self {
            ir,
            comp: OnceLock::new(),
            map: OnceLock::new(),
        }
    }

    /// The annotated prelude toplevel.
    ///
    /// # Panics
    /// Panics if the embedded IR blob fails to deserialize.
    pub fn comp(&self) -> &Arc<Toplevel> {
        self.comp.get_or_init(|| {
            Arc::new(postcard::from_bytes(self.ir).expect("prelude IR deserialization failed"))
        })
    }

    /// Install the prelude tier in `runtime`. Evaluate it once per bake on a
    /// core-only shell and share the resulting bindings.
    ///
    /// # Panics
    /// Panics if the prelude fails to decode or evaluate, or if the process
    /// has no working directory.
    pub fn seat(&self, runtime: &mut Runtime) {
        let map = self.map.get_or_init(|| self.evaluate(runtime.baseline()));
        Arc::make_mut(&mut runtime.sig).install_prelude(Arc::clone(map));
    }

    /// Evaluate on a core-only shell using the receiving runtime's baseline.
    fn evaluate(&self, baseline: &Baseline) -> Arc<PreludeMap> {
        let cwd =
            crate::host::cwd().expect("the prelude runs in a process with a working directory");
        // The checked prelude only closes values, so it can run with empty stdin.
        let runtime = HostSurface::default().install(Runtime::bare_on(
            baseline.clone(),
            TerminalState::default(),
            Source::Empty,
        ));
        let mut shell = Shell::fresh(runtime.into(), cwd, false);
        let ran = run_phrases(
            self.comp(),
            Env::new(),
            Mode::Local,
            &Mooring::adrift(),
            &mut shell,
        );
        if let Err(brk) = ran.outcome {
            panic!("the prelude failed to run: {brk}");
        }
        Arc::new(
            ran.env
                .iter()
                .map(|(name, binding)| (name.to_string(), binding.clone()))
                .collect(),
        )
    }

    /// The prelude baked at runtime from core's own source, for a test binary
    /// with no build-time blob, once per process.
    #[cfg(any(test, feature = "test-util"))]
    pub fn runtime() -> &'static Self {
        static RUNTIME: OnceLock<BakedPrelude> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            let this = Self::from_blob(&[]);
            let _ = this.comp.set(Arc::new(bake()));
            this
        })
    }
}

/// Parse, elaborate and check `prelude.ral` against core's manifest alone,
/// and vet its shape.
///
/// # Panics
/// Panics if the embedded `prelude.ral` fails to parse, elaborate, or
/// type-check, or has a phrase of the wrong shape.
fn bake() -> Toplevel {
    let ast = crate::syntax::parser::parse(include_str!("prelude.ral"))
        .unwrap_or_else(|e| panic!("prelude parse error: {e}"));
    let top = crate::elaborator::elaborate(&ast, [], None, &mut crate::compile::no_modules)
        .map_err(crate::compile::CompileError::from)
        .unwrap_or_else(|e| panic!("prelude elaborate error: {e}"));
    let annotated = crate::bake_prelude(&top, &HostSurface::default().manifest());
    validate_prelude_shape(&annotated);
    annotated
}

/// Require every phrase to be a `Define` of `Return(V)`. Child engines resolve
/// prelude references by name, so closing these values must be independent of
/// process state.
///
/// # Panics
/// If any phrase fails the shape check.
fn validate_prelude_shape(top: &Toplevel) {
    for phrase in &top.phrases {
        let Phrase::Define { comp, schemes, .. } = &phrase.item else {
            panic!(
                "prelude phrase must be a `Define`, found {}",
                describe_phrase(&phrase.item)
            );
        };
        if !matches!(comp.item, CompKind::Return(_)) {
            let names: Vec<&str> = schemes.iter().map(|(name, _)| name.as_ref()).collect();
            panic!(
                "prelude binding `{}` is computed at boot ({}), so it could differ between \
                 processes; bind a value or a thunk",
                names.join(", "),
                describe_comp(&comp.item),
            );
        }
    }
}

/// A phrase's shape, named for [`validate_prelude_shape`]'s message.
fn describe_phrase(phrase: &Phrase) -> &'static str {
    match phrase {
        Phrase::Define { .. } => "a `Define`",
        Phrase::Run(_) => "a bare statement",
    }
}

/// A computation's shape, named for [`validate_prelude_shape`]'s message.
fn describe_comp(kind: &CompKind) -> &'static str {
    match kind {
        CompKind::If { .. } => "`if …`",
        CompKind::Case { .. } => "`case …`",
        CompKind::Tilde(_) => "a `~` path",
        CompKind::App { .. } => "a call",
        CompKind::Exec(_) => "a command",
        CompKind::Bind { .. } => "`to`",
        CompKind::Seq { .. } => "a sequence",
        CompKind::Force(_) => "`force`",
        _ => "a computation",
    }
}

/// Embed the blob from [`bake_prelude`] at `prelude_baked.bin` in the calling
/// crate's `OUT_DIR`.
#[macro_export]
macro_rules! baked_prelude {
    () => {
        $crate::shell::boot::BakedPrelude::from_blob(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/prelude_baked.bin"
        )))
    };
}

/// A host's builtin surface beyond [`CORE_SETS`](crate::shell::builtins::CORE_SETS).
///
/// Used for runtime boot ([`Self::shell`], [`boot_shell`]) and shell-free
/// typechecking ([`Self::manifest`]). The default adds no host builtins.
#[derive(Default)]
pub struct HostSurface {
    pub statics: Vec<&'static [BuiltinEntry]>,
    /// Sets a host built at run time, closing over its own state.
    pub captured: Vec<Arc<[BuiltinEntry]>>,
}

impl HostSurface {
    /// Core sets, then static and captured host sets.
    fn sets(&self) -> impl Iterator<Item = Set> + '_ {
        crate::shell::builtins::CORE_SETS
            .into_iter()
            .chain(self.statics.iter().copied())
            .map(Set::Static)
            .chain(self.captured.iter().cloned().map(Set::Captured))
    }

    /// Core plus every set here, bodies and all.
    ///
    /// # Panics
    /// Panics if a name here collides with a core builtin or repeats.
    pub fn builtin_table(&self) -> BuiltinTable {
        let mut table = BuiltinTable::default();
        for set in self.sets() {
            table.install(set);
        }
        table
    }

    /// The checker's Σ for this surface, including a shell-free prelude bake.
    pub fn manifest(&self) -> Manifest {
        self.builtin_table().manifest().clone()
    }

    /// Construct a runtime with core and host builtins but no prelude.
    ///
    /// # Errors
    /// [`Runtime::bare`]'s: the host's baseline or stdin cannot be acquired.
    ///
    /// # Panics
    /// Panics if a name here collides with a core builtin or repeats.
    pub fn runtime(&self, terminal: TerminalState) -> Result<Runtime, Error> {
        Runtime::bare(terminal).map(|bare| self.install(bare))
    }

    /// `runtime` with core and this surface installed in it.
    ///
    /// # Panics
    /// Panics if a name here collides with a core builtin or repeats.
    pub(crate) fn install(&self, mut runtime: Runtime) -> Runtime {
        for set in self.sets() {
            runtime.install_set(&set);
        }
        // Language-given names live in Σ, ahead of the prelude.
        Arc::make_mut(&mut runtime.sig).install_natives(language_constants());
        runtime
    }

    /// Construct a shell at `cwd` with core and host builtins, an empty
    /// environment overlay, and no prelude.
    ///
    /// # Errors
    /// As [`runtime`](Self::runtime).
    ///
    /// # Panics
    /// Panics if a name here collides with a core builtin or repeats.
    pub fn shell(&self, terminal: TerminalState, cwd: CwdPath) -> Result<Shell, Error> {
        Ok(Shell::fresh(self.runtime(terminal)?.into(), cwd, true))
    }
}

/// Install core and host builtins, then the prelude.
///
/// # Errors
/// [`HostSurface::runtime`]'s.
///
/// # Panics
/// Panics if a name in `surface` collides with a core builtin or repeats
/// within the surface.
pub fn boot_runtime(
    terminal: TerminalState,
    prelude: &BakedPrelude,
    surface: &HostSurface,
) -> Result<Runtime, Error> {
    let mut runtime = surface.runtime(terminal)?;
    prelude.seat(&mut runtime);
    Ok(runtime)
}

/// Start a shell at `cwd` with [`boot_runtime`] and a host-seeded environment.
/// The caller handles terminal I/O, output capture, watchdogs, grants, and rc files.
///
/// # Errors
/// As [`boot_runtime`].
///
/// # Panics
/// As [`boot_runtime`].
pub fn boot_shell(
    terminal: TerminalState,
    prelude: &BakedPrelude,
    surface: &HostSurface,
    cwd: CwdPath,
) -> Result<Shell, Error> {
    let mut shell = Shell::fresh(boot_runtime(terminal, prelude, surface)?.into(), cwd, true);
    seed_host_env(&mut shell);
    Ok(shell)
}

/// Seed selected host variables and platform facts into the shell's `env`.
/// Increment `SHLVL`; apply defaults only to variables with configured
/// fallbacks. [`EnvVars::for_child`] supplies `PWD` from the shell's cwd.
///
/// # Panics
/// Panics if the fixed seed list includes a reserved name.
pub fn seed_host_env(shell: &mut Shell) {
    let user = site!(Silent::HostEnvSeed, crate::host::user());
    let shlvl = crate::host::var("SHLVL")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
        .saturating_add(1);
    let base = [
        ("HOME", site!(Silent::HostEnvSeed, crate::host::home())),
        ("USER", user.clone()),
        (
            "PATH",
            inherited("PATH", || {
                Some(if cfg!(windows) {
                    "C:\\Windows\\System32;C:\\Windows;C:\\Windows\\System32\\Wbem".into()
                } else {
                    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()
                })
            }),
        ),
        ("SHELL", crate::host::var("SHELL")),
        ("TERM", inherited("TERM", || Some("xterm-256color".into()))),
        ("LANG", inherited("LANG", || Some("C.UTF-8".into()))),
        ("LOGNAME", inherited("LOGNAME", || user.clone())),
    ];
    let forwarded = [
        "TMUX",
        "TMUX_PANE",
        "STY",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
    ]
    .map(|key| (key, crate::host::var(key)));
    let facts = [
        ("OS_NAME", std::env::consts::OS.to_string()),
        ("OS_ARCH", std::env::consts::ARCH.to_string()),
        ("OS_FAMILY", std::env::consts::FAMILY.to_string()),
        ("SHLVL", shlvl.to_string()),
    ];
    let seeded = EnvVars::from_pairs(
        base.into_iter()
            .chain(forwarded)
            .filter_map(|(key, value)| Some((key, value?)))
            .chain(facts),
    )
    .expect("no seeded name is reserved");
    shell.dynamic_env.overlay_env(&seeded);
}

/// Default only if `key` is unset. Leave non-UTF-8 values out of the overlay
/// so children inherit the original bytes.
fn inherited(key: &str, default: impl FnOnce() -> Option<String>) -> Option<String> {
    match crate::host::var_os(key) {
        None => default(),
        Some(v) => v.into_string().ok(),
    }
}

/// Produce the postcard blob for [`baked_prelude!`](crate::baked_prelude).
/// The baker and reader must use the same IR schema.
///
/// # Panics
/// Panics if parsing, elaboration, type checking, shape checking, or
/// serialisation fails.
pub fn bake_prelude() -> Vec<u8> {
    postcard::to_allocvec(&bake()).expect("prelude IR serialization failed")
}

#[cfg(test)]
mod tests {
    use super::{BakedPrelude, HostSurface, validate_prelude_shape};
    use crate::host::test_support::with_var;
    use crate::io::terminal::TerminalState;
    use crate::shell::runtime::Runtime;
    use std::sync::Arc;

    #[test]
    fn shell_has_no_default() {
        with_var("SHELL", None, || {
            let mut shell = crate::test_helper::core_shell();
            super::seed_host_env(&mut shell);
            assert!(shell.dynamic_env.env_overrides.get("SHELL").is_none());
        });
    }

    /// Compile `src` without the prelude shape check to test `seat` directly.
    fn baked(src: &str) -> BakedPrelude {
        let ast = crate::syntax::parser::parse(src).expect("parse");
        let top = crate::elaborator::elaborate(&ast, [], None, &mut crate::compile::no_modules)
            .expect("elaborate");
        let this = BakedPrelude::from_blob(&[]);
        let annotated = crate::bake_prelude(&top, &HostSurface::default().manifest());
        let _ = this.comp.set(Arc::new(annotated));
        this
    }

    /// Evaluated bindings are cached per bake.
    #[test]
    fn two_bakes_seat_two_preludes() {
        let (first, second) = (baked("let only_first = 1"), baked("let only_second = 2"));
        let bare = || Runtime::bare(TerminalState::default()).expect("a host baseline");
        let (mut a, mut b) = (bare(), bare());
        first.seat(&mut a);
        second.seat(&mut b);
        assert!(a.sig.prelude_binding("only_first").is_some());
        assert!(a.sig.prelude_binding("only_second").is_none());
        assert!(b.sig.prelude_binding("only_first").is_none());
        assert!(b.sig.prelude_binding("only_second").is_some());
    }

    #[test]
    #[should_panic(expected = "the prelude failed to run: exit 3")]
    fn a_prelude_that_fails_to_run_panics() {
        let mut bare = Runtime::bare(TerminalState::default()).expect("a host baseline");
        baked("exit 3").seat(&mut bare);
    }

    /// A prelude phrase whose RHS is computed at boot — an `if`, here — fails
    /// the bake, naming the bound name.
    #[test]
    #[should_panic(expected = "prelude binding `x` is computed at boot")]
    fn non_return_prelude_binding_fails_the_bake() {
        let ast =
            crate::syntax::parser::parse("let x = if !{_ansi-ok} { return 1 } else { return 2 }")
                .expect("parse");
        let top = crate::elaborator::elaborate(&ast, [], None, &mut crate::compile::no_modules)
            .expect("elaborate");
        let annotated = crate::bake_prelude(&top, &HostSurface::default().manifest());
        validate_prelude_shape(&annotated);
    }

    /// A prelude phrase whose RHS is `Return(V)` — a literal or a thunk —
    /// passes the bake.
    #[test]
    fn return_prelude_binding_passes_the_bake() {
        let ast =
            crate::syntax::parser::parse("let x = 1\nlet f = { |y| return $y }").expect("parse");
        let top = crate::elaborator::elaborate(&ast, [], None, &mut crate::compile::no_modules)
            .expect("elaborate");
        let annotated = crate::bake_prelude(&top, &HostSurface::default().manifest());
        validate_prelude_shape(&annotated);
    }
}
