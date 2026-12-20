//! RC file discovery, parsing, and application.
//!
//! An rc file ends in a value of the rc's type, a record of all twelve keys
//! (SPEC §15.3), so every shape is guaranteed.  [`RcPlan::decode`] checks the
//! domains the type cannot, and the installation gates.
//!
//! The rc is a plan, judged whole, then committed: `decode`, and
//! [`install::vet`] over the `plugins:` manifests, make every fallible
//! judgement reading the shell only, so a refused rc has changed nothing;
//! `apply` then commits the settings, then each plugin.  All of it runs
//! engine-side, inside the boot hook; the host is told only the
//! [`RcSettings`] its frontend needs, and each plugin's manifest.

pub(super) mod source;

use ral_core::environ::EnvVars;
use ral_core::errln;
use ral_core::io::ansi::named_color;
use ral_core::own::UserFile;
use ral_core::path::{XdgKind, shown};
use ral_core::shell::load::Staged;
use ral_core::shell::runtime::{
    DefaultPolicy, HandlerEntry, Hook, HookName, HookSig, Mooring, Settled,
};
use ral_core::text::code;
use ral_core::{MapRef, RegisterError, Shell, Value, View, io::terminal};

use super::install;
use crate::protocol::rc::{Keymap, OutputTheme, RcSettings, Surface};
use crate::protocol::{PROMPT_HOOK, STARTUP_HOOK};

// ── Default RC skeleton ──────────────────────────────────────────────────

const DEFAULT_RC: &str = "\
# ~/.config/ral/rc: ral shell configuration
# Write every key. `inherit keeps the current value; `set v replaces it.
return [
    umask: `inherit, # Set octal permission bits, e.g. `set '022'.
    limits: [open-files: `inherit, core-bytes: `inherit, stack-bytes: `inherit], # Child soft limits.
    env: [:], # Export variables, e.g. [:, EDITOR: vim].
    prompt: `inherit, # Set a block returning the prompt, e.g. `set { return '❯ ' }.
    handlers: [:], # Command handlers, e.g. [:, ll: { |args| ls -lh ...$args }].
    edit-mode: emacs, # emacs or vi.
    bell: false, # Ring on readline errors.
    surface: readline, # readline or minimal; the command-line flag wins.
    recursion-limit: `inherit, # Set a positive machine-frame limit.
    plugins: [], # Manifests: let _p = use xdg:config/ral/plugins/p.ral above, then !{$_p[plugin] [:]}.
    startup: `inherit, # Set a block to run once before the first prompt.
    theme: [value-prefix: `inherit, value-color: `inherit], # Set text and a colour name or none.
]
";

// ── RC config: decoded, then committed ───────────────────────────────────

/// A bad value refuses the whole rc before anything is applied.
fn refuse(reason: impl std::fmt::Display) -> String {
    not_applied(format!("rc: {reason}"))
}

/// [`refuse`], for a refusal already labelled `rc`.
fn not_applied(refusal: impl std::fmt::Display) -> String {
    format!("{refusal}. The rc was not applied; the shell started with defaults.")
}

/// A setting's payload, or `None` for `` `inherit ``.
fn decode_setting(value: &Value) -> Option<&Value> {
    match value.view() {
        View::Variant { label, .. } if label.as_ref() == "inherit" => None,
        View::Variant { label, payload } if label.as_ref() == "set" => Some(payload),
        _ => unreachable!("the rc's type holds every setting (SPEC §15.3)"),
    }
}

/// A fully judged rc: every field already has its final shape and every hook
/// and handler has been vetted, so [`Self::apply`] refuses only a shell that
/// is not the session, before committing anything.
#[derive(Default)]
pub(crate) struct RcPlan {
    settings: RcSettings,
    stack_limit: Option<usize>,
    #[cfg(unix)]
    umask: Option<rustix::fs::Mode>,
    child_limits: ral_core::process::ChildLimits,
    env: EnvVars,
    handlers: Vec<HandlerEntry>,
    hooks: Vec<(HookName, Hook)>,
}

impl RcPlan {
    /// Judge the settings; the `plugins:` manifests are [`install::vet`]'s.
    pub(crate) fn decode(pairs: MapRef<'_>) -> Result<Self, String> {
        let mut plan = Self::default();
        for (key, value) in pairs.iter() {
            let value = match key {
                "umask" | "recursion-limit" | "prompt" | "startup" => decode_setting(value),
                _ => Some(value),
            };
            let Some(value) = value else {
                continue;
            };
            match (key, value.view()) {
                #[cfg(windows)]
                ("umask", _) => return Err(refuse("'umask' is not supported on Windows")),
                #[cfg(unix)]
                ("umask", View::String(s)) => plan.umask = Some(decode_umask(s)?),
                ("limits", View::Map(m)) => plan.child_limits = decode_limits(m)?,
                ("env", _) => {
                    plan.env = value
                        .read_env("rc")
                        .map_err(|e| not_applied(e.describe()))?;
                }
                ("plugins", _) => {}
                ("theme", View::Map(m)) => {
                    plan.settings.theme = decode_theme(m).map_err(refuse)?;
                }
                ("handlers", View::Map(m)) => {
                    plan.handlers = m
                        .iter()
                        .map(|(name, f)| {
                            HandlerEntry::vet(name.to_string(), f.clone())
                                .map_err(|e| refuse(format!("handler '{name}': {}", e.describe())))
                        })
                        .collect::<Result<_, _>>()?;
                }
                ("edit-mode", View::String(s)) => {
                    plan.settings.edit_mode = match s.to_ascii_lowercase().as_str() {
                        "vi" => Keymap::Vi,
                        "emacs" => Keymap::Emacs,
                        _ => {
                            return Err(refuse(format!(
                                "'edit-mode' must be 'emacs' or 'vi'; got '{s}'"
                            )));
                        }
                    }
                }
                ("bell", View::Bool(b)) => plan.settings.bell = b,
                ("surface", View::String(s)) => {
                    plan.settings.surface = <Surface as clap::ValueEnum>::from_str(s, true)
                        .map_err(|_| {
                            refuse(format!("'surface' must be minimal or readline; got '{s}'"))
                        })?;
                }
                ("recursion-limit", View::Int(n)) => {
                    plan.stack_limit =
                        Some(usize::try_from(n).ok().filter(|&n| n > 0).ok_or_else(|| {
                            refuse(format!("'recursion-limit' must be positive; got {n}"))
                        })?);
                }
                ("prompt", _) => {
                    let policy = DefaultPolicy::denied_capture();
                    plan.hooks.push(block_hook(PROMPT_HOOK, value, policy)?);
                    plan.settings.prompt = true;
                }
                ("startup", _) => {
                    let policy = DefaultPolicy::denied();
                    plan.hooks.push(block_hook(STARTUP_HOOK, value, policy)?);
                    plan.settings.startup = true;
                }
                _ => unreachable!("the rc's type holds every key (SPEC §15.3)"),
            }
        }
        Ok(plan)
    }

    /// Commit the plan, with the rc's `let`s, `scope`, then install
    /// `plugins`, as [`install::vet`] judged the rc's manifests, under
    /// `mooring`.  The one refusal (a non-session shell) comes before
    /// anything is committed; after it, only the host may refuse a plugin,
    /// which [`install::commit`] reports.
    pub(crate) fn apply(
        self,
        scope: Staged,
        plugins: Vec<install::Plugin>,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<RcSettings> {
        shell
            .set_hooks(self.hooks)
            .map_err(RegisterError::into_error)?;
        scope.publish(shell);
        #[cfg(unix)]
        if let Some(mask) = self.umask {
            rustix::process::umask(mask);
        }
        shell.set_child_limits(self.child_limits);
        shell.overlay_env(&self.env);
        for entry in self.handlers {
            shell.commit_handler(entry);
        }
        if let Some(n) = self.stack_limit {
            shell.set_stack_limit(n);
        }
        install::commit(plugins, mooring, shell)?;
        Ok(self.settings)
    }
}

/// The rc's `` `set `` block for `hook`, vetted as that session hook; the
/// rc's key and the hook's name are one word.
fn block_hook(
    hook: &str,
    block: &Value,
    policy: DefaultPolicy,
) -> Result<(HookName, Hook), String> {
    let name = HookName::session(hook);
    Hook::vet(&name, block.clone(), HookSig::Block, policy)
        .map(|vetted| (name, vetted))
        .map_err(|e| refuse(format!("'{hook}': {e}")))
}

/// Decode a checked rc theme table. `inherit` keeps the built-in value;
/// `set` takes text, with a colour name or `none` for `value-color`.
fn decode_theme(pairs: MapRef<'_>) -> Result<OutputTheme, String> {
    let mut theme = OutputTheme::default();
    for (k, v) in pairs.iter() {
        let Some(value) = decode_setting(v) else {
            continue;
        };
        match (k, value.view()) {
            ("value-prefix", View::String(s)) => theme.value_prefix = s.to_string(),
            ("value-color", View::String(s)) if s.eq_ignore_ascii_case("none") => {
                theme.value_color = None;
            }
            ("value-color", View::String(s)) => {
                let color = named_color(s.as_str()).map(str::to_owned).ok_or_else(|| {
                    format!(
                        "{} must be one of black, red, green, \
                         yellow, blue, magenta, cyan, white, or none; got '{s}'",
                        code("theme.value-color")
                    )
                })?;
                theme.value_color = Some(color);
            }
            _ => unreachable!("the rc's type holds every theme key (SPEC §15.3)"),
        }
    }
    Ok(theme)
}

#[cfg(unix)]
fn decode_umask(s: &str) -> Result<rustix::fs::Mode, String> {
    let invalid = || {
        refuse(format!(
            "'umask' must be octal digits such as '077' or '0022'; got '{s}'"
        ))
    };
    ((1..=4).contains(&s.len()) && s.bytes().all(|b| (b'0'..=b'7').contains(&b)))
        .then_some(s)
        .and_then(|s| rustix::fs::RawMode::from_str_radix(s, 8).ok())
        .filter(|&mask| mask <= 0o777)
        .map(rustix::fs::Mode::from_raw_mode)
        .ok_or_else(invalid)
}

fn decode_limits(map: MapRef<'_>) -> Result<ral_core::process::ChildLimits, String> {
    let mut limits = ral_core::process::ChildLimits::default();
    for (key, value) in map.iter() {
        let Some(value) = decode_setting(value) else {
            continue;
        };
        let View::Int(limit) = value.view() else {
            unreachable!("the rc's type holds every limit (SPEC §15.3)")
        };
        set_limit(&mut limits, key, limit)?;
    }
    Ok(limits)
}

#[cfg(unix)]
fn set_limit(
    limits: &mut ral_core::process::ChildLimits,
    key: &str,
    value: i64,
) -> Result<(), String> {
    let limit = ral_core::process::ChildLimit::ALL
        .into_iter()
        .find(|limit| limit.name == key)
        .expect("the checker admits only limits' keys (SPEC §15.3)");
    let value = u64::try_from(value).map_err(|_| {
        refuse(format!(
            "{} must be non-negative; got {value}",
            code(&format!("limits.{key}"))
        ))
    })?;
    if let Some(hard) = rustix::process::getrlimit(limit.resource).maximum
        && value > hard
    {
        return Err(refuse(format!(
            "{} exceeds ral's hard limit of {hard}; got {value}",
            code(&format!("limits.{key}"))
        )));
    }
    *(limit.slot)(limits) = Some(value);
    Ok(())
}

#[cfg(windows)]
fn set_limit(
    _limits: &mut ral_core::process::ChildLimits,
    key: &str,
    value: i64,
) -> Result<(), String> {
    Err(refuse(format!(
        "{} is not supported on Windows (got {value})",
        code(&format!("limits.{key}"))
    )))
}

// ── Config file locations ────────────────────────────────────────────────

/// The rc's text and where it is: the first candidate that holds one, else the
/// skeleton, written where nothing stands at the XDG name.  `None` where
/// neither: no place for the skeleton, or something at its name that is the
/// user's.
pub(super) fn rc() -> Option<(UserFile, String)> {
    // No config base is no config directory: the rc is then `~/.ralrc` or none.
    let xdg = UserFile::xdg("ral", XdgKind::Config, "rc").ok();
    for candidate in xdg.iter().cloned().chain(UserFile::home(".ralrc")) {
        match candidate.read() {
            Ok(Some(text)) => return Some((candidate, text)),
            Ok(None) => {}
            // A dangling link, say: the next candidate is tried.
            Err(e) => terminal::cmd_error("ral", &e.to_string()),
        }
    }
    let xdg = xdg?;
    match xdg.seed(DEFAULT_RC) {
        Ok(true) => {
            errln!("note: created {}", shown(xdg.path()));
            Some((xdg, DEFAULT_RC.into()))
        }
        Ok(false) => None,
        Err(e) => {
            errln!("ral: warning: {e}");
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    use ral_core::fact::{InvalidCause, Reason};
    use ral_core::io::ansi::YELLOW;
    use ral_core::shell::runtime::Break;
    use ral_core::test_helper::rc_source;
    use ral_core::typecheck::Form;
    use ral_core::typecheck::table::THEME;

    fn prelude_shell() -> Shell {
        Shell::fresh(
            crate::testkit::prelude_runtime().into(),
            ral_core::test_helper::process_cwd(),
            true,
        )
    }

    /// The rc `rc_src`, checked and run on `shell`: its staged `let`s and
    /// its record.
    fn rc_map(shell: &mut Shell, rc_src: &str) -> (Staged, Value) {
        let (scope, value) = ral_core::shell::load::stage_session(
            &Mooring::adrift(),
            shell,
            rc_src,
            &ral_core::source::SourceOrigin::named("rc.ral"),
            Some(ral_core::typecheck::table::declared(Form::Rc)),
        )
        .expect("test rc checks and evaluates");
        assert!(matches!(value.view(), View::Map(_)), "a written record");
        (scope, value)
    }

    fn decode(pairs: &Value) -> Result<RcPlan, String> {
        RcPlan::decode(pairs.as_map("test rc").expect("a written record"))
    }

    /// Decode then commit, as the boot hook does.
    fn commit(
        (scope, pairs): (Staged, Value),
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Result<RcSettings, String> {
        let plan = decode(&pairs)?;
        Ok(plan
            .apply(scope, Vec::new(), mooring, shell)
            .expect("a test shell is a session"))
    }

    /// Evaluate `rc_src`, apply it through `RcPlan`, and return the
    /// resulting shell and settings.  Registers the baked prelude so the rc
    /// sees the environment it sees at real startup.
    fn apply_rc_inner(rc_src: &str) -> (Shell, RcSettings) {
        let mut shell = prelude_shell();
        let rc = rc_map(&mut shell, rc_src);
        let settings =
            commit(rc, &Mooring::adrift(), &mut shell).expect("test rc must satisfy the keyset");
        (shell, settings)
    }

    fn apply_rc(rc_src: &str) -> Shell {
        apply_rc_inner(rc_src).0
    }

    #[test]
    fn default_rc_writes_every_declared_blank_and_checks_clean() {
        let fields = DEFAULT_RC
            .lines()
            .filter_map(|line| {
                line.split('#')
                    .next()?
                    .trim()
                    .strip_suffix(',')?
                    .split_once(": ")
            })
            .collect::<Vec<_>>();
        let table = ral_core::typecheck::table::declared(Form::Rc);
        assert_eq!(fields.len(), table.keys.len());
        for key in table.keys {
            let (_, value) = fields
                .iter()
                .find(|(label, _)| *label == key.label)
                .expect("the skeleton writes every rc key");
            assert_eq!(Some(*value), key.blank, "{}", key.label);
        }
        let mut shell = prelude_shell();
        let (_, skeleton) = rc_map(&mut shell, DEFAULT_RC);
        let (_, blanks) = rc_map(&mut shell, &rc_source(&[]));
        assert_eq!(skeleton, blanks);
        assert!(decode(&skeleton).is_ok());
    }

    #[test]
    fn inherit_keeps_recursion_limit_and_builtin_hooks() {
        let (shell, settings) = apply_rc_inner(&rc_source(&[]));
        assert_eq!(
            shell.stack_limit(),
            ral_core::shell::runtime::DEFAULT_STACK_LIMIT
        );
        assert!(!settings.startup);
        assert!(!shell.has_hook(&HookName::session("prompt")));
        assert!(!shell.has_hook(&HookName::session("startup")));

        let mut shell = prelude_shell();
        shell.set_stack_limit(321);
        let rc = rc_map(&mut shell, &rc_source(&[]));
        commit(rc, &Mooring::adrift(), &mut shell).unwrap();
        assert_eq!(
            shell.stack_limit(),
            321,
            "inherit keeps the command-line limit"
        );
    }

    #[test]
    fn prompt_and_startup_set_install_hooks() {
        let (shell, settings) = apply_rc_inner(&rc_source(&[
            ("prompt", "`set { return 'custom> ' }"),
            ("startup", "`set { return () }"),
        ]));
        assert!(settings.startup);
        assert!(shell.has_hook(&HookName::session("prompt")));
        assert!(shell.has_hook(&HookName::session("startup")));
    }

    #[test]
    fn the_prompt_setting_holds_exactly_when_the_rc_sets_a_prompt() {
        let prompt = |entries: &[(&str, &str)]| apply_rc_inner(&rc_source(entries)).1.prompt;
        assert!(!prompt(&[]));
        assert!(!prompt(&[("prompt", "`inherit")]));
        assert!(prompt(&[("prompt", "`set { return 'custom> ' }")]));
        assert!(!prompt(&[("startup", "`set { return () }")]));
    }

    #[test]
    fn limits_inherit_leaves_child_limits_unchanged() {
        let mut shell = prelude_shell();
        let (_, pairs) = rc_map(&mut shell, &rc_source(&[]));
        let plan = decode(&pairs).unwrap();
        assert_eq!(plan.child_limits, ral_core::process::ChildLimits::default());
    }

    #[cfg(unix)]
    #[test]
    fn umask_inherit_leaves_the_process_mask_and_set_decodes_it() {
        let mut shell = prelude_shell();
        let (_, pairs) = rc_map(&mut shell, &rc_source(&[]));
        assert!(decode(&pairs).unwrap().umask.is_none());
        let (_, pairs) = rc_map(&mut shell, &rc_source(&[("umask", "`set '022'")]));
        let plan = decode(&pairs).unwrap();
        assert_eq!(plan.umask.unwrap().as_raw_mode(), 0o22);
        let (_, error) = apply_to_fresh_env_rejected(&[("umask", "`set '888'")]);
        assert!(error.contains("octal digits"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_refuses_only_explicit_umask_and_limits() {
        for (key, value) in [
            ("umask", "`set '022'"),
            (
                "limits",
                "[open-files: `set 64, core-bytes: `inherit, stack-bytes: `inherit]",
            ),
        ] {
            let (_, error) = apply_to_fresh_env_rejected(&[(key, value)]);
            assert!(
                error.contains(key) && error.contains("not supported on Windows"),
                "{error}"
            );
        }
    }

    /// rc `recursion-limit:` overrides the default on the shell.
    #[test]
    fn rc_recursion_limit_applied() {
        let shell = apply_rc(&rc_source(&[("recursion-limit", "`set 256")]));
        assert_eq!(shell.stack_limit(), 256);
    }

    /// Zero refuses the whole rc rather than disabling the cap.
    #[test]
    fn rc_recursion_limit_zero_rejected() {
        let (shell, err) = apply_to_fresh_env_rejected(&[("recursion-limit", "`set 0")]);
        assert_eq!(
            shell.stack_limit(),
            ral_core::shell::runtime::DEFAULT_STACK_LIMIT
        );
        assert!(err.contains("recursion-limit") && err.contains("not applied"));
    }

    // ── RcPlan: values and handlers ───────────────────────────────

    /// A checked rc can still fail value validation without changing the shell.
    fn apply_to_fresh_env_rejected(overrides: &[(&str, &str)]) -> (Shell, String) {
        let mut shell = prelude_shell();
        let rc = rc_map(&mut shell, &rc_source(overrides));
        let Err(err) = commit(rc, &Mooring::adrift(), &mut shell) else {
            panic!("test rc must fail its contract");
        };
        (shell, err)
    }

    /// Apply an rc map and return the resolved [`Surface`] (the default
    /// when the rc does not set one).
    fn apply_rc_surface(rc_src: &str) -> Surface {
        apply_rc_inner(rc_src).1.surface
    }

    /// rc `surface:` selects the frontend, case-insensitively.
    #[test]
    fn rc_surface_selects_frontend() {
        assert_eq!(
            apply_rc_surface(&rc_source(&[("surface", "'minimal'")])),
            Surface::Minimal
        );
        assert_eq!(
            apply_rc_surface(&rc_source(&[("surface", "'Readline'")])),
            Surface::Readline
        );
    }

    #[cfg(unix)]
    #[test]
    fn umask_accepts_only_permission_bits_as_octal_digits() {
        for (text, mask) in [("0", 0), ("077", 0o77), ("0022", 0o22), ("777", 0o777)] {
            assert_eq!(decode_umask(text).unwrap().as_raw_mode(), mask);
        }
        for text in [
            "", "+077", "-1", "8", " 077", "077 ", "00000", "1000", "7777",
        ] {
            let error = decode_umask(text).unwrap_err();
            assert!(error.contains("octal digits"), "{text}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn limits_refuse_negative_and_above_hard_values() {
        let (_, error) = apply_to_fresh_env_rejected(&[(
            "limits",
            "[open-files: `set -1, core-bytes: `inherit, stack-bytes: `inherit]",
        )]);
        assert!(error.contains("non-negative"), "{error}");
        if let Some(hard) = rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum
            && let Ok(above) = i64::try_from(hard).and_then(|n| i64::try_from(i128::from(n) + 1))
        {
            let (_, error) = apply_to_fresh_env_rejected(&[(
                "limits",
                &format!("[open-files: `set {above}, core-bytes: `inherit, stack-bytes: `inherit]"),
            )]);
            assert!(error.contains(&format!("hard limit of {hard}")), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn limits_set_each_child_ceiling() {
        let mut shell = prelude_shell();
        let (_, pairs) = rc_map(
            &mut shell,
            &rc_source(&[(
                "limits",
                "[open-files: `set 0, core-bytes: `set 0, stack-bytes: `set 0]",
            )]),
        );
        let plan = decode(&pairs).unwrap();
        assert_eq!(
            plan.child_limits,
            ral_core::process::ChildLimits {
                open_files: Some(0),
                core_bytes: Some(0),
                stack_bytes: Some(0),
            }
        );
    }

    #[test]
    fn rc_env_sets_only_the_environment() {
        let mut shell = apply_rc(&rc_source(&[("env", "[:, GREETING: 'hello']")]));
        assert_eq!(
            crate::testkit::eval(&mut shell, "!{env}[GREETING]"),
            Value::string("hello")
        );
        assert!(shell.scope_lookup("GREETING").is_none());
        assert!(!typecheck_against_session(&shell, "$GREETING").is_empty());
    }

    /// A refused rc leaves no prompt hook behind: valid prompt, bad theme colour.
    #[test]
    fn refused_rc_registers_no_prompt() {
        let mut shell = prelude_shell();
        let rc = rc_map(
            &mut shell,
            &rc_source(&[
                ("prompt", "`set { return 'x' }"),
                (
                    "theme",
                    "[value-prefix: `inherit, value-color: `set 'purple']",
                ),
            ]),
        );
        let Err(err) = commit(rc, &Mooring::adrift(), &mut shell) else {
            panic!("theme refuses");
        };
        assert!(
            err.contains("value-color") && err.contains("not applied"),
            "{err}"
        );
        assert!(!shell.has_hook(&HookName::session("prompt")));
    }

    #[test]
    fn a_record_of_handlers_refuses_the_rc_statically() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("must-not-run");
        let source = format!(
            "echo ran > {}\n{}",
            ral_core::syntax::quote_word(&ral_core::path::shown(&marker)),
            rc_source(&[("handlers", "[ll: { |args| echo hi }]")])
        );
        let mut shell = prelude_shell();
        let Err(ral_core::shell::load::LoadError::Compile { rejection, .. }) =
            ral_core::shell::load::extend_session(
                &Mooring::adrift(),
                &mut shell,
                &source,
                &ral_core::source::SourceOrigin::named("rc.ral"),
                Some(ral_core::typecheck::table::declared(Form::Rc)),
            )
        else {
            panic!("a record under handlers must refuse the rc");
        };
        let rendered = rejection.render();
        assert!(
            rendered.contains("write `[:, ll: { |args| … }]`"),
            "{rendered}"
        );
        assert!(!marker.exists(), "no rc phrase may run before refusal");
        assert!(!shell.has_handler("ll"));
    }

    /// Typecheck `src` against `shell`'s live session schemes — the same
    /// seed a real prompt run uses — and return the errors.
    fn typecheck_against_session(shell: &Shell, src: &str) -> Vec<ral_core::TypeError> {
        use ral_core::compile::{CompileError, UseRefusal, compile_and_typecheck};

        match compile_and_typecheck(
            src,
            shell.session_schemes(),
            ral_core::source::FileId::DUMMY,
            None,
            ral_core::typecheck::Unit::Script,
            &mut |_, _, _| {
                Err(UseRefusal::Unavailable {
                    reason: "this typechecking helper has no module loader".into(),
                })
            },
        ) {
            Ok(_) => Vec::new(),
            Err(CompileError::Types(errors)) => errors,
            Err(error) => panic!("expected valid test syntax: {error}"),
        }
    }

    /// An rc `let` carries its checked scheme into the session: a function
    /// takes independently typed arguments, unlike an external handler.
    #[test]
    fn rc_let_function_typechecks_heterogeneous_call() {
        let src = format!(
            "let ws = {{ |name body| echo $name; !$body }}\n{}",
            rc_source(&[])
        );
        let (shell, _) = apply_rc_inner(&src);
        // Lexical binding, not a persistent handler frame.
        assert!(shell.scope_lookup("ws").is_some());
        assert!(!shell.has_handler("ws"));
        let errs = typecheck_against_session(&shell, "ws 'x' { echo lol }\n");
        assert!(
            errs.is_empty(),
            "heterogeneous call to an rc `let` function should typecheck: {errs:?}"
        );
    }

    /// A `handlers:` handler for an external name keeps the external text gate:
    /// a nullary call succeeds, but a block argument is refused at check time.
    #[test]
    fn rc_handler_keeps_the_external_argument_gate() {
        let src = rc_source(&[("handlers", "[:, ws: { |args| echo $args }]")]);
        let (shell, _) = apply_rc_inner(&src);
        // Persistent handler frame, not a scope binding.
        assert!(shell.has_handler("ws"));
        assert!(shell.scope_lookup("ws").is_none());
        let errs = typecheck_against_session(&shell, "ws\n");
        assert!(
            errs.is_empty(),
            "a nullary call to an external handler should typecheck: {errs:?}"
        );

        let errs = typecheck_against_session(&shell, "ws 'x' { echo lol }\n");
        assert!(
            !errs.is_empty(),
            "an external handler must not admit a block argument"
        );
        assert!(
            errs.iter()
                .filter_map(ral_core::TypeError::hint)
                .any(|hint| hint.contains("`ws` has a handler here")),
            "the refusal should explain the handled head's text gate: {errs:?}"
        );
    }

    #[test]
    fn rc_contract_admits_decoded_fields_before_later_effects() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("after-decode");
        let source = format!(
            "let d = from-json << '5'\necho ran > {}\n{}",
            ral_core::syntax::quote_word(&ral_core::path::shown(&marker)),
            rc_source(&[("handlers", "[:, foo: { |args| return $d }]")])
        );
        let mut shell = prelude_shell();
        let Err(ral_core::shell::load::LoadError::Run(Break::Error(error))) =
            ral_core::shell::load::extend_session(
                &Mooring::adrift(),
                &mut shell,
                &source,
                &ral_core::source::SourceOrigin::named("rc.ral"),
                Some(ral_core::typecheck::table::declared(Form::Rc)),
            )
        else {
            panic!("the live rc contract must refuse decoded 5: {source}");
        };
        assert!(
            matches!(&error.reason, Reason::Invalid(failure)
                if failure.operation == "from-json"
                    && matches!(failure.detail.cause, InvalidCause::Admission(_))),
            "{error:?}"
        );
        let fact = error.fact(&shell);
        assert_eq!(fact.site().script.as_ref(), "rc.ral");
        assert_eq!(fact.site().line, 1);
        let witness = error
            .witness()
            .and_then(ral_core::error::Place::span)
            .expect("the contract must name the use");
        assert!(
            source[witness.start as usize..witness.end as usize].contains("return $d"),
            "{error:?}"
        );
        assert!(!marker.exists(), "nothing after the decoder may run");
        assert!(!shell.has_handler("foo"));
    }

    fn theme_source(value: &str) -> Value {
        let source = ral_core::test_helper::rc_source(&[("theme", value)]);
        let mut shell = ral_core::test_helper::core_shell();
        let value = ral_core::shell::load::evaluate_closed(
            &Mooring::adrift(),
            &mut shell,
            &source,
            &ral_core::source::SourceOrigin::named("rc.ral"),
            Some(ral_core::typecheck::table::declared(Form::Rc)),
        )
        .unwrap();
        let View::Map(rc) = value.view() else {
            panic!("a checked rc returns a map");
        };
        rc.get("theme").unwrap().clone()
    }

    #[test]
    fn theme_inherit_keeps_defaults() {
        let pairs = theme_source("[value-prefix: `inherit, value-color: `inherit]");
        let theme = decode_theme(pairs.as_map("theme").unwrap()).unwrap();
        assert_eq!(theme.value_prefix, "=> ");
        assert_eq!(theme.value_color.as_deref(), Some(YELLOW));
    }

    #[test]
    fn theme_set_overrides_defaults() {
        let pairs = theme_source("[value-prefix: `set '> ', value-color: `set red]");
        let theme = decode_theme(pairs.as_map("theme").unwrap()).unwrap();
        assert_eq!(theme.value_prefix, "> ");
        assert_eq!(theme.value_color.as_deref(), named_color("red"));
    }

    #[test]
    fn theme_value_color_none_suppresses_color() {
        let pairs = theme_source("[value-prefix: `inherit, value-color: `set none]");
        let theme = decode_theme(pairs.as_map("theme").unwrap()).unwrap();
        assert_eq!(theme.value_color, None);
        assert_eq!(theme.value_prefix, "=> ");
    }

    #[test]
    fn theme_value_color_unknown_name_rejected() {
        let pairs = theme_source("[value-prefix: `inherit, value-color: `set purple]");
        assert!(
            decode_theme(pairs.as_map("theme").unwrap())
                .unwrap_err()
                .contains("purple")
        );
    }

    /// Every key the rc's type gives `theme:` has its arm: each set to a
    /// value both admit decodes.
    #[test]
    fn every_declared_theme_key_is_handled_by_decode_theme() {
        let fields = THEME
            .keys
            .iter()
            .map(|key| format!("{}: `set none", key.label))
            .collect::<Vec<_>>();
        let pairs = theme_source(&format!("[{}]", fields.join(", ")));
        let theme = decode_theme(pairs.as_map("theme").unwrap()).unwrap();
        assert_eq!(theme.value_prefix, "none");
        assert_eq!(theme.value_color, None);
    }
}
