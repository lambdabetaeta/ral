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
    plugins: [], # Manifests: let [plugin: _p] = use xdg:config/ral/plugins/p.ral above, then [!{_p [:]}].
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
    use ral_core::process::ChildLimits;
    use ral_core::shell::load::{LoadError, extend_session, stage_session};
    use ral_core::shell::runtime::Break;
    use ral_core::source::SourceOrigin;
    use ral_core::test_helper::rc_source;
    use ral_core::typecheck::table::{THEME, declared};
    use ral_core::typecheck::{Form, SessionSchemes};

    fn prelude_shell() -> Shell {
        Shell::fresh(
            crate::testkit::prelude_runtime().into(),
            ral_core::test_helper::process_cwd(),
            true,
        )
    }

    /// The rc `src`, checked and run on `shell`: its staged `let`s and its
    /// record.
    fn evaluated(shell: &mut Shell, src: &str) -> (Staged, Value) {
        stage_session(
            &Mooring::adrift(),
            shell,
            src,
            &SourceOrigin::named("rc.ral"),
            Some(declared(Form::Rc)),
        )
        .expect("test rc checks and evaluates")
    }

    fn decode(rc: &Value) -> Result<RcPlan, String> {
        RcPlan::decode(rc.as_map("test rc").expect("a written record"))
    }

    fn plan(overrides: &[(&str, &str)]) -> Result<RcPlan, String> {
        decode(&evaluated(&mut prelude_shell(), &rc_source(overrides)).1)
    }

    /// `src` applied to `shell` as the boot hook applies an rc.
    fn apply(shell: &mut Shell, src: &str) -> RcSettings {
        let (scope, rc) = evaluated(shell, src);
        decode(&rc)
            .expect("test rc must satisfy the keyset")
            .apply(scope, Vec::new(), &Mooring::adrift(), shell)
            .expect("a test shell is a session")
    }

    #[test]
    fn default_rc_writes_every_declared_blank_and_checks_clean() {
        let written: Vec<_> = DEFAULT_RC
            .lines()
            .filter_map(|line| {
                let field = line.split('#').next()?.trim().strip_suffix(',')?;
                field.split_once(": ")
            })
            .collect();
        let keys = declared(Form::Rc).keys;
        assert_eq!(written.len(), keys.len());
        for key in keys {
            let field = (key.label, key.blank.expect("every rc key has a blank"));
            assert!(written.contains(&field), "{field:?}");
        }
        let mut shell = prelude_shell();
        let (_, skeleton) = evaluated(&mut shell, DEFAULT_RC);
        assert_eq!(skeleton, evaluated(&mut shell, &rc_source(&[])).1);
        assert!(decode(&skeleton).is_ok());
    }

    #[test]
    fn a_blank_rc_leaves_the_session_as_it_was() {
        let mut shell = prelude_shell();
        shell.set_stack_limit(321);
        let settings = apply(&mut shell, &rc_source(&[]));
        assert_eq!(shell.stack_limit(), 321, "the command line's limit");
        assert!(!settings.startup && !settings.prompt);
        for hook in ["prompt", "startup"] {
            assert!(!shell.has_hook(&HookName::session(hook)), "{hook}");
        }
        let plan = plan(&[]).unwrap();
        assert_eq!(plan.child_limits, ChildLimits::default());
        #[cfg(unix)]
        assert!(plan.umask.is_none());
    }

    #[test]
    fn set_keys_reach_the_session_and_its_settings() {
        let mut shell = prelude_shell();
        let settings = apply(
            &mut shell,
            &rc_source(&[
                ("recursion-limit", "`set 256"),
                ("prompt", "`set { return 'custom> ' }"),
                ("startup", "`set { return () }"),
                ("surface", "'Readline'"),
                ("env", "[:, GREETING: 'hello']"),
            ]),
        );
        assert_eq!(shell.stack_limit(), 256);
        assert!(settings.startup && settings.prompt);
        assert_eq!(settings.surface, Surface::Readline);
        for hook in ["prompt", "startup"] {
            assert!(shell.has_hook(&HookName::session(hook)), "{hook}");
        }
        assert_eq!(
            crate::testkit::eval(&mut shell, "!{env}[GREETING]"),
            Value::string("hello")
        );
        assert!(shell.scope_lookup("GREETING").is_none(), "it is no binding");
    }

    /// A value its type admits can still be refused; the refusal names the key
    /// and what is wanted, and `plan` having failed there is nothing to commit.
    #[test]
    fn a_value_out_of_range_refuses_the_rc_naming_its_key() {
        for (key, value, says) in [
            ("recursion-limit", "`set 0", "not applied"),
            (
                "theme",
                "[value-prefix: `inherit, value-color: `set 'purple']",
                "value-color",
            ),
            (
                "env",
                "[:, PWD: x]",
                r#"environment variable "PWD" is reserved"#,
            ),
            #[cfg(unix)]
            ("umask", "`set '888'", "octal digits"),
            #[cfg(unix)]
            (
                "limits",
                "[open-files: `set -1, core-bytes: `inherit, stack-bytes: `inherit]",
                "non-negative",
            ),
        ] {
            let error = plan(&[(key, value)]).err().expect("must be refused");
            assert!(
                error.contains(key) && error.contains(says),
                "{key}: {error}"
            );
        }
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
            let error = plan(&[(key, value)]).err().expect("must be refused");
            assert!(
                error.contains(key) && error.contains("not supported on Windows"),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn umask_accepts_only_permission_bits_as_octal_digits() {
        for (text, mask) in [("0", 0), ("077", 0o77), ("0022", 0o22), ("777", 0o777)] {
            assert_eq!(decode_umask(text).unwrap().as_raw_mode(), mask);
        }
        for text in ["", "+077", "8", " 077", "00000", "1000"] {
            let error = decode_umask(text).unwrap_err();
            assert!(error.contains("octal digits"), "{text}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn limits_set_each_child_ceiling_up_to_its_hard_one() {
        let limits = |open_files: &str| {
            plan(&[(
                "limits",
                &format!(
                    "[open-files: `set {open_files}, core-bytes: `set 1, stack-bytes: `set 2]"
                ),
            )])
            .map(|plan| plan.child_limits)
        };
        assert_eq!(
            limits("0"),
            Ok(ChildLimits {
                open_files: Some(0),
                core_bytes: Some(1),
                stack_bytes: Some(2),
            })
        );
        let hard = rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum;
        if let Some(hard) = hard.filter(|&hard| i64::try_from(hard).is_ok_and(|h| h < i64::MAX)) {
            let error = limits(&(hard + 1).to_string()).unwrap_err();
            assert!(error.contains(&format!("hard limit of {hard}")), "{error}");
        }
    }

    /// What refuses `src` as an rc of `shell`.
    fn refused(shell: &mut Shell, src: &str) -> LoadError {
        extend_session(
            &Mooring::adrift(),
            shell,
            src,
            &SourceOrigin::named("rc.ral"),
            Some(declared(Form::Rc)),
        )
        .expect_err("the rc must be refused")
    }

    #[test]
    fn a_definition_no_command_could_use_refuses_the_rc() {
        let source = format!("let load = {{ |p| from-json < $p }}\n{}", rc_source(&[]));
        let LoadError::Compile { rejection, .. } = refused(&mut prelude_shell(), &source) else {
            panic!("an undecided function must refuse the rc");
        };
        assert_eq!(rejection.reports[0].code, Some("T0082"));
    }

    #[test]
    fn a_record_of_handlers_refuses_the_rc_statically() {
        let mut shell = prelude_shell();
        let source = rc_source(&[("handlers", "[ll: { |args| echo hi }]")]);
        let LoadError::Compile { rejection, .. } = refused(&mut shell, &source) else {
            panic!("a record under handlers must refuse the rc");
        };
        let rendered = rejection.render();
        assert!(
            rendered.contains("write `[:, ll: { |args| … }]`"),
            "{rendered}"
        );
        assert!(!shell.has_handler("ll"));
    }

    /// The type errors of `src` against `schemes`, as a prompt would find them.
    fn type_errors(schemes: SessionSchemes, src: &str) -> Vec<ral_core::TypeError> {
        use ral_core::compile::{CompileError, UseRefusal, compile_and_typecheck};

        match compile_and_typecheck(
            src,
            schemes,
            ral_core::source::FileId::DUMMY,
            None,
            ral_core::typecheck::Unit::Script,
            &mut |_, _, _| {
                Err(UseRefusal::Unavailable {
                    reason: "this typechecking helper has no module loader",
                })
            },
        ) {
            Ok(_) => Vec::new(),
            Err(CompileError::Types(errors)) => errors,
            Err(error) => panic!("expected valid test syntax: {error}"),
        }
    }

    /// An rc `let` is a binding with its checked scheme, taking a block where a
    /// handler, standing in for a command, takes only text.
    #[test]
    fn an_rc_let_takes_a_block_and_an_rc_handler_only_text() {
        let mut shell = prelude_shell();
        let source = format!(
            "let ws = {{ |name body| echo $name; !$body }}\n{}",
            rc_source(&[("handlers", "[:, hs: { |args| echo $args }]")])
        );
        apply(&mut shell, &source);
        assert!(shell.scope_lookup("ws").is_some() && !shell.has_handler("ws"));
        assert!(shell.scope_lookup("hs").is_none() && shell.has_handler("hs"));
        for line in ["ws 'x' { echo lol }", "hs", "hs 'x'"] {
            let errors = type_errors(shell.session_schemes(), line);
            assert!(errors.is_empty(), "{line}: {errors:?}");
        }
        let errors = type_errors(shell.session_schemes(), "hs 'x' { echo lol }");
        assert!(
            errors
                .iter()
                .filter_map(ral_core::TypeError::hint)
                .any(|hint| hint.contains("`hs` has a handler here")),
            "{errors:?}"
        );
    }

    /// What a decoder reads is admitted at the type the rc uses it at, there
    /// and then, and the refusal names that use.
    #[test]
    fn rc_contract_admits_decoded_fields_before_later_effects() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("after-decode");
        let source = format!(
            "let d = from-json << '5'\necho ran > {}\n{}",
            ral_core::syntax::quote_word(&ral_core::path::shown(&marker)),
            rc_source(&[
                ("handlers", "[:, foo: { |args| return () }]"),
                ("prompt", "`set { return $d }"),
            ])
        );
        let mut shell = prelude_shell();
        let LoadError::Run(Break::Error(error)) = refused(&mut shell, &source) else {
            panic!("the live rc contract must refuse decoded 5");
        };
        assert!(
            matches!(&error.reason, Reason::Invalid(failure)
                if failure.operation == "from-json"
                    && matches!(failure.detail.cause, InvalidCause::Admission(_))),
            "{error:?}"
        );
        let fact = error.fact(&shell);
        assert_eq!(
            (fact.site().script.as_ref(), fact.site().line),
            ("rc.ral", 1)
        );
        let at = error
            .witness()
            .and_then(ral_core::error::Place::span)
            .expect("the contract must name the use");
        assert!(source[at.start as usize..at.end as usize].contains("return $d"));
        assert!(!marker.exists(), "nothing after the decoder may run");
        assert!(!shell.has_handler("foo"));
    }

    #[test]
    fn a_theme_takes_each_field_or_keeps_its_default() {
        let theme = |value: &str| {
            let (_, rc) = evaluated(&mut prelude_shell(), &rc_source(&[("theme", value)]));
            let rc = rc.as_map("rc").unwrap();
            decode_theme(rc.get("theme").unwrap().as_map("theme").unwrap())
        };
        let every_key: Vec<_> = (THEME.keys.iter())
            .map(|key| format!("{}: `set none", key.label))
            .collect();
        for (value, prefix, color) in [
            (
                "[value-prefix: `inherit, value-color: `inherit]",
                "=> ",
                Some(YELLOW),
            ),
            (
                "[value-prefix: `set '> ', value-color: `set red]",
                "> ",
                named_color("red"),
            ),
            (&format!("[{}]", every_key.join(", ")), "none", None),
        ] {
            let theme = theme(value).unwrap();
            assert_eq!(theme.value_prefix, prefix, "{value}");
            assert_eq!(theme.value_color.as_deref(), color, "{value}");
        }
    }
}
