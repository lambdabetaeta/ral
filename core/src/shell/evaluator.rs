//! CBPV evaluation: the machine (`machine::evaluate`), and the phrase-level
//! verb (`run_phrases`) that threads a session or a `use` body over it.

pub(crate) mod assemble;
pub(crate) mod call;
pub(crate) mod expr;
pub(crate) mod machine;
pub(crate) mod pattern;
pub(crate) mod scope;

use crate::fact::{CallOrForce, EvalFailure, Reason};
use crate::ir::{Comp, Phrase, Toplevel};
use crate::shell::runtime::{Binding, Break, Env, Error, Mooring, Settled, Shell, Value, View};
use crate::syntax::{Name, Pattern};
use crate::ty::Scheme;
use std::sync::Arc;

pub use crate::shell::exec::capture::with_capture;

/// What one [`run_phrases`] run left behind.
pub(crate) struct Ran {
    /// The threaded `E` as it stood when the last phrase finished or the
    /// first one halted — written into `shell.env` only under
    /// `Mode::Session`.
    pub env: Env,
    pub(crate) outcome: Settled<Value>,
}

/// Only `Session` leases bindings and writes each landed `Define` back to
/// `shell.env`. `Local` threads its own lexical environment.
#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Session,
    Local,
}

/// Admit `top` against `env`, then run its phrases in order, threading the
/// environment. A halt leaves earlier bindings in `Ran::env`.
pub(crate) fn run_phrases(
    top: &Toplevel,
    env: Env,
    mode: Mode,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Ran {
    if let Err(error) = readmit(top, &env, shell) {
        return Ran {
            env,
            outcome: Err(error),
        };
    }
    let mut ran = Ran {
        env,
        outcome: Ok(Value::UNIT),
    };
    let last = top.phrases.len().saturating_sub(1);
    for (i, phrase) in top.phrases.iter().enumerate() {
        let result = shell
            .poll()
            .map_err(|b| {
                b.locate(
                    match &phrase.item {
                        Phrase::Run(_) => "sequence",
                        Phrase::Define { .. } => "let",
                    },
                    phrase.span,
                    shell,
                )
            })
            .and_then(|()| match &phrase.item {
                Phrase::Run(m) => machine::evaluate(Arc::clone(m), ran.env.clone(), mooring, shell),
                Phrase::Define {
                    pattern,
                    comp,
                    schemes,
                } => ran
                    .define(pattern, comp, schemes, mode, mooring, shell)
                    .map_err(|b| b.locate("let", phrase.span, shell)),
            });
        match result {
            Ok(v) => ran.outcome = Ok(v),
            // A non-final phrase's error says what it abandoned, as
            // `Frame::Seq`'s halt does for a chain step.
            Err(Break::Error(e)) if i != last => {
                ran.outcome = Err(e.abandoning_tail().into());
                break;
            }
            Err(err) => {
                ran.outcome = Err(err);
                break;
            }
        }
    }
    ran
}

impl Ran {
    /// `Define { pattern, comp, schemes }`: the RHS's value is what the pattern
    /// destructures; under `Mode::Session` alone, each landed binding is also
    /// written to `shell.env`, and [`Shell::note_define`] runs beside it.
    /// All-or-nothing, as [`pattern::destructure`] stages it.  A `Define`'s own
    /// value is `Unit`.
    fn define(
        &mut self,
        pattern: &Pattern,
        comp: &Arc<Comp>,
        schemes: &[(Name, Arc<Scheme>)],
        mode: Mode,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Value> {
        let session = matches!(mode, Mode::Session);
        let v = machine::evaluate(Arc::clone(comp), self.env.clone(), mooring, shell)?;
        for (name, value) in pattern::destructure(pattern, &v)? {
            let scheme = schemes
                .iter()
                .find(|(n, _)| n == &name)
                .map(|(_, scheme)| scheme.clone());
            let binding = Binding { value, scheme };
            if session {
                shell.note_define(&name, &binding);
            }
            self.env.bind(name, binding);
        }
        if session {
            shell.env = self.env.clone();
        }
        Ok(Value::UNIT)
    }
}

/// Push `args` and force a thunk or builtin, with a run frame installed.
///
/// `args` must supply every parameter of the thunk or builtin.
///
/// # Errors
/// If `val` is not a function value, `args` fall short of its parameters, or
/// the applied body fails.
pub fn apply(
    val: &Value,
    args: Vec<Value>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    match val.view() {
        View::Thunk { .. } | View::Builtin(_) => machine::apply(val, args, mooring, shell),
        _ => Err(Error::new(Reason::Evaluation(Box::new(EvalFailure::Apply {
            operation: CallOrForce::Call,
            found: val.found(),
        })))
        .into()),
    }
}

/// Admit referenced stored data against the types solved for this unit before
/// evaluation. Report a mismatch at the use that imposed the type.
fn readmit(top: &Toplevel, env: &Env, shell: &Shell) -> Settled<()> {
    for (name, site) in &top.admits {
        if let Some(value) = env.get(name) {
            site.admit(value, shell.fixings()).map_err(|mismatch| {
                let operation = format!("${name}");
                mismatch
                    .refusal(&operation)
                    .locate(&operation, mismatch.witness(), shell)
            })?;
        }
    }
    Ok(())
}

/// `source` compiled against `shell`'s session and run as the session.
#[cfg(test)]
pub(crate) fn run_source(source: &str, shell: &mut Shell) -> Settled<Value> {
    let top = crate::compile::compile_and_typecheck(
        source,
        shell.session_schemes(),
        crate::source::FileId::DUMMY,
        None,
        crate::typecheck::Unit::Script,
        &mut |at, written, script| crate::shell::load::load_module(at, written, script, &[], shell),
    )
    .expect("compile");
    run_phrases(
        &top,
        shell.env.clone(),
        Mode::Session,
        &Mooring::adrift(),
        shell,
    )
    .outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str, env: Env, mode: Mode, shell: &mut Shell) -> Ran {
        let top = crate::compile::compile_and_typecheck(
            source,
            shell.session_schemes(),
            crate::source::FileId::DUMMY,
            None,
            crate::typecheck::Unit::Script,
            &mut crate::compile::no_modules,
        )
        .expect("compile");
        run_phrases(&top, env, mode, &Mooring::adrift(), shell)
    }

    #[test]
    fn run_phrases_halts_but_keeps_defines_made_before_the_halt() {
        let mut shell = crate::test_helper::core_shell();
        let source = "let before = 1\nexit 7\nlet after = 2";
        let ran = run(source, shell.env.clone(), Mode::Session, &mut shell);
        assert!(ran.outcome.is_err());
        for env in [&ran.env, &shell.env] {
            assert_eq!(
                (env.get("before"), env.get("after")),
                (Some(&Value::int(1)), None)
            );
        }
    }

    /// A local run binds in the environment it was given and leases nothing;
    /// it admits that environment's data, not the session's.
    #[test]
    fn a_local_run_reads_and_extends_only_the_env_it_is_given() {
        let mut shell = crate::test_helper::core_shell();
        run_source("let d = !{to-string '1' | from-json}", &mut shell).expect("a residual datum");
        shell.arm_binding_lease(crate::shell::runtime::BindingLease {
            idle_calls: 1,
            large_binding_bytes: u64::MAX,
        });
        let good = shell.env.clone();
        let mut bad = good.clone();
        let mut binding = bad.binding("d").expect("stored").clone();
        binding.value = Value::string("bad");
        bad.bind("d".into(), binding);
        for (given, session, result) in [(&bad, &good, None), (&good, &bad, Some(Value::int(2)))] {
            shell.env = session.clone();
            let ran = run("let r = $[$d + 1]", given.clone(), Mode::Local, &mut shell);
            assert_eq!(ran.outcome.is_ok(), result.is_some());
            assert_eq!(ran.env.get("r"), result.as_ref());
            assert!(shell.env.get("r").is_none());
        }
        assert_eq!(shell.leased_binding_count(), 0);
    }
}
