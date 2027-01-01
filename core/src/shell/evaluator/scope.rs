//! Parse and install the dynamic bindings of `within`.

use crate::environ::EnvVars;
use crate::fact::{InvalidCause, InvalidFailure};
use crate::shell::runtime::{Error, HandlerFrame, MapRef, Settled, Shell, Value};

use crate::path::{CwdPath, Reading};
use std::sync::Arc;

/// Parsed `within [...]` options; each key becomes a `Shell::with_*` scope.
pub(crate) struct WithinScope {
    env_overrides: Option<EnvVars>,
    cwd: Option<CwdPath>,
    handlers: Option<HandlerFrame>,
}

impl WithinScope {
    /// `shell` resolves and permission-checks `dir:`. Handlers are statically checked.
    pub(crate) fn parse(opts: MapRef<'_>, shell: &mut Shell) -> Settled<Self> {
        let mut env_overrides = None;
        let mut cwd = None;
        let mut catch_all: Option<Value> = None;
        // `handlers` and `handler` are independent: naming either installs a
        // frame, naming neither leaves the stack alone.
        let mut saw_handlers = false;
        let mut arms = Vec::new();

        for (k, v) in opts.iter() {
            match k {
                "env" => env_overrides = Some(v.read_env("within")?),
                "dir" => cwd = Some(parse_dir(v, shell)?),
                "handler" => {
                    catch_all = Some(v.clone());
                    saw_handlers = true;
                }
                "handlers" => {
                    let named = v.as_map("within")?;
                    arms = (named.iter())
                        .map(|(name, thunk)| (name.to_string(), thunk.clone()))
                        .collect();
                    saw_handlers = true;
                }
                _ => unreachable!(
                    "the checker, and the admission of an image, take only declared keys"
                ),
            }
        }

        Ok(Self {
            env_overrides,
            cwd,
            handlers: saw_handlers.then_some(HandlerFrame::Within { arms, catch_all }),
        })
    }

    /// Install the parsed keys into the store — env, then cwd, then
    /// handlers — and return the token that undoes them, in reverse, once
    /// the body has run.
    pub(crate) fn enter(self, shell: &mut Shell) -> WithinUndo {
        let Self {
            env_overrides,
            cwd,
            handlers,
        } = self;
        let saved_env = env_overrides.map(|overrides| {
            let saved = shell.env_overrides().clone();
            shell.ambient_mut().overlay_env(&overrides);
            saved
        });
        let saved_cwd = cwd.map(|dir| shell.enter_cwd(dir));
        let pushed_handlers = handlers.is_some();
        if let Some(frame) = handlers {
            shell.ambient_mut().handlers.push_back(Arc::new(frame));
        }
        WithinUndo {
            saved_env,
            saved_cwd,
            pushed_handlers,
        }
    }
}

/// Resolve and check the working directory before entering the scope.
fn parse_dir(v: &Value, shell: &mut Shell) -> Settled<CwdPath> {
    let path = v.to_string();
    if path.is_empty() {
        return Err(Error::new(
            InvalidFailure::new("within".into(), InvalidCause::EmptyPath).field("dir"),
        )
        .into());
    }
    let rp = shell.resolve(&path);
    let dir = shell.locate_dir::<Reading>(&rp)?;
    Ok(
        CwdPath::new(dir.real().as_path().to_path_buf()).map_err(|e| {
            Error::new(
                InvalidFailure::new("within".into(), InvalidCause::Path((&e).into())).field("dir"),
            )
        })?,
    )
}

/// Saved dynamic bindings for leaving a `within` scope.
pub(crate) struct WithinUndo {
    saved_env: Option<EnvVars>,
    /// The whole cell, so a `cd` in the body is undone with the entry.
    saved_cwd: Option<CwdPath>,
    /// A handler frame was pushed. It is the innermost again: inner scopes and
    /// arms have unwound, and persistent edits are forbidden during evaluation.
    pushed_handlers: bool,
}

impl WithinUndo {
    /// Undo in the reverse of install order: handlers, then cwd, then env.
    pub(crate) fn apply(self, shell: &mut Shell) {
        if self.pushed_handlers {
            let frame = shell.ambient_mut().handlers.pop_back();
            debug_assert!(matches!(
                frame.as_deref(),
                Some(HandlerFrame::Within { .. })
            ));
        }
        if let Some(saved) = self.saved_cwd {
            shell.restore_cwd(saved);
        }
        if let Some(saved) = self.saved_env {
            shell.ambient_mut().env_overrides = saved;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environ::Reserved;
    use crate::fact::Reason;
    use crate::fact::{DecodeCause, Expected, Projection, ValueShape};
    use crate::shell::runtime::Break;
    use crate::test_helper::{BOOM, core_shell, shell_with};

    #[test]
    fn a_panicking_audit_body_still_closes_the_trail() {
        let mut shell = shell_with(&BOOM);
        let origin = crate::source::SourceOrigin::named("<test>");
        let run = crate::protocol::Run::captured("audit { boom }", origin);
        let ending = shell.run(run).expect_ran();
        assert!(matches!(ending, crate::shell::runtime::End::Panic(_)));
        assert_eq!(shell.local.audit.active_policy(), None);
    }

    #[test]
    fn a_panicking_run_undoes_its_cd() {
        let mut shell = shell_with(&BOOM);
        let before = shell.cwd().to_path_buf();
        let dir = tempfile::tempdir().unwrap();
        let source = format!("cd '{}'\nboom", crate::path::shown(dir.path()));
        let origin = crate::source::SourceOrigin::named("<test>");
        let ending = shell
            .run(crate::protocol::Run::captured(source, origin))
            .expect_ran();
        assert!(matches!(ending, crate::shell::runtime::End::Panic(_)));
        assert_eq!(shell.cwd(), before);
    }

    /// `parse` has an arm for each key the checker admits.
    #[test]
    fn every_declared_within_key_is_handled_by_parse() {
        use crate::typecheck::table::WITHIN;
        let mut shell = core_shell();
        for key in WITHIN.keys {
            let opts = Value::map([(key.label.to_string(), Value::UNIT)]);
            let _ = WithinScope::parse(opts.as_map("test").unwrap(), &mut shell);
        }
    }

    #[test]
    fn a_refused_option_is_named_by_its_path() {
        let env = |name: &str, value| Value::map([(name.into(), value)]);
        let not_text = DecodeCause::Shape {
            expected: Expected::Shape(ValueShape::String),
            found: Value::int(3).found(),
        };
        let reserved = DecodeCause::ReservedEnvironment {
            name: "PWD".into(),
            reserved: Reserved::Pwd,
        };
        for (option, value, path, cause) in [
            (
                "env",
                env("X", Value::int(3)),
                &["env", "X"][..],
                InvalidCause::Decode(not_text),
            ),
            (
                "env",
                env("PWD", Value::string("/")),
                &["env", "PWD"],
                InvalidCause::Decode(reserved),
            ),
            ("dir", Value::string(""), &["dir"], InvalidCause::EmptyPath),
        ] {
            let opts = Value::map([(option.into(), value)]);
            let parsed = WithinScope::parse(opts.as_map("test").unwrap(), &mut core_shell());
            let Err(Break::Error(Error {
                reason: Reason::Invalid(failure),
                ..
            })) = parsed
            else {
                panic!("{path:?} must be refused")
            };
            let path: Vec<_> = path
                .iter()
                .map(|key| Projection::Field((*key).into()))
                .collect();
            assert_eq!((failure.detail.path, failure.detail.cause), (path, cause));
        }
    }
}
