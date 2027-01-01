//! CBPV machine ⟨M, ρ, ψ | K⟩: a computation `M` closed by `ρ`, what it inherits
//! `ψ` (the shell's register), and the stack `K` of what waits on it. A rule
//! produces a value for `K` or enters another closure; [`Stack::resume`]
//! delivers values and failures to `K`; a λ or a native takes its arguments
//! from `K` ([`Stack::next_arg`]). A change of `ψ` has no frame of its own: every
//! resumed frame brings back the `ψ` it was pushed under.

use crate::fact::{
    CountRule, DepthKind, Expected, FailureCode as _, InvalidCause, InvariantFailure, Projection,
    StateFailure, ValueShape,
};
use either::Either;
use std::num::NonZeroU8;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::builtin::BuiltinEntry;
use crate::io;
use crate::ir::{CaseArm, CommandWord, Comp, CompKind, Prim, Val, is_synthetic};
use crate::path::CwdPath;
use crate::shell::concurrency::{
    Birth, WorkerGroupGuard, WorkerGroupOwner, WorkerParent, exit_worker_group, legible_title,
    spawn_child,
};
use crate::shell::exec::command::{Command, check_argv, check_base_argv};
use crate::shell::exec::pipeline;
use crate::shell::exec::redirect::{self, Left, PendingWrite};
use crate::shell::exec::resolve::{Resolution, program_text};
use crate::shell::grant::decode_capability_map;
use crate::shell::runtime::{
    Binding, Break, CapturePolicy, Dynamic, Env, Error, FrameName, HandlerLookup, Mooring, Settled,
    Shell, Signature, TitlePolicy, TrailScope, Value, View, exit_case, report_value,
};
use crate::source::{Span, Spanned};
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::Site;

use super::expr;
use super::pattern;
use super::scope::WithinScope;

// ── The stack ─────────────────────────────────────────────────────────

/// The M and ρ of ⟨M, ρ, ψ | K⟩.
type Next = (Arc<Comp>, Env);

/// One transition: the next closure, or the run's answer once K is empty.
type Step = ControlFlow<Settled<Value>, Next>;

/// What a rule or an entry yields before delivery: a value for K, or the next
/// closure.
type Flow = ControlFlow<Value, Next>;

/// What forcing a block enters: a closure, or a native to saturate.
type Target = Either<Next, Arc<BuiltinEntry>>;

/// A target and the arguments a rule applies it to, entered after the rule.
type Call = (Target, Vec<Value>);

fn target(v: &Value) -> Result<Target, Error> {
    match v.view() {
        View::Thunk { comp, env } => Ok(Either::Left((Arc::clone(comp), env.clone()))),
        View::Builtin(entry) => Ok(Either::Right(Arc::clone(entry))),
        _ => Err(v.expected("force", ValueShape::Block)),
    }
}

/// A literal block runs in place, without forming a [`Value`].
fn target_val(val: &Val, env: Env, sig: &Signature) -> Result<Target, Error> {
    match val {
        Val::Thunk(node) => Ok(Either::Left((Arc::clone(node.shape()), env))),
        _ => target(&Value::close(val, &env, sig)?),
    }
}

/// The statuses that `exits` lists.
fn statuses(codes: &Value) -> Result<Vec<NonZeroU8>, Error> {
    let codes = codes.as_list("exits")?;
    (codes.iter().enumerate())
        .map(|(i, code)| {
            let status = code.status("exits").and_then(|status| status.read("exits"));
            status.map_err(|error| error.at(Projection::Index(i.into())))
        })
        .collect()
}

/// A rule's result as the `Step` it stands for: `Break` is an outcome still
/// to be delivered to K. A break with no place yet was born at ψ's call site.
fn settle(flow: Settled<Flow>, shell: &Shell) -> Step {
    match flow {
        Ok(ControlFlow::Continue(next)) => ControlFlow::Continue(next),
        Ok(ControlFlow::Break(v)) => ControlFlow::Break(Ok(v)),
        Err(b) => {
            let site = &shell.dynamic.control.site;
            ControlFlow::Break(Err(b.locate(site.name(), site.at().copied(), shell)))
        }
    }
}

/// The rule entering the closure `comp` in `env`.
fn goto(comp: &Arc<Comp>, env: Env) -> ControlFlow<Value, Call> {
    ControlFlow::Continue((Either::Left((Arc::clone(comp), env)), Vec::new()))
}

/// `case`: the chosen arm applied to the payload, or else `rest` to the variant.
fn step_case(
    scrutinee: &Spanned<Val>,
    arms: &[CaseArm],
    rest: Option<&Arc<Comp>>,
    env: Env,
    sig: &Signature,
) -> Result<Call, Error> {
    let value = Value::close(&scrutinee.item, &env, sig)?;
    let View::Variant { label, payload } = value.view() else {
        return Err(value.expected("case", ValueShape::Variant));
    };
    let (body, argument) = match (arms.iter().find(|arm| &arm.tag.item == label), rest) {
        (Some(arm), _) => (&arm.body, payload.clone()),
        (None, Some(rest)) => (rest, value.clone()),
        (None, None) => {
            let handled = arms.iter().map(|arm| arm.tag.item.to_string()).collect();
            return Err(value.expected("case", Expected::Tags(handled)));
        }
    };
    Ok((Either::Left((Arc::clone(body), env)), vec![argument]))
}

/// What a computation's result meets.
enum Elim {
    /// `□ V`: taken by a λ or a native. `span` is its call's, where a native that it saturates
    /// is placed.
    Arg { value: Value, span: Option<Span> },
    /// Resumed by a result or a break, under the `ψ` it was pushed under.
    Resume(Arc<Dynamic>, Frame),
}

/// K moves one at every push and pop.
const _: () = assert!(std::mem::size_of::<Elim>() <= 128);

/// Work that remains. `To` and `Seq` retain the environment of their syntax.
enum Frame {
    /// `M to x. N`: `span` is its `Bind` node's.
    To {
        pattern: Arc<Pattern>,
        rest: Arc<Comp>,
        span: Option<Span>,
        env: Env,
    },
    Seq {
        rest: Arc<Comp>,
        env: Env,
    },
    /// A halt drops `buf`: a capture that does not become its value commits
    /// nothing.
    Capture {
        buf: io::ByteBuffer,
        span: Option<Span>,
    },
    Redirect {
        writes: Vec<PendingWrite>,
        span: Option<Span>,
    },
    Try {
        /// The statuses that `exits` lists.
        codes: Option<Vec<NonZeroU8>>,
        handler: Value,
        span: Option<Span>,
    },
    Acquire {
        body: Value,
        release: Value,
        span: Option<Span>,
    },
    Guard {
        release: Value,
        resource: Value,
        span: Option<Span>,
    },
    Cleanup {
        outcome: Settled<Value>,
    },
    /// The directory that a `within [dir: …]` set aside.
    Dir(CwdPath),
    Audit(TrailScope),
    Gather {
        group: WorkerGroupGuard,
        span: Option<Span>,
    },
}

impl Elim {
    /// Whether nothing here can fail, or see a file that lands after it.
    fn only_returns(&self) -> bool {
        match self {
            Self::Resume(_, Frame::Seq { rest, .. }) => matches!(rest.item, CompKind::Return(_)),
            Self::Resume(_, Frame::Dir(_)) => true,
            _ => false,
        }
    }
}

/// The continuation K, under the run's mooring.
struct Stack<'m> {
    k: Vec<Elim>,
    /// The lengths that the handlers and the grants' layers may reach: theirs as this machine
    /// began, plus the stack limit.
    handler_cap: usize,
    layer_cap: usize,
    mooring: &'m Mooring<'m>,
    held: Left<'m>,
}

impl<'m> Stack<'m> {
    fn new(mooring: &'m Mooring<'m>, shell: &Shell) -> Self {
        let ambient = &shell.dynamic.ambient;
        let limit = shell.session.stack_limit;
        Self {
            k: Vec::new(),
            handler_cap: ambient.handlers.len().saturating_add(limit),
            layer_cap: ambient.grants.len().saturating_add(limit),
            mooring,
            held: None,
        }
    }

    /// Where to leave a staged write, if it is the last act of a stage.
    fn left(&mut self) -> Left<'_> {
        (self.held.as_deref_mut()).filter(|_| self.k.iter().all(Elim::only_returns))
    }
}

/// The configuration ⟨M, ρ, ψ | K⟩, its ψ in the shell.
struct Machine<'m> {
    comp: Arc<Comp>,
    env: Env,
    stk: Stack<'m>,
}

/// Bounds machines nested on the host stack, not frames on the machine stack.
/// `fold-lines`, host builtins and hooks call `evaluator::apply`; `use` and
/// host-loaded source evaluate fresh phrases. List combinators stay on the
/// current machine. `nested_machines_fit_a_worker_stack` calibrates the cap
/// in debug on a 2 MiB stack, a quarter of a worker's 8 MiB: 256 and 64
/// both overflowed before tripping the check; 24 leaves headroom.
pub(crate) const NESTED_MACHINE_LIMIT: usize = 24;

// ── Small pure helpers ────────────────────────────────────────────────

fn operation_name(comp: &CompKind) -> Option<FrameName> {
    let name = match comp {
        CompKind::Exec(_) | CompKind::App { .. } | CompKind::Force(_) | CompKind::Lam { .. } => {
            return None;
        }
        CompKind::Prim(Prim::Binary(op, ..)) => op.symbol(),
        CompKind::Prim(Prim::Negate(_)) => "-",
        CompKind::Prim(Prim::Not(_)) => "not",
        CompKind::Prim(Prim::Render(_)) => "str",
        CompKind::Prim(Prim::Concat(_)) => "concat",
        CompKind::Prim(Prim::Decode(_)) => "decode",
        CompKind::Prim(Prim::Index { .. }) => "index",
        CompKind::Prim(Prim::Update { .. }) => "update",
        CompKind::Prim(Prim::List(_)) => "list",
        CompKind::Prim(Prim::Map(_)) => "map",
        CompKind::Return(_) => "return",
        CompKind::Bind { .. } => "let",
        CompKind::Seq { .. } => "sequence",
        CompKind::Rec { .. } => "rec",
        CompKind::If { .. } => "if",
        CompKind::Case { .. } => "case",
        CompKind::Try { codes: None, .. } => "try",
        CompKind::Try { codes: Some(_), .. } => "exits",
        CompKind::Guard { .. } => "guard",
        CompKind::Capture(_) => "capture",
        CompKind::Pipeline { .. } => "pipeline",
        CompKind::Redirect { .. } => "redirect",
        CompKind::Within { .. } => "within",
        CompKind::Grant { .. } => "grant",
        CompKind::Spawn { .. } => "spawn",
        CompKind::Gather { .. } => "gather",
        CompKind::Audit { .. } => "audit",
        CompKind::Abbrev(_) => "~",
        CompKind::Use(_) => "use",
    };
    Some(FrameName::Static(name))
}

/// A call's name: the program it runs, its head as written, or what it forces
/// or applies.
fn call_name(comp: &CompKind, env: &Env, sig: &Signature) -> FrameName {
    let forced = |val| forced_name(val).map(FrameName::from);
    match comp {
        CompKind::Force(val) => forced(val).unwrap_or(FrameName::Static("!")),
        CompKind::App { head, .. } => match &head.item {
            CompKind::Force(val) => forced(val),
            _ => None,
        }
        .unwrap_or(FrameName::Static("apply")),
        CompKind::Exec(exec) => FrameName::from(match &exec.head {
            CommandWord::Name(name) => name.to_string(),
            // A text that names nothing fails at dispatch, under its spelling.
            CommandWord::Program { text, written } => {
                program_text(&text.item, env, sig).unwrap_or_else(|_| written.to_string())
            }
        }),
        _ => unreachable!("only a call is named by its head"),
    }
}

/// Compiler binders name no call.
fn forced_name(value: &Val) -> Option<&Name> {
    match value {
        Val::Variable(name) if !is_synthetic(name) => Some(name),
        _ => None,
    }
}

/// A value reached an argument: checked applications force their heads.
fn not_a_function(v: &Value) -> Error {
    Error::new(InvariantFailure::AppliedUnforcedValue(v.shape()))
}

/// A λ or native finding no argument in K: unreachable on checked IR.
fn unapplied_function() -> Error {
    Error::new(InvariantFailure::UnappliedFunction)
}

/// A spanless computation stands at the innermost call site.
fn or_call_site(span: Option<Span>, shell: &Shell) -> Option<Span> {
    span.or_else(|| shell.dynamic.control.site.at().copied())
}

/// Refuse a stack, or a list that ψ holds, longer than `cap`.
fn bounded(len: usize, cap: usize, shell: &Shell) -> Settled<()> {
    if len <= cap {
        return Ok(());
    }
    Err(Error::new(StateFailure::Depth {
        kind: DepthKind::EvalStack,
        limit: shell.session.stack_limit.into(),
    })
    .into())
}

/// A boundary runs saturated: inference η-expands an under-applied call, so
/// a call that is not is one the checker never saw.
fn run_boundary(
    entry: &BuiltinEntry,
    argv: &[Value],
    site: Option<&Site>,
    span: Option<Span>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    if argv.len() != entry.decl.fixed_arity() {
        return Err(wrong_arity(entry, argv.len()));
    }
    entry.run(argv, site, span, mooring, shell)
}

fn wrong_arity(entry: &BuiltinEntry, got: usize) -> Break {
    Error::invalid(
        &entry.decl.name,
        InvalidCause::Arity {
            expected: CountRule::Exactly(entry.decl.fixed_arity().into()),
            got: got.into(),
        },
    )
    .into()
}

pub(crate) fn close_redirects(
    redirects: &Redirects<Val>,
    env: &Env,
    sig: &Signature,
) -> Result<Redirects<String>, Error> {
    redirects.try_map(|v| Value::close(v, env, sig).map(|v| v.to_string()))
}

/// A catch-all, whose `name` this is, is told it first.
fn render_handler_args(name: Option<&str>, argv: &[Value]) -> Vec<Value> {
    let list = Value::list(
        Value::render_argv(argv)
            .into_iter()
            .map(Value::string)
            .collect(),
    );
    name.map(Value::string).into_iter().chain([list]).collect()
}

impl Stack<'_> {
    /// Refuse `n` more frames or arguments, before the effect that they answer for.
    fn room(&self, n: usize, shell: &Shell) -> Settled<()> {
        bounded(self.k.len() + n, shell.session.stack_limit, shell)
    }

    /// Push `frame` under the ψ in force, its room already asked.
    fn push(&mut self, frame: Frame, shell: &Shell) {
        self.k.push(Elim::Resume(Arc::clone(&shell.dynamic), frame));
    }

    fn try_push(&mut self, frame: Frame, shell: &Shell) -> Settled<()> {
        self.room(1, shell)?;
        self.push(frame, shell);
        Ok(())
    }

    /// One argument each, the first on top, where the head's first λ meets it.
    fn push_args(&mut self, args: Vec<Value>, span: Option<Span>, shell: &Shell) -> Settled<()> {
        self.room(args.len(), shell)?;
        let args = args.into_iter().rev();
        self.k.extend(args.map(|value| Elim::Arg { value, span }));
        Ok(())
    }

    /// A function's next argument, from the top of K.
    fn next_arg(&mut self) -> Settled<(Value, Option<Span>)> {
        match self.k.pop_if(|top| matches!(top, Elim::Arg { .. })) {
            Some(Elim::Arg { value, span }) => Ok((value, span)),
            _ => Err(unapplied_function().into()),
        }
    }

    fn step(&mut self, comp: &Arc<Comp>, mut env: Env, shell: &mut Shell) -> Step {
        let flow = if let CompKind::Lam { param, body } = &comp.item {
            self.next_arg().map(|(value, _)| {
                env.bind(
                    param.clone(),
                    Binding {
                        value,
                        scheme: None,
                    },
                );
                ControlFlow::Continue((Arc::clone(body), env))
            })
        } else {
            let span = or_call_site(comp.span, shell);
            self.eval(comp, span, env, shell)
        };
        match settle(flow, shell) {
            ControlFlow::Break(outcome) => self.resume(outcome, shell),
            next @ ControlFlow::Continue(_) => next,
        }
    }

    /// Deliver `outcome` to K, until a frame enters a closure or K is empty. A frame's ψ is back
    /// before its rule runs, which also lets go of the streams that the body had.
    fn resume(&mut self, mut outcome: Settled<Value>, shell: &mut Shell) -> Step {
        while let Some(elim) = self.k.pop() {
            let flow = match elim {
                Elim::Arg { span, .. } => Err(match outcome {
                    Ok(v) => Break::from(not_a_function(&v)).locate("apply", span, shell),
                    Err(b) => b,
                }),
                Elim::Resume(dynamic, frame) => {
                    shell.dynamic = dynamic;
                    match outcome {
                        Ok(v) => self.returned(frame, v, shell),
                        Err(b) => self.unwound(frame, b, shell),
                    }
                }
            };
            match settle(flow, shell) {
                ControlFlow::Break(next) => outcome = next,
                entered @ ControlFlow::Continue(_) => return entered,
            }
        }
        ControlFlow::Break(outcome)
    }

    // ── call, force ────────────────────────────────────────────────────

    /// Force `target` on `args` as the call `at`. A closure gets its
    /// arguments pushed; a native runs once it has its arity, taking the
    /// missing arguments from K and running at the last one's span.
    fn enter(
        &mut self,
        target: Target,
        mut args: Vec<Value>,
        at: &FrameName,
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<Flow> {
        let entry = match target {
            Either::Left(next) => {
                if !args.is_empty() {
                    self.push_args(args, span, shell)
                        .map_err(|b| b.locate(at, span, shell))?;
                }
                return Ok(ControlFlow::Continue(next));
            }
            Either::Right(entry) => entry,
        };
        let arity = entry.decl.fixed_arity();
        if args.len() > arity {
            return Err(wrong_arity(&entry, args.len()).locate(at, span, shell));
        }
        let mut last = span;
        while args.len() < arity {
            let (value, arg_span) = self.next_arg()?;
            args.push(value);
            last = arg_span;
        }
        let site = or_call_site(last, shell);
        entry
            .run(&args, None, site, self.mooring, shell)
            .map(ControlFlow::Break)
    }

    /// A frame's rule calling `block` on `args` as the call `name`.
    fn call_block(
        &mut self,
        block: &Value,
        args: Vec<Value>,
        name: &'static str,
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<Flow> {
        shell.enter_site(name, span);
        let target = target(block).map_err(|e| Break::from(e).locate(name, span, shell))?;
        self.enter(target, args, &FrameName::Static(name), span, shell)
    }

    fn guard_release(
        &mut self,
        release: &Value,
        resource: Value,
        outcome: Settled<Value>,
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<Flow> {
        let ending = exit_case(&outcome, |_| Value::UNIT, shell);
        let grace = self.mooring.cleanup_grace;
        let shielded = shell.scope().shielded(grace);
        // Room asked at guard entry.
        self.push(Frame::Cleanup { outcome }, shell);
        shell.control_mut().scope = shielded;
        self.call_block(release, vec![resource, ending], "guard", span, shell)
    }

    /// Open `redirs`, push their frame, lay their streams; nothing when empty.
    fn push_redirect(
        &mut self,
        redirs: &Redirects<String>,
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<()> {
        if redirs.is_empty() {
            return Ok(());
        }
        self.room(1, shell)?;
        let (streams, writes) = redirect::open(redirs, span, self.mooring, shell)?;
        self.push(Frame::Redirect { writes, span }, shell);
        shell.control_mut().io = Arc::new(streams);
        Ok(())
    }

    // ── Rules on a computation closure ─────────────────────────────────

    fn eval(
        &mut self,
        comp: &Arc<Comp>,
        span: Option<Span>,
        env: Env,
        shell: &mut Shell,
    ) -> Settled<Flow> {
        let operation = operation_name(&comp.item);
        let is_call = operation.is_none();
        let name = operation.unwrap_or_else(|| call_name(&comp.item, &env, shell.sig()));
        // The one poll of the loop. A λ only binds: its body polls.
        shell.poll().map_err(|b| b.locate(&name, span, shell))?;
        let flow = if is_call {
            shell.enter_site(name.clone(), span);
            self.eval_call(comp, span, env, shell)
        } else {
            self.eval_rules(comp, &name, span, env, shell)
        };
        match flow.map_err(|b| b.locate(&name, span, shell))? {
            ControlFlow::Break(v) => Ok(ControlFlow::Break(v)),
            ControlFlow::Continue((target, args)) => self.enter(target, args, &name, span, shell),
        }
    }

    fn eval_call(
        &mut self,
        comp: &Arc<Comp>,
        span: Option<Span>,
        env: Env,
        shell: &mut Shell,
    ) -> Settled<ControlFlow<Value, Call>> {
        match &comp.item {
            CompKind::Force(val) => Ok(ControlFlow::Continue((
                target_val(val, env, shell.sig())?,
                Vec::new(),
            ))),
            CompKind::App { head, args } => {
                let args = args
                    .iter()
                    .map(|arg| Value::close(&arg.item, &env, shell.sig()))
                    .collect::<Result<Vec<_>, _>>()?;
                // A forced head is one call with its arguments.
                let target = match &head.item {
                    CompKind::Force(val) => target_val(val, env, shell.sig())?,
                    _ => Either::Left((Arc::clone(head), env)),
                };
                Ok(ControlFlow::Continue((target, args)))
            }
            CompKind::Exec(exec) => self.dispatch_exec(exec, span, &env, shell),
            _ => unreachable!("only a call lacks an operation name"),
        }
    }

    /// The rules of the operations: a value, or a call to enter. Those that observe something do so
    /// at their own site.
    fn eval_rules(
        &mut self,
        comp: &Arc<Comp>,
        name: &FrameName,
        span: Option<Span>,
        env: Env,
        shell: &mut Shell,
    ) -> Settled<ControlFlow<Value, Call>> {
        let mooring = self.mooring;
        Ok(match &comp.item {
            CompKind::Return(val) => ControlFlow::Break(Value::close(val, &env, shell.sig())?),

            CompKind::Use(module) => {
                ControlFlow::Break(shell.at_site(name.clone(), span, |shell| {
                    crate::shell::load::run_module(module, mooring, shell)
                })?)
            }

            CompKind::Rec { group, index } => {
                // ρ|occ(g), computed once: the identity after the first unfold.
                let restricted = env.restrict(group.occ());
                let mut env2 = restricted.clone();
                env2.extend(group.shape().iter().enumerate().map(|(j, (name, _))| {
                    // The unfolded member's thunk is `comp` itself, no allocation.
                    let thunk_comp = if j == *index {
                        Arc::clone(comp)
                    } else {
                        Arc::new(Spanned::synthetic(CompKind::Rec {
                            group: Arc::clone(group),
                            index: j,
                        }))
                    };
                    (
                        name.clone(),
                        Binding {
                            value: Value::thunk(thunk_comp, &restricted),
                            scheme: None,
                        },
                    )
                }));
                goto(&group.shape()[*index].1, env2)
            }

            CompKind::Abbrev(abbrev) => {
                ControlFlow::Break(Value::string(shell.dynamic.ambient.expand(abbrev)?))
            }

            CompKind::Prim(prim) => ControlFlow::Break(expr::eval_prim(prim, env, shell)?),

            CompKind::Bind {
                comp: rhs,
                pattern,
                rest,
            } => {
                let frame = Frame::To {
                    pattern: Arc::clone(pattern),
                    rest: Arc::clone(rest),
                    span: comp.span,
                    env: env.clone(),
                };
                self.try_push(frame, shell)?;
                goto(rhs, env)
            }

            CompKind::Seq { first, rest } => {
                let frame = Frame::Seq {
                    rest: Arc::clone(rest),
                    env: env.clone(),
                };
                self.try_push(frame, shell)?;
                goto(first, env)
            }

            CompKind::If { cond, then, else_ } => {
                let condition = Value::close(&cond.item, &env, shell.sig())?;
                let View::Bool(b) = condition.view() else {
                    return Err(condition.expected("if", ValueShape::Bool).into());
                };
                goto(if b { then } else { else_ }, env)
            }

            CompKind::Case {
                scrutinee,
                arms,
                rest,
            } => {
                ControlFlow::Continue(step_case(scrutinee, arms, rest.as_ref(), env, shell.sig())?)
            }

            CompKind::Pipeline { stages } => {
                ControlFlow::Break(shell.at_site(name.clone(), span, |shell| {
                    pipeline::run(stages, &env, evaluate, self.left(), mooring, shell)
                })?)
            }

            CompKind::Capture(body) => {
                self.room(1, shell)?;
                let (sink, buf) = io::new_buffer();
                self.push(Frame::Capture { buf, span }, shell);
                shell.control_mut().io_mut().stdout = sink;
                goto(body, env)
            }

            CompKind::Redirect { body, redirects } => {
                let redirs = close_redirects(redirects, &env, shell.sig())?;
                self.push_redirect(&redirs, span, shell)?;
                goto(body, env)
            }

            CompKind::Within { opts, body } => {
                let (scope, body) = shell.at_site(name.clone(), span, |shell| {
                    let opts = Value::close(&Val::Record(Arc::clone(opts)), &env, shell.sig())?;
                    let scope = WithinScope::parse(opts.as_map("within")?, shell)?;
                    Settled::Ok((scope, target_val(&body.item, env, shell.sig())?))
                })?;
                let WithinScope {
                    env_overrides,
                    cwd,
                    handlers,
                } = scope;
                if handlers.is_some() {
                    let len = shell.dynamic.ambient.handlers.len();
                    bounded(len + 1, self.handler_cap, shell)?;
                }
                if let Some(dir) = cwd {
                    self.room(1, shell)?;
                    let prior = std::mem::replace(&mut shell.cwd, dir);
                    self.push(Frame::Dir(prior), shell);
                }
                if let Some(overrides) = env_overrides {
                    shell.ambient_mut().overlay_env(&overrides);
                }
                if let Some(frame) = handlers {
                    shell.ambient_mut().handlers.push_back(Arc::new(frame));
                }
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Grant { caps, body } => {
                let cap = self.layer_cap;
                let body = shell.at_site(name.clone(), span, |shell| {
                    let c = Value::close(&Val::Record(Arc::clone(caps)), &env, shell.sig())?;
                    let caps = decode_capability_map(&c, "grant", &shell.grant_resolver())?;
                    let body = target_val(&body.item, env, shell.sig())?;
                    bounded(shell.dynamic.ambient.grants.len() + 1, cap, shell)?;
                    let layer = shell.narrowed(caps)?;
                    shell.push_layer(layer);
                    Settled::Ok(body)
                })?;
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Try {
                codes,
                body,
                handler,
            } => {
                let codes = codes
                    .as_ref()
                    .map(|codes| statuses(&Value::close(&codes.item, &env, shell.sig())?))
                    .transpose()?;
                let handler = Value::close(&handler.item, &env, shell.sig())?;
                let body = target_val(&body.item, env, shell.sig())?;
                let frame = Frame::Try {
                    codes,
                    handler,
                    span,
                };
                self.try_push(frame, shell)?;
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Guard {
                acquire,
                body,
                release,
            } => {
                // Acquire and Guard pop back to this depth; Cleanup and two arguments need three.
                self.room(3, shell)?;
                let acquire = Value::close(&acquire.item, &env, shell.sig())?;
                let body = Value::close(&body.item, &env, shell.sig())?;
                let release = Value::close(&release.item, &env, shell.sig())?;
                let acquire = target(&acquire)?;
                let shielded = shell.scope().shielded(mooring.cleanup_grace);
                let frame = Frame::Acquire {
                    body,
                    release,
                    span,
                };
                self.push(frame, shell);
                shell.control_mut().scope = shielded;
                ControlFlow::Continue((acquire, Vec::new()))
            }

            CompKind::Audit { body } => {
                let body = target_val(&body.item, env, shell.sig())?;
                self.room(1, shell)?;
                let scope = shell.local.audit.open(CapturePolicy::Bytes);
                self.push(Frame::Audit(scope), shell);
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Spawn { title, body } => {
                ControlFlow::Break(shell.at_site(name.clone(), span, |shell| {
                    let title_value = title
                        .as_ref()
                        .map(|t| Value::close(&t.item, &env, shell.sig()))
                        .transpose()?;
                    let title = title_value
                        .as_ref()
                        .map(|value| legible_title(value, "spawn"))
                        .transpose()?;
                    let body = Value::close(&body.item, &env, shell.sig())?;
                    spawn(title, body, mooring, shell)
                })?)
            }

            CompKind::Gather { body } => {
                let body = target_val(&body.item, env, shell.sig())?;
                self.room(1, shell)?;
                let group = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
                let scope = shell.scope().clone();
                let workers = WorkerParent::owning(scope, group.group());
                self.push(Frame::Gather { group, span }, shell);
                shell.control_mut().workers = workers;
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Force(_)
            | CompKind::App { .. }
            | CompKind::Exec(_)
            | CompKind::Lam { .. } => {
                unreachable!("these rules name no operation")
            }
        })
    }

    /// The command's result, or the block it calls and its arguments, with
    /// its redirect installed and, for an arm, the handlers it may see.
    fn dispatch_exec(
        &mut self,
        exec: &crate::ir::Exec,
        span: Option<Span>,
        env: &Env,
        shell: &mut Shell,
    ) -> Settled<ControlFlow<Value, (Target, Vec<Value>)>> {
        let mooring = self.mooring;
        let argv = Value::close_argv(&exec.argv, env, shell.sig())?;
        let redirs = close_redirects(&exec.redirects, env, shell.sig())?;
        Ok(match Resolution::of(&exec.head, env, shell)? {
            Resolution::Env(v) => {
                self.push_redirect(&redirs, span, shell)?;
                match v.view() {
                    View::Builtin(entry) if entry.decl.is_boundary() => ControlFlow::Break(
                        run_boundary(entry, &argv, exec.site.as_deref(), span, mooring, shell)?,
                    ),
                    _ => ControlFlow::Continue((target(&v)?, argv)),
                }
            }
            Resolution::Handler(HandlerLookup::Arm {
                thunk,
                catch_all,
                outer,
            }) => {
                let name = exec.head.written();
                // A stand-in takes what the command it stands for takes.
                match shell.session.runtime.builtins.argv_builtin(name) {
                    Some(base) => check_base_argv(&base.decl, &argv)?,
                    None => drop(check_argv(name, &argv)?),
                }
                let args = render_handler_args(catch_all.then_some(name), &argv);
                let arm = target(&thunk)?;
                if !redirs.is_empty() {
                    // Room for the redirect and the arguments, before a file is opened.
                    self.room(1 + args.len(), shell)?;
                }
                self.push_redirect(&redirs, span, shell)?;
                shell.ambient_mut().handlers = outer;
                ControlFlow::Continue((arm, args))
            }
            Resolution::Handler(HandlerLookup::ArgvBuiltin(entry)) => {
                check_base_argv(&entry.decl, &argv)?;
                self.push_redirect(&redirs, span, shell)?;
                // Argv builtins receive the original values.
                ControlFlow::Break(entry.run(&argv, None, span, mooring, shell)?)
            }
            Resolution::Program(program) => {
                let command = Command::judge(&program, exec, mooring, shell)?;
                ControlFlow::Break(command.run(
                    &argv,
                    &redirs,
                    span,
                    self.left(),
                    mooring,
                    shell,
                )?)
            }
        })
    }

    // ── Frames, and their two rules each ───────────────────────────────

    /// A frame's rule for the value `v` reaching it.
    fn returned(&mut self, frame: Frame, v: Value, shell: &mut Shell) -> Settled<Flow> {
        let mooring = self.mooring;
        match frame {
            Frame::To {
                pattern,
                rest,
                span,
                env,
            } => {
                let env =
                    pattern::bind(&pattern, &v, env).map_err(|b| b.locate("let", span, shell))?;
                Ok(ControlFlow::Continue((rest, env)))
            }

            Frame::Seq { rest, env } => {
                drop(v);
                Ok(ControlFlow::Continue((rest, env)))
            }

            Frame::Capture { buf, span } => match buf.take().whole() {
                Ok(bytes) => Ok(ControlFlow::Break(Value::bytes(bytes))),
                Err(error) => Err(Break::from(error).locate("capture", span, shell)),
            },

            Frame::Redirect { writes, span } => {
                redirect::settle(writes, Ok(v), self.left(), Some(mooring), shell)
                    .map(ControlFlow::Break)
                    .map_err(|b| b.locate("redirect", span, shell))
            }

            Frame::Try { .. } => Ok(ControlFlow::Break(v)),

            Frame::Acquire {
                body,
                release,
                span,
            } => {
                let frame = Frame::Guard {
                    release,
                    resource: v.clone(),
                    span,
                };
                // Room asked at guard entry.
                self.push(frame, shell);
                self.call_block(&body, vec![v], "guard", span, shell)
            }

            Frame::Guard {
                release,
                resource,
                span,
            } => self.guard_release(&release, resource, Ok(v), span, shell),

            Frame::Cleanup { outcome } => outcome.map(ControlFlow::Break),

            Frame::Dir(prior) => {
                shell.cwd = prior;
                Ok(ControlFlow::Break(v))
            }

            Frame::Audit(scope) => {
                let trail = shell.local.audit.close(scope);
                let outcome = exit_case(&Ok(v), Value::clone, shell);
                Ok(ControlFlow::Break(report_value(outcome, trail)))
            }

            Frame::Gather { group, span } => {
                let v = exit_worker_group(&group, Ok(v), mooring.cleanup_grace, shell)
                    .map_err(|b| b.locate("gather", span, shell))?;
                Ok(ControlFlow::Break(v))
            }
        }
    }

    /// A frame's rule for the break `s` reaching it.
    fn unwound(&mut self, frame: Frame, s: Break, shell: &mut Shell) -> Settled<Flow> {
        let mooring = self.mooring;
        match frame {
            Frame::To { pattern, .. } if matches!(&*pattern, Pattern::Name(name) if is_synthetic(name)) => {
                Err(s)
            }

            // The prelude's own steps are nothing to tell of.
            Frame::To { rest, .. } | Frame::Seq { rest, .. } => Err(match s {
                Break::Error(e) if rest.span.is_none_or(|at| shell.shows(at)) => {
                    e.abandoning_tail().into()
                }
                s => s,
            }),

            Frame::Capture { buf, .. } => {
                let total = buf.take().total;
                Err(match s {
                    Break::Error(e) if total > 0 => {
                        e.discarded(u32::try_from(total).unwrap_or(u32::MAX)).into()
                    }
                    s => s,
                })
            }

            Frame::Acquire { .. } | Frame::Cleanup { .. } => Err(s),

            Frame::Redirect { writes, span } => {
                redirect::settle(writes, Err(s), None, Some(mooring), shell)
                    .map(ControlFlow::Break)
                    .map_err(|b| b.locate("redirect", span, shell))
            }

            Frame::Dir(prior) => {
                shell.cwd = prior;
                Err(s)
            }

            Frame::Try {
                codes,
                handler,
                span,
            } => match s {
                Break::Error(e) => {
                    let (form, caught) = match codes {
                        None => ("try", Value::from_datum(e.fact(shell).record())),
                        Some(codes) => {
                            let status = e.failure_code();
                            if !codes.contains(&status) {
                                return Err(Break::Error(e));
                            }
                            ("exits", Value::from_datum(status))
                        }
                    };
                    self.call_block(&handler, vec![caught], form, span, shell)
                }
                escape @ Break::Escape(_) => Err(escape),
            },

            Frame::Guard {
                release,
                resource,
                span,
            } => self.guard_release(&release, resource, Err(s), span, shell),

            Frame::Audit(scope) => match s {
                failed @ Break::Error(_) => {
                    let trail = shell.local.audit.close(scope);
                    let outcome = exit_case(&Err(failed), Value::clone, shell);
                    Ok(ControlFlow::Break(report_value(outcome, trail)))
                }
                escape @ Break::Escape(_) => {
                    drop(shell.local.audit.close(scope));
                    Err(escape)
                }
            },

            Frame::Gather { group, .. } => {
                exit_worker_group(&group, Err(s), mooring.cleanup_grace, shell)
                    .map(ControlFlow::Break)
            }
        }
    }
}

// ── Boundaries ───────────────────────────────────────────────────────────

impl Machine<'_> {
    /// Step until the stack is empty: `Ok` on a value, `Err` on a halt, under
    /// the nested-machine depth guard. The register comes back however it ends.
    /// A panic has no continuation: the stack is dropped, which unlinks its
    /// staged files and stops its gathers' workers, and the cwd and the trail's
    /// state come back too.
    fn run(self, shell: &mut Shell) -> Settled<Value> {
        if shell.local.machine_depth >= NESTED_MACHINE_LIMIT {
            return Err(Error::new(StateFailure::Depth {
                kind: DepthKind::NativeReentry,
                limit: NESTED_MACHINE_LIMIT.into(),
            })
            .into());
        }
        shell.local.machine_depth += 1;
        let register = Arc::clone(&shell.dynamic);
        let cwd = shell.cwd.clone();
        let trail = shell.local.audit.active_policy();
        let Self {
            mut comp,
            mut env,
            mut stk,
        } = self;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop {
                match stk.step(&comp, env, shell) {
                    ControlFlow::Break(answer) => break answer,
                    ControlFlow::Continue((c, e)) => (comp, env) = (c, e),
                }
            }
        }));
        shell.local.machine_depth -= 1;
        shell.dynamic = register;
        result.unwrap_or_else(|payload| {
            drop(stk);
            shell.cwd = cwd;
            shell.local.audit.rewind(trail);
            std::panic::resume_unwind(payload)
        })
    }
}

/// `spawn [TITLE] BODY`: run `body` on a worker of its own, as its own closed
/// machine, and return its handle; the title names it to people.
///
/// Buffered: stdout/stderr accumulate in per-handle buffers, which `await`
/// replays to the awaiter's own streams.  The worker's own `Shell` is the only
/// one the body touches, so "blocks discard their state" falls out of the
/// thread's lifecycle with no boundary ceremony.
fn spawn(title: Option<&str>, body: Value, mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    if title.is_none() && mooring.worker_title == TitlePolicy::Required {
        return Err(Error::invalid("spawn", InvalidCause::TitleRequired).into());
    }
    body.expect_block("spawn")?;
    let handle = spawn_child(
        mooring,
        shell,
        Birth::Spawn { title },
        move |mooring, child| apply(body, Vec::new(), mooring, child),
    )?;
    Ok(Value::handle(handle))
}

/// The initial configuration ⟨M, ρ, ψ | ε⟩, run to an answer.
pub(crate) fn evaluate(
    comp: Arc<Comp>,
    env: Env,
    held: Left<'_>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    Machine {
        comp,
        env,
        stk: Stack {
            held,
            ..Stack::new(mooring, shell)
        },
    }
    .run(shell)
}

/// Force a closed value on its arguments; a host supplies all of them. A
/// saturated builtin runs without a machine. `f` drops before the machine
/// runs, and its captured environment with it.
pub(crate) fn apply(
    f: Value,
    args: Vec<Value>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let target = target(&f)?;
    drop(f);
    let mut stk = Stack::new(mooring, shell);
    // A host's arguments are given by the call that is running.
    let site = &shell.dynamic.control.site;
    let (name, span) = (site.name.clone(), site.at().copied());
    match stk.enter(target, args, &name, span, shell)? {
        ControlFlow::Break(v) => Ok(v),
        ControlFlow::Continue((comp, env)) => Machine { comp, env, stk }.run(shell),
    }
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::fact::ExitCode as _;
    use crate::fact::Reason;
    use crate::io::Sink;
    use crate::ir::{GroupNode, Occ, Phrase};
    use crate::process::CancelCause;
    use crate::process::Scope;
    use crate::shell::evaluator::{run_source, run_source_under, with_capture};
    use crate::shell::runtime::{Escape, Stop, captured};
    use crate::source::SourceOrigin;
    use crate::test_helper::deep::on_a_small_stack;
    use crate::test_helper::{BOOM, core_shell, fresh_shell, shell_with};
    use crate::ty::Ty;
    use crate::typecheck::builtins::{fun, pure, scheme, thunk};

    /// Run every phrase of `source` through the machine, returning the span of
    /// the last too: `run_phrases` without its leases, the session untouched.
    fn run_spanned(source: &str, m: &Mooring, shell: &mut Shell) -> (Settled<Value>, Option<Span>) {
        let file = shell.install_script_context(&SourceOrigin::named("<machine>"), source);
        let top = crate::compile::compile_and_typecheck(
            source,
            crate::test_helper::core_schemes(),
            file,
            None,
            crate::typecheck::Unit::Script,
            &crate::process::SessionScope::default().child(),
            &mut crate::compile::no_modules,
        )
        .expect("compile");
        let mut env = shell.env.clone();
        let mut ended = (Ok(Value::UNIT), None);
        for phrase in &top.phrases {
            ended = match &phrase.item {
                Phrase::Run(comp) => (
                    evaluate(comp.clone(), env.clone(), None, m, shell),
                    comp.span,
                ),
                Phrase::Define { pattern, comp, .. } => {
                    let bound = evaluate(comp.clone(), env.clone(), None, m, shell)
                        .and_then(|value| pattern::bind(pattern, &value, env.clone()));
                    match bound {
                        Ok(extended) => env = extended,
                        Err(broke) => return (Err(broke), comp.span),
                    }
                    (Ok(Value::UNIT), None)
                }
            };
        }
        ended
    }

    fn error(out: Settled<Value>) -> Error {
        match out {
            Err(Break::Error(error)) => error,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    fn native(
        scheme: fn(&mut crate::ty::Binders) -> Ty,
        body: crate::builtin::BuiltinBody,
    ) -> Value {
        Value::builtin(Arc::new(BuiltinEntry::new(
            "native".into(),
            scheme,
            "test-only",
            body,
        )))
    }

    fn eval(comp: CompKind, shell: &mut Shell) -> Settled<Value> {
        let comp = Arc::new(Spanned::synthetic(comp));
        evaluate(comp, shell.env.clone(), None, &Mooring::adrift(), shell)
    }

    fn depth(kind: DepthKind, limit: usize) -> Reason {
        Reason::State(Box::new(StateFailure::Depth {
            kind,
            limit: limit.into(),
        }))
    }

    /// Given arguments a path head is a program call, and offers nothing.
    #[cfg(unix)]
    #[test]
    fn an_argless_path_head_that_is_no_program_offers_itself_as_text() {
        use crate::authority::grant::value::{Grant, Side, listed};
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("plain");
        std::fs::write(&file, "").unwrap();
        for path in [tmp.path(), &file].map(crate::path::shown) {
            for granted in [true, false] {
                let mut shell = core_shell();
                if !granted {
                    shell
                        .ambient_mut()
                        .grants
                        .push(crate::test_helper::layer(Grant {
                            allow: Side {
                                run: listed([]),
                                ..Side::default()
                            },
                            ..Grant::default()
                        }));
                }
                let offer = format!("to use the path as text, write `#'{path}'#`");
                let mut offered = |source: &str| {
                    let hints = error(run_source(source, &mut shell)).hints().to_vec();
                    hints.iter().filter(|hint| ***hint == *offer).count()
                };
                assert_eq!(offered(&path), 1, "{path}, granted={granted}");
                for source in [format!("{path} x"), format!("^{path}")] {
                    assert_eq!(offered(&source), 0, "{source}, granted={granted}");
                }
            }
        }
    }

    /// The bytes nested captures drop are summed into one note.
    #[test]
    fn a_capture_that_does_not_become_its_value_writes_nothing() {
        for (source, discarded) in [
            (
                "let x = !{ echo ab; let y = !{ echo cde; fail [status: 1, message: 'x'] }; echo z }; return $x",
                Some(7),
            ),
            (
                "let x = !{ echo ab; fail [status: 1, message: 'x']; echo later }; return $x",
                Some(3),
            ),
            ("let x = !{ echo ab; exit 3; echo z }; return $x", None),
        ] {
            let mut shell = core_shell();
            let (out, written) = with_capture(&mut shell, |shell| run_source(source, shell));
            assert!(written.bytes.is_empty(), "{source}");
            match (out, discarded) {
                (Err(Break::Escape(Escape::Exit(3))), None) => {}
                (Err(Break::Error(e)), Some(discarded)) => {
                    let unwound = e.unwound();
                    assert_eq!(
                        (unwound.discarded, unwound.abandoned_tail),
                        (discarded, true)
                    );
                }
                (other, _) => panic!("{source}: {other:?}"),
            }
        }
    }

    #[test]
    fn an_exit_passes_a_chain_and_a_try() {
        for source in [
            "exit 5 ? true",
            "try { let _ = [a: !{exit 5}, b: !{fail [status: 1, message: 'later']}]; return () } { |_| return () }",
        ] {
            let out = run_source(source, &mut core_shell());
            assert!(
                matches!(out, Err(Break::Escape(Escape::Exit(5)))),
                "{source}: {out:?}"
            );
        }
    }

    // ── functions and their arguments ──────────────────────────────────

    /// A λ or a native meeting any frame but its argument, or none, or a value
    /// meeting one: checked code never does, so each is an invariant failure.
    #[test]
    fn an_ill_formed_application_is_an_invariant_failure() {
        let unit = || Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit)));
        let lam = CompKind::Lam {
            param: "x".into(),
            body: unit(),
        };
        let native = CompKind::Force(Val::Variable("has".into()));
        for function in [lam, native].map(|f| Arc::new(Spanned::synthetic(f))) {
            for comp in [
                CompKind::Bind {
                    comp: Arc::clone(&function),
                    pattern: Arc::new(Pattern::Name("y".into())),
                    rest: unit(),
                },
                CompKind::Seq {
                    first: Arc::clone(&function),
                    rest: unit(),
                },
                CompKind::Capture(Arc::clone(&function)),
                function.item.clone(),
            ] {
                let mut shell = core_shell();
                let shown = format!("{comp:?}");
                let failure = error(eval(comp, &mut shell));
                assert_eq!(failure.reason, unapplied_function().reason, "{shown}");
                assert!(matches!(shell.io().stdout, Sink::Stdout), "{shown}");
            }
        }
        let value = CompKind::App {
            head: Arc::new(Spanned::synthetic(CompKind::Return(Val::Int(5)))),
            args: Box::new([Spanned::synthetic(Val::Int(1))]),
        };
        let failure = error(eval(value, &mut core_shell()));
        assert_eq!(failure.reason, not_a_function(&Value::int(5)).reason);
    }

    /// Wherever a native met its last argument, its refusal is located at the
    /// command that supplied it, and the caller's site is restored.
    #[test]
    fn a_natives_refusal_is_located_at_the_command_that_saturates_it() {
        for source in ["nth $[5] $[[1]]", "let held = nth $[5]\nheld $[[1]]"] {
            let mut shell = core_shell();
            let before = shell.dynamic.control.site.clone();
            let (out, span) = run_spanned(source, &Mooring::adrift(), &mut shell);
            let provenance = error(out).provenance.expect("a located refusal");
            assert_eq!(
                (provenance.name(), provenance.at().map(|at| at.span)),
                ("nth", span),
                "{source}"
            );
            assert_eq!(shell.dynamic.control.site, before, "{source}");
        }
    }

    /// A callback's arguments are placed at the native's call, and so is a native that takes
    /// the last of them, whatever the callback called first.
    #[test]
    fn a_callbacks_argument_is_placed_at_the_call_that_applies_it() {
        let step = "let step = { |acc| echo once; int }";
        let call = "fold-lines $step $[0] << 'bad'";
        let mut shell = fresh_shell();
        let mut ran = |source: String| {
            let run = crate::protocol::Run::captured(source, SourceOrigin::named("<test>"));
            shell.run(run).expect_ran()
        };

        let crate::shell::runtime::End::Err(failed) = ran(format!("{step}\n{call}")) else {
            panic!("`bad` is no integer")
        };
        let site = failed.provenance.expect("a place").site();
        assert_eq!((site.line, site.col), (2, 1));

        let source = format!("{step}\nlet r = audit {{\n{call}\n}}\nreturn $r[outcome]");
        let crate::shell::runtime::End::Ok(outcome) = ran(source) else {
            panic!("`audit` reports the failure")
        };
        let View::Variant { payload, .. } = outcome.view() else {
            panic!("an outcome: {outcome}")
        };
        let data = crate::data::FOValue::try_from(payload).expect("plain data");
        let record = <crate::fact::ErrorRecord as crate::data::datum::Datum>::decode(&data)
            .expect("an error record");
        assert_eq!((record.site.line, record.site.col), (3, 1), "{record:?}");
    }

    /// A host supplies every argument: fewer is unapplied, more than a
    /// builtin's arity is its arity refusal, exactly its arity runs it with
    /// no machine (a full nesting budget does not refuse it).
    #[test]
    fn host_apply_needs_exactly_the_arguments_a_function_takes() {
        let mut shell = core_shell();
        let mooring = Mooring::adrift();
        let block = run_source("{ |a b| return $[$a + $b] }", &mut shell).expect("a block");
        let nth = Value::builtin(shell.lookup_builtin("nth").expect("nth builtin").into());
        let ones = |n| vec![Value::int(1); n];
        for f in [&block, &nth] {
            for supplied in 0..2 {
                let failure = error(apply(f.clone(), ones(supplied), &mooring, &mut shell));
                assert_eq!(
                    failure.reason,
                    unapplied_function().reason,
                    "{supplied} of 2"
                );
            }
        }
        assert_eq!(
            apply(block.clone(), ones(2), &mooring, &mut shell).unwrap(),
            Value::int(2)
        );
        let over = error(apply(nth.clone(), ones(3), &mooring, &mut shell));
        assert!(
            matches!(over.reason, Reason::Invalid(f) if matches!(f.detail.cause, InvalidCause::Arity { .. }))
        );

        shell.local.machine_depth = NESTED_MACHINE_LIMIT;
        let args = vec![Value::int(0), Value::list(ones(1))];
        assert_eq!(
            apply(nth, args, &mooring, &mut shell).unwrap(),
            Value::int(1)
        );
        let refused = error(apply(block, ones(2), &mooring, &mut shell));
        assert_eq!(
            refused.reason,
            depth(DepthKind::NativeReentry, NESTED_MACHINE_LIMIT)
        );
    }

    // ── closures ───────────────────────────────────────────────────────

    #[test]
    fn a_closure_captures_only_the_names_it_mentions() {
        let mut shell = core_shell();
        let source = "let big = 'payload'\n\
                      let k = $[1]\n\
                      let none = { $[1] }\n\
                      let some = { echo $big }\n\
                      let decode = from-json-at\n\
                      let even = { |n| if $[$n == 0] { return true } else { odd $[$n - 1] } }\n\
                      let odd = { |n| if $[$n == 0] { return false } else { even $[$n - $k] } }\n\
                      even $[10]";
        assert_eq!(run_source(source, &mut shell).unwrap(), Value::bool(true));
        for (name, holds_big, holds_k) in [
            ("none", false, false),
            ("some", true, false),
            ("decode", false, false),
            ("even", false, true),
            ("odd", false, true),
        ] {
            let env = captured(shell.env.get(name));
            let holds = |free| env.binding(free).is_some();
            assert_eq!((holds("big"), holds("k")), (holds_big, holds_k), "{name}");
        }
        let View::Thunk { comp, env } = shell.env.get("decode").unwrap().view() else {
            panic!("an under-applied boundary is a block")
        };
        let mentioned = Occ::of(comp);
        assert!(env.iter().all(|(name, _)| mentioned.contains(name)));
    }

    #[test]
    fn a_redefined_recursive_function_lets_its_predecessor_go() {
        let mut shell = core_shell();
        let source = "let f = { |n| if $[$n == 0] { return 0 } else { f $[$n - 1] } }";
        for _ in 0..2 {
            run_source(source, &mut shell).expect("define f");
            assert!(captured(shell.env.get("f")).binding("f").is_none());
        }
    }

    /// Two runs, as two turns: within one, the grouping pre-pass would lift
    /// the later `let` above `h`.
    #[test]
    fn a_definition_made_after_a_closure_is_invisible_to_it() {
        let mut shell = core_shell();
        run_source("let h = { zqx-cmd }", &mut shell).expect("define h");
        let out = run_source("let zqx-cmd = { $[1] }\n!$h", &mut shell);
        assert!(out.is_err(), "{out:?}");
    }

    /// A worker's body does not hold what it is done with: `big`'s environment
    /// is gone by the time the body's own closure runs.
    #[test]
    fn a_spawned_body_drops_its_captures_as_it_goes() {
        let mut shell = core_shell();
        let unit: fn(&mut crate::ty::Binders) -> Ty = |_| thunk(pure(Ty::unit()));
        let big = native(
            unit,
            crate::builtin::BuiltinBody::Static(|_, _, _| Ok(Value::UNIT)),
        );
        let View::Builtin(entry) = big.view() else {
            unreachable!("a native")
        };
        let held = Arc::downgrade(entry);
        let gone: fn(&mut crate::ty::Binders) -> Ty = |_| thunk(pure(Ty::bool()));
        let probe = native(
            gone,
            crate::builtin::BuiltinBody::Captured(Arc::new(move |_, _, _| {
                Ok(Value::bool(held.upgrade().is_none()))
            })),
        );
        for (name, value, scheme) in [("big", big, unit), ("probe", probe, gone)] {
            shell.set_var(name.into(), value, crate::ty::Binders::close(scheme));
        }
        let source = "let last = { probe }\nreturn { !$big; !$last }";
        let body = run_source(source, &mut shell).expect("a block");
        shell.env = Env::EMPTY;
        let mooring = Mooring::adrift();
        let worker = spawn(None, body, &mooring, &mut shell).expect("a birth");
        let worker = worker.expect_handle("spawn").unwrap();
        let dropped = crate::shell::concurrency::await_handle(worker, "await", &mut shell);
        assert_eq!(dropped.unwrap(), Value::bool(true));
    }

    /// Each unfold of a recursive group allocates nothing its next one repeats.
    #[test]
    fn a_recursive_call_reuses_its_node_and_its_environment() {
        let mut shell = core_shell();
        let mooring = Mooring::adrift();
        let mut stk = Stack::new(&mooring, &shell);
        let recursive = |names: &[&str]| {
            let body = || Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit)));
            let members = names
                .iter()
                .map(|name| (Name::from(*name), body()))
                .collect();
            let group = GroupNode::new(members);
            Arc::new(Spanned::synthetic(CompKind::Rec { group, index: 0 }))
        };
        let mut unfold = |comp: &Arc<Comp>, env: Env| {
            let ControlFlow::Continue((_, env)) = stk.step(comp, env, &mut shell) else {
                panic!("an unfold")
            };
            env
        };
        let forced = |env: &Env, name: &str| {
            let thunk = env.get(name).expect("a member is bound");
            let Either::Left(forced) = target(thunk).expect("a thunk") else {
                panic!("a block")
            };
            forced
        };

        let session = core_shell().env;
        let (odd, inside) = forced(
            &unfold(&recursive(&["even", "odd"]), session.clone()),
            "odd",
        );
        let again = unfold(&odd, inside.clone());
        assert!(captured(again.get("even")).ptr_eq(&inside));

        let solo = recursive(&["f"]);
        let (member, _) = forced(&unfold(&solo, session), "f");
        assert!(Arc::ptr_eq(&member, &solo));
    }

    #[test]
    fn a_refused_map_entry_is_located_at_its_operand() {
        use crate::ir::Prim;
        use crate::syntax::Keyed;
        let mut shell = core_shell();
        let file = shell.install_script_context(&SourceOrigin::named("<map>"), "0123456789");
        let span = Some(Span::new(file, 2, 6));
        let bad = || Spanned::with_span(span, Val::Int(1));
        for entry in [Keyed::Entry(bad(), bad()), Keyed::Spread(bad())] {
            let map = CompKind::Prim(Prim::Map(Box::new([entry])));
            let located = error(eval(map, &mut shell)).provenance.unwrap();
            assert_eq!(located.at().map(|at| at.span), span);
        }
    }

    // ── unwinding ──────────────────────────────────────────────────────

    /// What a caller of the machine may read of ψ, the cwd and the trail.
    fn outside(shell: &Shell) -> (*const Dynamic, CwdPath, Option<CapturePolicy>) {
        let register = Arc::as_ptr(&shell.dynamic);
        (
            register,
            shell.cwd.clone(),
            shell.local.audit.active_policy(),
        )
    }

    /// A panic under each form that changes ψ, the cwd or the trail, and under what stages a
    /// file, with a run around it and with none.
    #[test]
    fn a_panic_leaves_the_shell_as_the_machine_found_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::path::shown(dir.path());
        for body in [
            format!("within [dir: #'{path}'#] {{ boom }}"),
            format!("if true {{ cd #'{path}'#; boom }}"),
            "grant [] { boom }".into(),
            "guard { () } { |_| boom } { |_ _| () }".into(),
            format!("boom > #'{path}/out'#"),
            "audit { boom }".into(),
            "within [handlers: [:, kk: { |_| boom }]] { kk }".into(),
        ] {
            let mut shell = shell_with(&BOOM);
            let staged = || std::fs::read_dir(dir.path()).unwrap().count();

            let before = outside(&shell);
            let run = std::panic::AssertUnwindSafe(|| run_source(&body, &mut shell));
            assert!(std::panic::catch_unwind(run).is_err(), "{body}");
            assert_eq!(outside(&shell), before, "{body}");
            assert_eq!(shell.local.machine_depth, 0, "{body}");
            assert_eq!(staged(), 0, "{body}");

            let origin = SourceOrigin::named("<test>");
            let run = crate::protocol::Run::captured(body.clone(), origin);
            let ending = shell.run(run).expect_ran();
            assert!(
                matches!(ending, crate::shell::runtime::End::Panic(_)),
                "{body}"
            );
            assert_eq!(outside(&shell), before, "{body}");
            assert_eq!(staged(), 0, "{body}");
        }
    }

    // ── the laws ───────────────────────────────────────────────────────

    /// A change of ψ has no frame, so a loop through one is a loop.
    #[test]
    fn a_loop_through_a_scope_keeps_a_bounded_stack() {
        let mut shell = core_shell();
        shell.set_stack_limit(8);
        let source = "let loop = { |n| if $[$n == 0] { return $[0] } else { \
                      within [env: [:, A: b]] { loop $[$n - 1] } } }\nloop $[100000]";
        assert_eq!(run_source(source, &mut shell).unwrap(), Value::int(0));
    }

    fn grant_depth(len: usize) -> Value {
        Value::int(i64::try_from(len).expect("a few layers"))
    }

    /// `grant { λ }` applied, which no source says: β keeps the grant, and only a resumed frame
    /// or the machine's end gives the grants back.
    #[test]
    fn a_function_under_a_grant_takes_its_argument_under_it() {
        let probe = native(
            |_| thunk(pure(Ty::int())),
            crate::builtin::BuiltinBody::Static(|_, _, shell| {
                Ok(grant_depth(shell.dynamic.ambient.grants.len()))
            }),
        );
        let mut shell = core_shell();
        let depth = shell.dynamic.ambient.grants.len();
        let lam = CompKind::Lam {
            param: "x".into(),
            body: Arc::new(Spanned::synthetic(CompKind::Force(Val::Variable(
                "probe".into(),
            )))),
        };
        let scheme = crate::ty::Binders::close(|_| thunk(pure(Ty::int())));
        shell.set_var("probe".into(), probe, Arc::clone(&scheme));
        let body = Value::thunk(Arc::new(Spanned::synthetic(lam)), &shell.env);
        shell.set_var("body".into(), body, scheme);
        let grant = CompKind::Grant {
            caps: crate::ir::FieldsNode::from_entries(Vec::new()),
            body: Spanned::synthetic(Val::Variable("body".into())),
        };
        let applied = CompKind::App {
            head: Arc::new(Spanned::synthetic(grant)),
            args: Box::new([Spanned::synthetic(Val::Int(1))]),
        };
        assert_eq!(eval(applied, &mut shell).unwrap(), grant_depth(depth + 1));
        assert_eq!(shell.dynamic.ambient.grants.len(), depth);
    }

    // ── depth ──────────────────────────────────────────────────────────

    #[test]
    fn handlers_and_layers_pile_up_to_the_limit_and_no_further() {
        for scope in ["within [handlers: [:]]", "grant []"] {
            let mut shell = core_shell();
            shell.set_stack_limit(200);
            let source = format!("let loop = {{ |n| {scope} {{ loop $n }} }}\nloop $[0]");
            let refused = error(run_source(&source, &mut shell));
            assert_eq!(refused.reason, depth(DepthKind::EvalStack, 200), "{scope}");
        }
    }

    /// What was laid before the machine began counts for nothing.
    #[test]
    fn a_limit_bounds_what_a_machine_lays_and_not_what_it_found() {
        let mut shell = core_shell();
        for _ in 0..3 {
            shell.push_session_capabilities(crate::authority::policy::Layer::root());
        }
        let arm = run_source("return { |_| () }", &mut shell).unwrap();
        shell.install_handler("plugged".into(), arm);
        shell.set_stack_limit(1);
        for source in ["grant [] { () }", "within [handlers: [:]] { () }"] {
            assert_eq!(
                run_source(source, &mut shell).unwrap(),
                Value::UNIT,
                "{source}"
            );
        }
    }

    /// An arm of the outermost handler sees none, and may lay as many as the machine found and
    /// the limit allow.
    #[test]
    fn an_arm_lays_handlers_up_to_the_bound_of_the_list() {
        const LIMIT: usize = 8;
        for (laid, admitted) in [(3 + LIMIT, true), (4 + LIMIT, false)] {
            let mut shell = core_shell();
            let arm = format!(
                "return {{ |_| let loop = {{ |n| if $[$n == 0] {{ () }} else {{ \
                 within [handlers: [:]] {{ loop $[$n - 1] }} }} }}; loop $[{laid}] }}"
            );
            let arm = run_source(&arm, &mut shell).unwrap();
            shell.install_handler("deep".into(), arm);
            for name in ["other", "third"] {
                let arm = run_source("return { |_| () }", &mut shell).unwrap();
                shell.install_handler(name.into(), arm);
            }
            shell.set_stack_limit(LIMIT);
            let ran = run_source("deep", &mut shell);
            if admitted {
                assert_eq!(ran.unwrap(), Value::UNIT);
            } else {
                assert_eq!(error(ran).reason, depth(DepthKind::EvalStack, LIMIT));
            }
        }
    }

    /// A native takes the arguments of its own call with no room on the stack.
    #[test]
    fn a_native_called_by_another_name_takes_no_room() {
        let mut shell = core_shell();
        shell.set_stack_limit(1);
        let source = "let f = $nth\nf $[0] $[[42]]";
        assert_eq!(run_source(source, &mut shell).unwrap(), Value::int(42));
    }

    /// `let prev = f …` is no tail call: each level holds a frame.
    #[test]
    fn stack_cap_refuses_and_leaves_stdout_untouched() {
        let mut shell = core_shell();
        shell.session.stack_limit = 4;
        let source = "let f = { |n| if $[$n <= 0] { return $[0] } else { \
                      let prev = !{ f $[$n - 1] }; return $[$n + $prev] } }\nf $[100]";
        let refused = error(run_source(source, &mut shell));
        assert_eq!(refused.reason, depth(DepthKind::EvalStack, 4));
        assert!(matches!(shell.io().stdout, Sink::Stdout));
    }

    #[test]
    fn recursion_through_map_uses_the_eval_stack() {
        on_a_small_stack(|| {
            const LIMIT: usize = 10_000;
            let mut shell = fresh_shell();
            shell.set_stack_limit(LIMIT);
            let source = "let f = { |n| if $[$n == 0] { return $[0] } else { \
                          let r = map { |k| f $k } [$[$n - 1]]; return $[$r[0] + 1] } }\nf $[1000]";
            assert_eq!(run_source(source, &mut shell).unwrap(), Value::int(1000));
            let refused = error(run_source("f $[100000]", &mut shell));
            assert_eq!(refused.reason, depth(DepthKind::EvalStack, LIMIT));
        });
    }

    /// A host callback nests one machine per level, on 2 MiB, a quarter of a
    /// worker's stack.
    #[test]
    fn nested_machines_fit_a_worker_stack() {
        static REENTER: [BuiltinEntry; 1] = [BuiltinEntry::new(
            std::borrow::Cow::Borrowed("re-enter"),
            |_| thunk(fun(thunk(pure(Ty::int())), pure(Ty::int()))),
            "test-only: force a callback on the host stack",
            crate::builtin::BuiltinBody::Static(|args, mooring, shell| {
                apply(args[0].clone(), vec![], mooring, shell)
            }),
        )];
        on_a_small_stack(|| {
            let source = "let f = { |n| if $[$n <= 0] { return $[0] } else { \
                          re-enter { f $[$n - 1] } } }\nf $[100000]";
            let refused = error(run_source(source, &mut shell_with(&REENTER)));
            assert_eq!(
                refused.reason,
                depth(DepthKind::NativeReentry, NESTED_MACHINE_LIMIT)
            );
        });
    }

    /// Delivery is one loop: native handlers that fail at once feed the next
    /// frame, never the host stack.
    #[test]
    fn delivering_a_failure_through_native_handlers_never_grows_the_host_stack() {
        on_a_small_stack(|| {
            let mut shell = core_shell();
            let before = shell.dynamic.control.site.clone();
            let handler = native(
                |_| thunk(fun(Ty::unit(), pure(Ty::unit()))),
                crate::builtin::BuiltinBody::Static(|_, _, _| Err(unapplied_function().into())),
            );
            let mooring = Mooring::adrift();
            let mut stk = Stack::new(&mooring, &shell);
            for _ in 0..10_000 {
                let frame = Frame::Try {
                    codes: None,
                    handler: handler.clone(),
                    span: None,
                };
                stk.push(frame, &shell);
            }
            let outcome = stk.resume(Err(unapplied_function().into()), &mut shell);
            assert!(matches!(outcome, ControlFlow::Break(Err(_))));
            assert!(stk.k.is_empty());
            assert_eq!(shell.dynamic.control.site, before);
        });
    }

    // ── cancellation ───────────────────────────────────────────────────

    #[test]
    fn a_stop_met_as_a_redirect_settles_is_placed_at_it() {
        let unit: fn(&mut crate::ty::Binders) -> Ty = |_| thunk(pure(Ty::unit()));
        let strike = native(
            unit,
            crate::builtin::BuiltinBody::Static(|_, mooring, _| {
                mooring.home.cancel(CancelCause::Cancelled);
                Ok(Value::UNIT)
            }),
        );
        let mut shell = core_shell();
        let scheme = crate::ty::Binders::close(unit);
        shell.set_var("strike".into(), strike, scheme);
        let dir = tempfile::tempdir().unwrap();
        let path = crate::path::shown(dir.path().join("out"));
        let source = format!("if true {{\n    !{{ strike }} > #'{path}'#\n}}");
        let run = crate::protocol::Run::captured(source, SourceOrigin::named("<test>"));
        let ending = shell.run(run).expect_ran();
        let crate::shell::runtime::End::Stopped(Stop { at: Some(at), .. }) = ending else {
            panic!("a placed stop: {ending:?}")
        };
        assert_eq!((at.name(), at.site().line), ("redirect", 2));
    }

    /// A loop of forces stops, as a block does, located where it met the stop.
    #[test]
    fn a_cancelled_run_stops_located() {
        for source in [
            "let f = { !$f }\n!$f",
            "if true { let x = $[1]; return $x }",
        ] {
            let mut shell = core_shell();
            let mooring = Mooring::adrift();
            shell.control_mut().scope = Scope::clone(&mooring.home);
            mooring.home.cancel(CancelCause::Cancelled);
            let (out, _) = run_spanned(source, &mooring, &mut shell);
            assert!(
                matches!(
                    out,
                    Err(Break::Escape(Escape::Stopped(Stop { at: Some(_), .. })))
                ),
                "{source}: {out:?}"
            );
        }
    }

    /// A λ polls at its body, and a native as it runs.
    #[test]
    fn an_application_polls_cancellation() {
        let mut shell = core_shell();
        let block = run_source("{ |x| return $x }", &mut shell).expect("a block");
        let native = Value::builtin(shell.lookup_builtin("length").expect("length").into());
        let mooring = Mooring::adrift();
        shell.control_mut().scope = Scope::clone(&mooring.home);
        mooring.home.cancel(CancelCause::Interrupted);
        for f in [block, native] {
            let stopped = apply(f.clone(), vec![Value::EMPTY_LIST], &mooring, &mut shell);
            assert_eq!(stopped.expect_err("a pending stop").code(), 130, "{f}");
        }
    }

    /// Whatever the head of its call, a redirect opens nothing past a stop:
    /// neither a truncated file nor one replaced by a body that did nothing.
    #[test]
    fn a_cancelled_run_leaves_a_redirects_file_alone() {
        let unit: fn(&mut crate::ty::Binders) -> Ty = |_| thunk(pure(Ty::unit()));
        let strike = native(
            unit,
            crate::builtin::BuiltinBody::Static(|_, mooring, _| {
                mooring.home.cancel(CancelCause::Cancelled);
                Ok(Value::UNIT)
            }),
        );
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let path = crate::path::shown(&out);
        for call in [
            "echo new",
            "to-line new",
            "^true",
            "f",
            "!$f",
            "!{ return () }",
        ] {
            for redirect in [">", ">~"] {
                let mut shell = core_shell();
                let scheme = crate::ty::Binders::close(unit);
                shell.set_var("strike".into(), strike.clone(), scheme);
                std::fs::write(&out, "old").unwrap();
                let source = format!(
                    "let f = {{ return () }}\nif true {{ strike; {call} {redirect} #'{path}'# }}"
                );
                let mooring = Mooring::adrift();
                shell.control_mut().scope = Scope::clone(&mooring.home);
                let ended = run_source_under(&source, &mooring, &mut shell);
                assert!(
                    matches!(ended, Err(Break::Escape(Escape::Stopped(_)))),
                    "{source}: {ended:?}"
                );
                assert_eq!(std::fs::read_to_string(&out).unwrap(), "old", "{source}");
            }
        }
    }

    /// The stop a callback raises is met before the next element.
    #[test]
    fn map_polls_cancellation_between_elements() {
        let mut shell = fresh_shell();
        let map = shell.scope_lookup("map").expect("prelude map").clone();
        let callback = native(
            scheme::length,
            crate::builtin::BuiltinBody::Static(|_, mooring, _| {
                assert!(!mooring.home.is_cancelled(), "visited a second element");
                mooring.home.cancel(CancelCause::Interrupted);
                Ok(Value::int(0))
            }),
        );
        let mooring = Mooring::adrift();
        shell.control_mut().scope = Scope::clone(&mooring.home);
        let lists = Value::list(vec![Value::EMPTY_LIST; 2]);
        let stopped = apply(map, vec![callback, lists], &mooring, &mut shell);
        assert_eq!(stopped.expect_err("a stop").code(), 130);
    }
}
