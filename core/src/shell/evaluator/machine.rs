//! CBPV machine ⟨M, ρ | K⟩: a computation `M` closed by `ρ`, and the stack
//! `K` of frames waiting on it. A rule produces a value for `K` or enters
//! another closure; [`Stack::resume`] delivers values and failures to `K`;
//! a λ or a native takes its arguments from `K` ([`Stack::next_arg`]). No
//! state holds a returned value or a function awaiting arguments.

use crate::fact::{
    CallOrForce, CountRule, DepthKind, ErrorFact, EvalFailure, ExitCase, Expected, InvalidCause,
    InvariantFailure, Reason, StateFailure, ValueShape, tag,
};
use either::Either;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::builtin::BuiltinEntry;
use crate::io::{self, Sink};
use crate::ir::{CaseArm, CommandName, CommandWord, Comp, CompKind, Prim, Val, is_synthetic};
use crate::process::Scope;
use crate::shell::concurrency::{
    Birth, WorkerGroupGuard, WorkerGroupOwner, WorkerParent, exit_worker_group, legible_title,
    spawn_child,
};
use crate::shell::exec::command::LookupFailure;
use crate::shell::exec::pipeline;
use crate::shell::exec::redirect::RedirectState;
use crate::shell::exec::resolve::Resolution;
use crate::shell::grant::decode_capability_map;
use crate::shell::runtime::{
    Binding, Break, CapturePolicy, DisplacedSite, Env, Error, Escape, FrameHandle, FrameName,
    HandlerArity, HandlerFrame, HandlerLookup, Mooring, Settled, Shell, Signature, TitlePolicy,
    TrailScope, Value, View, report_value,
};
use crate::source::{Span, Spanned};
use crate::syntax::{Name, Pattern, Redirects};
use crate::ty::Site;

use super::expr;
use super::pattern;
use super::scope::{WithinScope, WithinUndo};

// ── The stack ─────────────────────────────────────────────────────────

/// The M and ρ of ⟨M, ρ | K⟩.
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
        _ => Err(Error::new(Reason::Evaluation(Box::new(
            EvalFailure::Apply {
                operation: CallOrForce::Force,
                found: v.found(),
            },
        )))),
    }
}

/// A literal block runs in place, without forming a [`Value`].
fn target_val(val: &Val, env: Env, sig: &Signature) -> Result<Target, Error> {
    match val {
        Val::Thunk(node) => Ok(Either::Left((Arc::clone(node.shape()), env))),
        _ => target(&Value::close(val, &env, sig)?),
    }
}

/// A rule's result as the `Step` it stands for: `Break` is an outcome still
/// to be delivered to K.
fn settle(flow: Settled<Flow>) -> Step {
    match flow {
        Ok(ControlFlow::Continue(next)) => ControlFlow::Continue(next),
        Ok(ControlFlow::Break(v)) => ControlFlow::Break(Ok(v)),
        Err(b) => ControlFlow::Break(Err(b)),
    }
}

/// The rule entering the closure `comp` in `env`.
fn goto(comp: &Arc<Comp>, env: Env) -> ControlFlow<Value, Call> {
    ControlFlow::Continue((Either::Left((Arc::clone(comp), env)), Vec::new()))
}

/// `case`: the chosen arm, applied to the payload.
fn step_case(
    scrutinee: &Spanned<Val>,
    arms: &[CaseArm],
    env: Env,
    sig: &Signature,
) -> Result<Call, Error> {
    let value = Value::close(&scrutinee.item, &env, sig)?;
    let View::Variant { label, payload } = value.view() else {
        return Err(value.expected("case", Expected::Shape(ValueShape::Variant)));
    };
    let Some(arm) = arms.iter().find(|arm| &arm.tag.item == label) else {
        let handled = arms.iter().map(|arm| arm.tag.item.to_string()).collect();
        return Err(Error::new(Reason::Evaluation(Box::new(
            EvalFailure::CaseArm {
                tag: label.to_string(),
                handled,
            },
        ))));
    };
    Ok((
        Either::Left((Arc::clone(&arm.body), env)),
        vec![payload.clone()],
    ))
}

/// A pending elimination form. `To` and `Seq` retain the environment of their syntax.
enum Frame {
    /// Adjacent tail calls share one restoration point.
    CallSite(Box<DisplacedSite>),
    /// `M to x. N`: `bind` is the `Bind` node itself, read for its pattern,
    /// rest and span.
    To {
        bind: Arc<Comp>,
        env: Env,
    },
    Seq {
        rest: Arc<Comp>,
        env: Env,
    },
    /// `□ V`: an argument awaiting a forced function; `span` is its call's.
    Arg {
        value: Value,
        span: Option<Span>,
    },
    /// A halt drops `buf`: a capture that does not become its value commits
    /// nothing.
    Capture {
        prev: Sink,
        buf: io::ByteBuffer,
        span: Option<Span>,
    },
    Redirect(Box<RedirectState>),
    Unmask {
        hidden: Vec<(FrameHandle, HandlerFrame)>,
    },
    Try {
        handler: Value,
        span: Option<Span>,
    },
    Acquire {
        body: Value,
        release: Value,
        prev: Scope,
        span: Option<Span>,
    },
    Guard {
        release: Value,
        resource: Value,
        span: Option<Span>,
    },
    Cleanup {
        outcome: Settled<Value>,
        /// The current scope before the cleanup's shield, restored on pop
        /// and on abandon.
        prev: Scope,
    },
    Within(WithinUndo),
    /// Where its layer sits: a session frame pushed above survives the pop.
    Grant(usize),
    Audit {
        scope: TrailScope,
    },
    /// Restores the outer worker parent before settling the group's workers.
    Gather {
        group: WorkerGroupGuard,
        parent: WorkerParent,
        span: Option<Span>,
    },
}

/// Large frame states are boxed: any alone would exceed the cap.
const _: () = assert!(std::mem::size_of::<Frame>() <= 128);

/// The continuation K, under the run's mooring.
struct Stack<'m> {
    frames: Vec<Frame>,
    /// Provenance frames do not consume the computational stack budget.
    call_site_frames: usize,
    mooring: &'m Mooring<'m>,
}

impl<'m> Stack<'m> {
    fn new(mooring: &'m Mooring<'m>) -> Self {
        Self {
            frames: Vec::new(),
            call_site_frames: 0,
            mooring,
        }
    }
}

/// The configuration ⟨M, ρ | K⟩.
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
        CompKind::Try { .. } => "try",
        CompKind::Guard { .. } => "guard",
        CompKind::Capture(_) => "capture",
        CompKind::Pipeline { .. } => "pipeline",
        CompKind::Redirect { .. } => "redirect",
        CompKind::Within { .. } => "within",
        CompKind::Grant { .. } => "grant",
        CompKind::Spawn { .. } => "spawn",
        CompKind::Gather { .. } => "gather",
        CompKind::Audit { .. } => "audit",
        CompKind::Tilde(_) => "~",
        CompKind::Use(_) => "use",
    };
    Some(FrameName::Static(name))
}

/// A call's name: its head as written, or what it forces or applies.
fn call_name(comp: &CompKind) -> FrameName {
    let forced = |val| forced_name(val).map(FrameName::from);
    match comp {
        CompKind::Force(val) => forced(val).unwrap_or(FrameName::Static("!")),
        CompKind::App { head, .. } => match &head.item {
            CompKind::Force(val) => forced(val),
            _ => None,
        }
        .unwrap_or(FrameName::Static("apply")),
        CompKind::Exec(exec) => FrameName::from(exec.head.name().written().into_owned()),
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

fn exit_case(outcome: &Settled<Value>, shell: &Shell) -> Value {
    let ending: ExitCase<ErrorFact> = match outcome {
        Ok(_) => ExitCase::Ok,
        Err(Break::Error(error)) => ExitCase::Err(error.fact(shell)),
        Err(Break::Escape(Escape::Exit(code))) => ExitCase::Exited(*code),
        Err(Break::Escape(Escape::Stopped(stop))) => ExitCase::Stopped(stop.cause),
    };
    let (label, payload) = match ending {
        ExitCase::Ok => (tag::OK, Value::UNIT),
        ExitCase::Err(fact) => (tag::ERR, Value::from_datum(fact.record())),
        ExitCase::Exited(code) => (tag::EXITED, Value::int(code.into())),
        ExitCase::Stopped(cause) => (tag::STOPPED, Value::from_datum(cause)),
    };
    Value::variant(label, Some(payload))
}

fn capture_overflowed() -> Error {
    Error::new(Reason::State(Box::new(StateFailure::CaptureLimit(
        io::SINK_BUFFER_CAP.into(),
    ))))
}

/// A value reached an argument: checked applications force their heads.
fn not_a_function(v: &Value) -> Error {
    Error::new(Reason::Invariant(Box::new(
        InvariantFailure::AppliedUnforcedValue(v.shape()),
    )))
}

/// A λ or native finding no argument in K: unreachable on checked IR.
fn unapplied_function() -> Error {
    Error::new(Reason::Invariant(Box::new(
        InvariantFailure::UnappliedFunction,
    )))
}

/// A spanless computation stands at the innermost call site.
fn or_call_site(span: Option<Span>, shell: &Shell) -> Option<Span> {
    span.or_else(|| shell.local.audit.call_site().span())
}

/// A boundary runs saturated: inference η-expands an under-applied call, so
/// a call that is not is one the checker never saw.
fn run_boundary(
    entry: &BuiltinEntry,
    argv: &[Value],
    site: Option<&Arc<Site>>,
    span: Option<Span>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    if argv.len() != entry.decl.fixed_arity() {
        return Err(wrong_arity(entry, argv.len()));
    }
    super::call::run_native(entry, argv, site, span, mooring, shell)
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

/// A directory or plain file ran as a command.
/// `e`, offering a path head given no arguments as text: it was most likely
/// meant as such.
fn offer_path_as_text(e: Error, head: &CommandWord, argv: &[Value]) -> Error {
    match head.name() {
        path @ (CommandName::Path(_) | CommandName::TildePath(_)) if argv.is_empty() => e
            .with_hint(format!(
                "to use the path as text, write `#'{}'#`",
                path.written()
            )),
        _ => e,
    }
}

fn render_handler_args(name: &str, arity: HandlerArity, argv: &[Value]) -> Vec<Value> {
    let list = Value::list(
        Value::render_argv(argv)
            .into_iter()
            .map(Value::string)
            .collect(),
    );
    match arity {
        HandlerArity::CatchAll => vec![Value::string(name), list],
        HandlerArity::Unary => vec![list],
    }
}

/// Room for frames, handed out only after the stack cap check.
struct Slot<'a, 'm> {
    stk: &'a mut Stack<'m>,
    count: usize,
}

impl Slot<'_, '_> {
    fn push(self, frame: Frame) {
        self.extend(std::iter::once(frame));
    }

    fn extend(self, frames: impl ExactSizeIterator<Item = Frame>) {
        assert_eq!(frames.len(), self.count, "push must match its reservation");
        for frame in frames {
            self.stk.push_frame(frame);
        }
    }
}

impl<'m> Stack<'m> {
    fn push_frame(&mut self, frame: Frame) {
        let call_site = usize::from(matches!(frame, Frame::CallSite(_)));
        self.frames.push(frame);
        self.call_site_frames += call_site;
    }

    fn pop_frame(&mut self) -> Option<Frame> {
        let frame = self.frames.pop()?;
        self.call_site_frames -= usize::from(matches!(frame, Frame::CallSite(_)));
        Some(frame)
    }

    /// The stack cap: refuse `n` more frames past `shell.session.stack_limit`,
    /// before any effect — every pushing rule calls this first.
    fn room(&self, n: usize, shell: &Shell) -> Settled<()> {
        let depth = self.frames.len() - self.call_site_frames;
        if depth + n > shell.session.stack_limit {
            return Err(Error::new(Reason::State(Box::new(StateFailure::Depth {
                kind: DepthKind::EvalStack,
                limit: shell.session.stack_limit.into(),
            })))
            .into());
        }
        Ok(())
    }

    fn reserve(&mut self, shell: &Shell) -> Settled<Slot<'_, 'm>> {
        self.reserve_n(1, shell)
    }

    fn reserve_n(&mut self, count: usize, shell: &Shell) -> Settled<Slot<'_, 'm>> {
        self.room(count, shell)?;
        Ok(Slot { stk: self, count })
    }

    /// One `Arg` frame per argument, the first on top, where the head's
    /// first λ meets it.
    fn push_args(&mut self, args: Vec<Value>, span: Option<Span>, shell: &Shell) -> Settled<()> {
        self.reserve_n(args.len(), shell)?.extend(
            args.into_iter()
                .rev()
                .map(|value| Frame::Arg { value, span }),
        );
        Ok(())
    }

    /// A function's next argument, from K: only provenance and `try` frames
    /// lie between a function and its arguments. Any other frame is left in
    /// place for [`Self::resume`] to unwind.
    fn next_arg(&mut self, shell: &mut Shell) -> Settled<(Value, Option<Span>)> {
        loop {
            let Some(Frame::CallSite(_) | Frame::Try { .. } | Frame::Arg { .. }) =
                self.frames.last()
            else {
                return Err(unapplied_function().into());
            };
            match self.pop_frame() {
                Some(Frame::CallSite(prev)) => shell.local.audit.restore_site(*prev),
                Some(Frame::Try { .. }) => {}
                Some(Frame::Arg { value, span }) => {
                    shell.poll().map_err(|b| b.locate("apply", span, shell))?;
                    return Ok((value, span));
                }
                _ => unreachable!("the top frame was just inspected"),
            }
        }
    }

    fn step(&mut self, comp: &Arc<Comp>, mut env: Env, shell: &mut Shell) -> Step {
        let flow = if let CompKind::Lam { param, body } = &comp.item {
            self.next_arg(shell).map(|(value, _)| {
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
        match settle(flow) {
            ControlFlow::Break(outcome) => self.resume(outcome, shell),
            next @ ControlFlow::Continue(_) => next,
        }
    }

    /// Deliver `outcome` to K: each frame's return or unwind rule, until one
    /// enters a closure or K is empty.
    fn resume(&mut self, mut outcome: Settled<Value>, shell: &mut Shell) -> Step {
        while let Some(frame) = self.pop_frame() {
            let flow = match outcome {
                Ok(v) => self.returned(frame, v, shell),
                Err(b) => self.unwound(frame, b, shell),
            };
            match settle(flow) {
                ControlFlow::Break(next) => outcome = next,
                entered @ ControlFlow::Continue(_) => return entered,
            }
        }
        ControlFlow::Break(outcome)
    }

    // ── call, force ────────────────────────────────────────────────────

    fn enter_call(&mut self, name: impl Into<FrameName>, span: Option<Span>, shell: &mut Shell) {
        if let Some(prev) = shell.enter_frame(name, span)
            && !matches!(self.frames.last(), Some(Frame::CallSite(_)))
        {
            self.push_frame(Frame::CallSite(Box::new(prev)));
        }
    }

    /// Force `target` on `args` as the call `at`. A closure gets its
    /// arguments pushed; a native runs once it has its arity, taking the
    /// missing arguments from K and running at the last one's span. Never
    /// call it inside an `at_site` bracket: it may pop frames.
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
        if !args.is_empty() {
            shell.poll().map_err(|b| b.locate("apply", span, shell))?;
        }
        let mut last = span;
        while args.len() < arity {
            let (value, arg_span) = self.next_arg(shell)?;
            args.push(value);
            last = arg_span;
        }
        self.run_native(&entry, &args, last, shell)
            .map(ControlFlow::Break)
    }

    fn enter_value(&mut self, f: &Value, args: Vec<Value>, shell: &mut Shell) -> Settled<Flow> {
        let target = target(f)?;
        self.enter(target, args, &FrameName::Static("apply"), None, shell)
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
        self.enter_call(name, span, shell);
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
        let mooring = self.mooring;
        let ending = exit_case(&outcome, shell);
        let slot = self.reserve(shell).expect("room reserved at guard entry");
        let prev = shell.shield(mooring.cleanup_grace);
        slot.push(Frame::Cleanup { outcome, prev });
        self.call_block(release, vec![resource, ending], "guard", span, shell)
    }

    fn run_native(
        &self,
        entry: &BuiltinEntry,
        args: &[Value],
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<Value> {
        super::call::run_native(
            entry,
            args,
            None,
            or_call_site(span, shell),
            self.mooring,
            shell,
        )
    }

    /// `push_redirect(redirs)`: nothing when empty, else install and push
    /// the `Redirect` frame.
    fn push_redirect(
        &mut self,
        redirs: &Redirects<String>,
        span: Option<Span>,
        shell: &mut Shell,
    ) -> Settled<()> {
        let mooring = self.mooring;
        if redirs.is_empty() {
            return Ok(());
        }
        let slot = self.reserve(shell)?;
        let state = RedirectState::install(redirs, span, mooring, shell)?;
        slot.push(Frame::Redirect(Box::new(state)));
        Ok(())
    }

    // ── Rules on a computation closure ─────────────────────────────────

    /// No frame is popped inside a rule's provenance bracket: it closes,
    /// checks, installs and pushes there, and `enter` runs after.
    fn eval(
        &mut self,
        comp: &Arc<Comp>,
        span: Option<Span>,
        env: Env,
        shell: &mut Shell,
    ) -> Settled<Flow> {
        let (name, flow) = if let Some(name) = operation_name(&comp.item) {
            let flow = shell.at_site(name.clone(), span, |shell| {
                self.eval_rules(comp, span, env, shell)
                    .map_err(|b| b.locate(&name, span, shell))
            });
            (name, flow)
        } else {
            let name = call_name(&comp.item);
            self.enter_call(name.clone(), span, shell);
            let flow = self
                .eval_call(comp, span, env, shell)
                .map_err(|b| b.locate(&name, span, shell));
            (name, flow)
        };
        match flow? {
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
                shell.poll()?;
                let args = args
                    .iter()
                    .map(|arg| Value::close(&arg.item, &env, shell.sig()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ControlFlow::Continue((
                    Either::Left((Arc::clone(head), env)),
                    args,
                )))
            }
            CompKind::Exec(exec) => self.dispatch_exec(exec, span, &env, shell),
            _ => unreachable!("only a call lacks an operation name"),
        }
    }

    /// The rules under an `at_site` bracket: a value, or a call to enter.
    fn eval_rules(
        &mut self,
        comp: &Arc<Comp>,
        span: Option<Span>,
        env: Env,
        shell: &mut Shell,
    ) -> Settled<ControlFlow<Value, Call>> {
        let mooring = self.mooring;
        Ok(match &comp.item {
            CompKind::Return(val) => ControlFlow::Break(Value::close(val, &env, shell.sig())?),

            CompKind::Use(module) => {
                ControlFlow::Break(crate::shell::load::run_module(module, mooring, shell)?)
            }

            CompKind::Rec { group, index } => {
                shell.poll()?;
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

            CompKind::Tilde(path) => ControlFlow::Break(Value::string(
                path.shown(&shell.dynamic_env.require_home()?),
            )),

            CompKind::Prim(prim) => ControlFlow::Break(expr::eval_prim(prim, env, shell)?),

            CompKind::Bind {
                comp: rhs,
                pattern: _,
                rest: _,
            } => {
                shell.poll()?;
                self.reserve(shell)?.push(Frame::To {
                    bind: Arc::clone(comp),
                    env: env.clone(),
                });
                goto(rhs, env)
            }

            CompKind::Seq { first, rest } => {
                shell.poll()?;
                self.reserve(shell)?.push(Frame::Seq {
                    rest: Arc::clone(rest),
                    env: env.clone(),
                });
                goto(first, env)
            }

            CompKind::If { cond, then, else_ } => {
                let condition = Value::close(&cond.item, &env, shell.sig())?;
                let View::Bool(b) = condition.view() else {
                    return Err(condition
                        .expected("if", Expected::Shape(ValueShape::Bool))
                        .into());
                };
                goto(if b { then } else { else_ }, env)
            }

            CompKind::Case { scrutinee, arms } => {
                ControlFlow::Continue(step_case(scrutinee, arms, env, shell.sig())?)
            }

            CompKind::Pipeline { stages } => {
                ControlFlow::Break(pipeline::run(stages, &env, evaluate, mooring, shell)?)
            }

            CompKind::Capture(body) => {
                let slot = self.reserve(shell)?;
                let (sink, buf) = io::new_buffer();
                let prev = std::mem::replace(&mut shell.io.stdout, sink);
                slot.push(Frame::Capture { prev, buf, span });
                goto(body, env)
            }

            CompKind::Redirect { body, redirects } => {
                let redirs = close_redirects(redirects, &env, shell.sig())?;
                self.push_redirect(&redirs, span, shell)?;
                goto(body, env)
            }

            CompKind::Within { opts, body } => {
                let opts = Value::close(&Val::Record(Arc::clone(opts)), &env, shell.sig())?;
                let scope = WithinScope::parse(opts.as_map("within")?, shell)?;
                let body = target_val(body, env, shell.sig())?;
                let slot = self.reserve(shell)?;
                slot.push(Frame::Within(scope.enter(shell)));
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Grant { caps, body } => {
                let c = Value::close(&Val::Record(Arc::clone(caps)), &env, shell.sig())?;
                let caps = decode_capability_map(&c, "grant", &shell.grant_resolver())?;
                let body = target_val(body, env, shell.sig())?;
                let slot = self.reserve(shell)?;
                let at = shell.dynamic_env.grants.len();
                shell.dynamic_env.grants.push(caps);
                shell.audit_deputy_prefixes();
                slot.push(Frame::Grant(at));
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Try { body, handler } => {
                let handler = Value::close(handler, &env, shell.sig())?;
                let body = target_val(body, env, shell.sig())?;
                self.reserve(shell)?.push(Frame::Try { handler, span });
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Guard {
                acquire,
                body,
                release,
            } => {
                // Acquire and Guard pop back to this depth; Cleanup and two Args need three slots.
                self.room(3, shell)?;
                shell.poll()?;
                let acquire = Value::close(acquire, &env, shell.sig())?;
                let body = Value::close(body, &env, shell.sig())?;
                let release = Value::close(release, &env, shell.sig())?;
                let acquire = target(&acquire)?;
                let slot = self.reserve(shell).expect("room reserved at guard entry");
                let prev = shell.shield(mooring.cleanup_grace);
                slot.push(Frame::Acquire {
                    body,
                    release,
                    prev,
                    span,
                });
                ControlFlow::Continue((acquire, Vec::new()))
            }

            CompKind::Audit { body } => {
                let body = target_val(body, env, shell.sig())?;
                let slot = self.reserve(shell)?;
                slot.push(Frame::Audit {
                    scope: shell.local.audit.open(CapturePolicy::Bytes),
                });
                ControlFlow::Continue((body, Vec::new()))
            }

            CompKind::Spawn { title, body } => {
                let title_value = title
                    .as_ref()
                    .map(|t| Value::close(&t.item, &env, shell.sig()))
                    .transpose()?;
                let title = title_value
                    .as_ref()
                    .map(|value| legible_title(value, "spawn"))
                    .transpose()?;
                let body = Value::close(body, &env, shell.sig())?;
                ControlFlow::Break(spawn(title, body, mooring, shell)?)
            }

            CompKind::Gather { body } => {
                let body = target_val(body, env, shell.sig())?;
                let slot = self.reserve(shell)?;
                let group = WorkerGroupGuard::new(WorkerGroupOwner::Gather);
                let parent = std::mem::replace(
                    &mut shell.local.worker_parent,
                    WorkerParent::owning(shell.scope.clone(), group.group()),
                );
                slot.push(Frame::Gather {
                    group,
                    parent,
                    span,
                });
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
    /// its redirect (and a handler's `Unmask`) already installed.
    fn dispatch_exec(
        &mut self,
        exec: &crate::ir::Exec,
        span: Option<Span>,
        env: &Env,
        shell: &mut Shell,
    ) -> Settled<ControlFlow<Value, (Target, Vec<Value>)>> {
        let mooring = self.mooring;
        shell.poll()?;
        let argv = Value::close_argv(&exec.argv, env, shell.sig())?;
        let redirs = close_redirects(&exec.redirects, env, shell.sig())?;
        Ok(match Resolution::of(&exec.head, env, shell) {
            Resolution::Env(v) => {
                self.push_redirect(&redirs, span, shell)?;
                match v.view() {
                    View::Builtin(entry) if entry.decl.is_boundary() => ControlFlow::Break(
                        run_boundary(entry, &argv, exec.site.as_ref(), span, mooring, shell)?,
                    ),
                    _ => ControlFlow::Continue((target(&v)?, argv)),
                }
            }
            Resolution::Handler(HandlerLookup::Frame(entry, depth)) => {
                self.push_redirect(&redirs, span, shell)?;
                let slot = self.reserve(shell)?;
                let hidden = shell.dynamic_env.handlers.strip_matched(depth);
                slot.push(Frame::Unmask { hidden });
                let args = render_handler_args(&entry.name, entry.arity, &argv);
                ControlFlow::Continue((target(&entry.thunk)?, args))
            }
            Resolution::Handler(HandlerLookup::ArgvBuiltin(entry)) => {
                self.push_redirect(&redirs, span, shell)?;
                // Argv builtins receive the original values.
                ControlFlow::Break(super::call::run_native(
                    &entry, &argv, None, span, mooring, shell,
                )?)
            }
            Resolution::External(command) => {
                let offer = |e| offer_path_as_text(e, &exec.head, &argv);
                let command = command.lookup(&shell.dynamic_env.grants, shell.baseline());
                let names_no_program = matches!(
                    command.state(),
                    Err(LookupFailure::Missing(missing)) if missing.names_no_program()
                );
                let command = command
                    .admit(mooring, shell)
                    .map_err(|b| b.map_error(offer))?
                    .map_lookup_error(|e| if names_no_program { offer(e) } else { e });
                ControlFlow::Break(command.run(&argv, &redirs, span, mooring, shell)?)
            }
        })
    }

    // ── Frames, and their two rules each ───────────────────────────────

    fn resume_to(bind: &Arc<Comp>, env: Env, value: &Value, shell: &Shell) -> Settled<Next> {
        let CompKind::Bind { pattern, rest, .. } = &bind.item else {
            unreachable!("a To frame's `bind` is always a Bind comp")
        };
        let env =
            pattern::bind(pattern, value, env).map_err(|b| b.locate("let", bind.span, shell))?;
        Ok((Arc::clone(rest), env))
    }

    /// A frame's rule for the value `v` reaching it.
    fn returned(&mut self, frame: Frame, v: Value, shell: &mut Shell) -> Settled<Flow> {
        let mooring = self.mooring;
        match frame {
            Frame::CallSite(prev) => {
                shell.local.audit.restore_site(*prev);
                Ok(ControlFlow::Break(v))
            }
            Frame::To { bind, env } => {
                Self::resume_to(&bind, env, &v, shell).map(ControlFlow::Continue)
            }

            Frame::Seq { rest, env } => {
                drop(v);
                Ok(ControlFlow::Continue((rest, env)))
            }

            Frame::Arg { span, .. } => {
                Err(Break::from(not_a_function(&v)).locate("apply", span, shell))
            }

            Frame::Capture { prev, buf, span } => {
                shell.io.stdout = prev;
                let retained = buf.take();
                if retained.is_whole() {
                    Ok(ControlFlow::Break(Value::bytes(retained.bytes)))
                } else {
                    Err(Break::from(capture_overflowed()).locate("capture", span, shell))
                }
            }

            Frame::Redirect(state) => {
                state.commit(mooring, shell)?;
                Ok(ControlFlow::Break(v))
            }

            Frame::Try { .. } => Ok(ControlFlow::Break(v)),

            Frame::Acquire {
                body,
                release,
                prev,
                span,
            } => {
                shell.scope = prev;
                self.reserve(shell)
                    .expect("room reserved at guard entry")
                    .push(Frame::Guard {
                        release,
                        resource: v.clone(),
                        span,
                    });
                self.call_block(&body, vec![v], "guard", span, shell)
            }

            Frame::Guard {
                release,
                resource,
                span,
            } => self.guard_release(&release, resource, Ok(v), span, shell),

            Frame::Cleanup { outcome, prev } => {
                shell.scope = prev;
                outcome.map(ControlFlow::Break)
            }

            undo @ (Frame::Unmask { .. } | Frame::Within(_) | Frame::Grant(_)) => {
                undo.abandon(shell);
                Ok(ControlFlow::Break(v))
            }

            Frame::Audit { scope } => {
                let trail = shell.local.audit.close(scope);
                Ok(ControlFlow::Break(report_value(Ok(v), trail)))
            }

            Frame::Gather {
                group,
                parent,
                span,
            } => {
                shell.local.worker_parent = parent;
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
            Frame::CallSite(prev) => {
                let at = shell.local.audit.call_site();
                let s = s.locate(at.name(), at.span(), shell);
                shell.local.audit.restore_site(*prev);
                Err(s)
            }
            Frame::To { bind, .. } => {
                let CompKind::Bind { pattern, .. } = &bind.item else {
                    unreachable!("a To frame's `bind` is always a Bind comp")
                };
                Err(match s {
                    Break::Error(e) if !matches!(pattern.as_ref(), Pattern::Name(name) if is_synthetic(name)) => {
                        e.abandoning_tail().into()
                    }
                    s => s,
                })
            }

            Frame::Seq { .. } => Err(match s {
                Break::Error(e) => e.abandoning_tail().into(),
                s @ Break::Escape(_) => s,
            }),

            Frame::Capture { prev, buf, .. } => {
                shell.io.stdout = prev;
                let total = buf.take().total;
                Err(match s {
                    Break::Error(e) if total > 0 => {
                        e.discarded(u32::try_from(total).unwrap_or(u32::MAX)).into()
                    }
                    s => s,
                })
            }

            Frame::Arg { .. } => Err(s),

            Frame::Acquire { prev, .. } | Frame::Cleanup { prev, .. } => {
                shell.scope = prev;
                Err(s)
            }

            Frame::Redirect(state) => {
                state.abort(mooring, shell);
                Err(s)
            }

            undo @ (Frame::Unmask { .. } | Frame::Within(_) | Frame::Grant(_)) => {
                undo.abandon(shell);
                Err(s)
            }

            Frame::Try { handler, span } => match s {
                Break::Error(e) => {
                    let record = Value::from_datum(e.fact(shell).record());
                    self.call_block(&handler, vec![record], "try", span, shell)
                }
                escape @ Break::Escape(_) => Err(escape),
            },

            Frame::Guard {
                release,
                resource,
                span,
            } => self.guard_release(&release, resource, Err(s), span, shell),

            Frame::Audit { scope, .. } => match s {
                Break::Error(e) => {
                    let trail = shell.local.audit.close(scope);
                    let record = e.fact(shell);
                    Ok(ControlFlow::Break(report_value(Err(record), trail)))
                }
                escape @ Break::Escape(_) => {
                    drop(shell.local.audit.close(scope));
                    Err(escape)
                }
            },

            Frame::Gather { group, parent, .. } => {
                shell.local.worker_parent = parent;
                group.end(mooring.cleanup_grace);
                Err(s)
            }
        }
    }
}

impl Frame {
    /// Unwind the frame's dynamic bindings and resources without producing a result.
    fn abandon(self, shell: &mut Shell) {
        match self {
            Self::CallSite(prev) => shell.local.audit.restore_site(*prev),
            Self::Capture { prev, .. } => shell.io.stdout = prev,
            Self::Redirect(state) => state.abandon(shell),
            Self::Unmask { hidden } => shell.dynamic_env.handlers.restore_matched(hidden),
            Self::Audit { scope, .. } => drop(shell.local.audit.close(scope)),
            Self::Within(undo) => undo.apply(shell),
            Self::Grant(at) => shell.dynamic_env.grants.remove(at),
            Self::Acquire { prev, .. } | Self::Cleanup { prev, .. } => shell.scope = prev,
            Self::Gather { parent, .. } => shell.local.worker_parent = parent,
            Self::To { .. }
            | Self::Seq { .. }
            | Self::Arg { .. }
            | Self::Try { .. }
            | Self::Guard { .. } => {}
        }
    }
}

// ── Boundaries ───────────────────────────────────────────────────────────

impl Machine<'_> {
    /// Step until the stack is empty: `Ok` on a value, `Err` on a halt, under
    /// the nested-machine depth guard. `catch_unwind` around the loop; on
    /// panic, `abandon` walks every frame top-down before resuming.
    fn run(self, shell: &mut Shell) -> Settled<Value> {
        if shell.local.machine_depth >= NESTED_MACHINE_LIMIT {
            return Err(Error::new(Reason::State(Box::new(StateFailure::Depth {
                kind: DepthKind::NativeReentry,
                limit: NESTED_MACHINE_LIMIT.into(),
            })))
            .into());
        }
        shell.local.machine_depth += 1;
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
        match result {
            Ok(answer) => answer,
            Err(payload) => {
                while let Some(frame) = stk.pop_frame() {
                    frame.abandon(shell);
                }
                std::panic::resume_unwind(payload);
            }
        }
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
        move |mooring, child| apply_owned(body, Vec::new(), mooring, child),
    )?;
    Ok(Value::handle(handle))
}

/// The initial configuration ⟨M, ρ | ε⟩, run to an answer.
pub(crate) fn evaluate(
    comp: Arc<Comp>,
    env: Env,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    Machine {
        comp,
        env,
        stk: Stack::new(mooring),
    }
    .run(shell)
}

/// Run what entering a closed value left: an answer needs no machine.
fn run_entered(entered: Settled<Flow>, stk: Stack<'_>, shell: &mut Shell) -> Settled<Value> {
    match entered? {
        ControlFlow::Break(v) => Ok(v),
        ControlFlow::Continue((comp, env)) => Machine { comp, env, stk }.run(shell),
    }
}

/// Force a closed value on its arguments; a host supplies all of them. A
/// saturated builtin runs without a machine.
pub(crate) fn apply(
    f: &Value,
    args: Vec<Value>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let mut stk = Stack::new(mooring);
    let entered = stk.enter_value(f, args, shell);
    run_entered(entered, stk, shell)
}

/// Like [`apply`], consuming `f` so its captured environment drops before the
/// machine runs.
pub(crate) fn apply_owned(
    f: Value,
    args: Vec<Value>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let mut stk = Stack::new(mooring);
    let entered = stk.enter_value(&f, args, shell);
    drop(f);
    run_entered(entered, stk, shell)
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::io::Retained;
    use crate::ir::{GroupNode, Occ, Phrase};
    use crate::shell::evaluator::{run_source, with_capture};
    use crate::shell::runtime::{Break, Escape, Stop, captured};
    use crate::ty::{Binders, Ty};
    use std::borrow::Cow;

    fn run_with(source: &str, mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
        let top = compile(source, shell);
        run_top(&top, mooring, shell)
    }

    /// Run every phrase of `top` through the machine: a `Define` binds
    /// into a local `Env` with `pattern::bind`, a `Run` phrase's
    /// value is the previous one, mirroring `run_phrases`'s shape without
    /// its lease machinery, irrelevant to what these tests probe. The
    /// session env is left untouched: these bindings carry no scheme.
    fn run_top(top: &crate::ir::Toplevel, mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
        let mut env = shell.env.clone();
        let mut value = Ok(Value::UNIT);
        for phrase in &top.phrases {
            match &phrase.item {
                Phrase::Run(comp) => {
                    value = evaluate(comp.clone(), env.clone(), mooring, shell);
                    value.as_ref().map_err(Clone::clone)?;
                }
                Phrase::Define { pattern, comp, .. } => {
                    let v = evaluate(comp.clone(), env.clone(), mooring, shell)?;
                    env = pattern::bind(pattern, &v, env)?;
                    value = Ok(Value::UNIT);
                }
            }
        }
        value
    }

    /// `source` checked as a script whose spans name a file of the shell.
    fn compile(source: &str, shell: &mut Shell) -> crate::ir::Toplevel {
        let file =
            shell.install_script_context(&crate::source::SourceOrigin::named("<machine>"), source);
        crate::compile::compile_and_typecheck(
            source,
            crate::test_helper::core_schemes(),
            file,
            None,
            crate::typecheck::Unit::Script,
            &mut crate::compile::no_modules,
        )
        .expect("compile")
    }

    fn new_shell() -> Shell {
        crate::test_helper::core_shell()
    }

    /// The hints `source` fails with, when it fails.
    #[cfg(unix)]
    fn failure_hints(source: &str, shell: &mut Shell) -> Vec<String> {
        match run_source(source, shell) {
            Err(Break::Error(e)) => {
                let rendered = e.render(shell.sources(), None, shell.exit_hints());
                let compact = e.compact(shell.exit_hints());
                let hints: Vec<_> = crate::io::ansi::strip(&compact)
                    .lines()
                    .filter_map(|line| line.trim().strip_prefix("hint: ").map(str::to_owned))
                    .collect();
                let mut previous = 0;
                for hint in &hints {
                    assert_eq!(rendered.matches(hint.as_str()).count(), 1, "{rendered}");
                    let at = rendered.find(hint).expect("full report retains the hint");
                    assert!(at >= previous, "{rendered}");
                    previous = at + hint.len();
                }
                hints
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// The first hint `source` fails with, when it fails.
    #[cfg(unix)]
    fn failure_hint(source: &str, shell: &mut Shell) -> Option<String> {
        failure_hints(source, shell).into_iter().next()
    }

    #[cfg(unix)]
    const AS_TEXT: &str = "to use the path as text, write";

    /// A path head given no arguments offers itself as text, whether a grant
    /// refuses it or it names a directory or plain file; given arguments, it
    /// is a program call and offers nothing.
    #[cfg(unix)]
    #[test]
    fn an_argless_path_head_that_is_no_program_offers_itself_as_text() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = crate::path::shown(tmp.path());
        let file = tmp.path().join("plain");
        std::fs::write(&file, "").unwrap();
        let file = crate::path::shown(&file);
        let mut shell = new_shell();
        for path in [&dir, &file] {
            let hint = failure_hint(path, &mut shell).expect("a hint");
            assert!(hint.contains(&format!("{AS_TEXT} `#'{path}'#`")), "{hint}");
            let hint = failure_hint(&format!("{path} x"), &mut shell);
            assert!(!hint.is_some_and(|h| h.contains(AS_TEXT)));
        }
    }

    /// The grant's refusal keeps its own hint, and the offer follows it.
    #[cfg(unix)]
    #[test]
    fn a_grant_refused_path_head_offers_itself_as_text_after_the_grants_hint() {
        use crate::authority::grant::value::{ExecTable, Grant};
        let tmp = tempfile::tempdir().unwrap();
        let dir = crate::path::shown(tmp.path());
        let mut shell = new_shell();
        shell
            .dynamic_env
            .grants
            .push(crate::test_helper::layer(Grant {
                exec: Some(ExecTable::default()),
                ..Grant::default()
            }));
        let hints = failure_hints(&dir, &mut shell);
        let [grant, text] = hints.as_slice() else {
            panic!("expected the grant's hint then the offer: {hints:?}")
        };
        assert!(
            text.contains(&format!("{AS_TEXT} `#'{dir}'#`")),
            "{hints:?}"
        );
        assert!(
            grant.contains("grant") && !grant.contains("#'"),
            "{hints:?}"
        );
        assert_eq!(hints.iter().filter(|hint| *hint == grant).count(), 1);
        assert_eq!(hints.iter().filter(|hint| *hint == text).count(), 1);
        let hints = failure_hints(&format!("{dir} x"), &mut shell);
        assert!(
            !hints.is_empty() && hints.iter().all(|h| !h.contains(AS_TEXT)),
            "{hints:?}"
        );
    }

    #[test]
    fn to_extent_is_the_rest_of_its_block() {
        let mut shell = new_shell();
        let out = run_source(
            "let inner = 0\nif true { let inner = 1; return $inner }\nreturn $inner",
            &mut shell,
        );
        assert!(
            matches!(out.as_ref().map(Value::view), Ok(View::Int(0))),
            "the block's `inner` must not outlive it, got {out:?}"
        );
    }

    /// A `let` captures the whole command that produces its value.
    #[test]
    fn a_let_captures_the_command_that_produces_its_value() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source("let x = !{ echo a; echo b }\nreturn $x", shell)
        });
        assert!(
            matches!(result.as_ref().map(Value::view), Ok(View::String(s)) if s.as_str() == "a\nb")
        );
        assert!(bytes.is_empty(), "nothing escaped the capture");
    }

    /// A stand-in writes as the command it stands in for does, all of it, so a
    /// capture of the command takes every statement of the stand-in.
    #[test]
    fn a_captured_stand_ins_every_write_is_captured() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "within [handlers: [:, curl: { |a| echo note; echo body }]] {\n\
                 let x = curl\nreturn $x\n}",
                shell,
            )
        });
        assert!(
            matches!(result.as_ref().map(Value::view), Ok(View::String(s)) if s.as_str() == "note\nbody")
        );
        assert!(bytes.is_empty(), "nothing escaped the capture");
    }

    /// A capture that does not become its value commits nothing: what it
    /// wrote before failing is dropped, not written to the sink it replaced.
    #[test]
    fn a_failing_capture_writes_nothing_to_the_sink_it_replaced() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "within [handlers: [:, boom: { |a| echo partial; fail 'x' }]] {\n\
                 let x = boom\nreturn $x\n}",
                shell,
            )
        });
        assert!(result.is_err(), "the stand-in fails");
        assert!(bytes.is_empty(), "the failed capture wrote {bytes:?}");
    }

    /// A `try` around a failing captured pipeline binds the handler's value,
    /// and what the pipeline wrote never reaches the stream.
    #[test]
    fn a_try_around_a_failing_capture_yields_only_the_handlers_value() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "within [handlers: [:, boom: { |a| echo partial; fail 'x' }]] {\n\
                 let x = try { return !{ echo in | boom } } { |_| return 'handled' }\n\
                 return $x\n}",
                shell,
            )
        });
        assert!(
            matches!(result.as_ref().map(Value::view), Ok(View::String(s)) if s.as_str() == "handled")
        );
        assert!(bytes.is_empty(), "the failed capture wrote {bytes:?}");
    }

    #[test]
    fn nested_failing_captures_sum_their_bytes_into_one_note() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "within [handlers: [:, boom: { |a| echo cde; fail 'x' }]] {\n\
                 let x = !{ echo ab; let y = boom; echo z }\nreturn $x\n}",
                shell,
            )
        });
        assert!(bytes.is_empty(), "the failed captures wrote {bytes:?}");
        let Err(Break::Error(e)) = result else {
            panic!("expected the inner failure, got {result:?}")
        };
        assert_eq!(e.unwound().discarded, 7, "ab\\n plus cde\\n");
        assert_eq!(e.hints(), []);
        let rendered = e.render(shell.sources(), None, shell.exit_hints());
        assert_eq!(rendered.matches("were discarded").count(), 1, "{rendered}");
        assert!(rendered.contains("7 bytes written to stdout"), "{rendered}");
    }

    #[test]
    fn discard_and_abandoned_tail_notes_render_in_that_order() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "let x = !{ echo ab; fail 'x'; echo later }; return $x",
                shell,
            )
        });
        assert_eq!(bytes, [] as [u8; 0]);
        let Err(Break::Error(e)) = result else {
            panic!("expected failure")
        };
        assert_eq!(e.unwound().discarded, 3);
        assert!(e.unwound().abandoned_tail);
        assert_eq!(e.hints(), []);
        let rendered = e.render(shell.sources(), None, shell.exit_hints());
        let discard = rendered
            .find("3 bytes written to stdout")
            .expect("discard note");
        let tail = rendered
            .find("later steps in this block did not run")
            .expect("tail note");
        assert!(discard < tail, "{rendered}");
    }

    /// An escape out of a capture drops what it wrote, like a failure.
    #[test]
    fn an_exit_inside_a_capture_writes_nothing() {
        let mut shell = new_shell();
        let (result, Retained { bytes, .. }) = with_capture(&mut shell, |shell| {
            run_source(
                "within [handlers: [:, boom: { |a| echo partial; exit 3 }]] {\n\
                 let x = boom\nreturn $x\n}",
                shell,
            )
        });
        assert!(
            matches!(result, Err(Break::Escape(Escape::Exit(3)))),
            "expected the exit to propagate, got {result:?}"
        );
        assert!(bytes.is_empty(), "the abandoned capture wrote {bytes:?}");
    }

    /// `a ? b ? c`: an `Error` arm falls through to the next; an `Escape`
    /// propagates without trying a fallback.
    #[test]
    fn chain_falls_through_on_error_and_propagates_escape() {
        let mut shell = new_shell();
        run_source("false ? true", &mut shell).expect("second arm must run");

        let mut shell = new_shell();
        let out = run_source("exit 5 ? true", &mut shell);
        match out {
            Err(Break::Escape(crate::shell::runtime::Escape::Exit(5))) => {}
            other => panic!("expected Escape::Exit(5) to propagate past the chain, got {other:?}"),
        }
    }

    /// A value meeting an argument is unreachable for checked code.
    #[test]
    fn a_value_meeting_an_argument_is_located_at_the_call() {
        let mut shell = new_shell();
        let file = shell.install_script_context(
            &crate::source::SourceOrigin::named("<call>"),
            "                     ",
        );
        let span = crate::source::Span::new(file, 10, 20);
        let head = Arc::new(Spanned::with_span(
            Some(span),
            CompKind::Return(Val::Int(5)),
        ));
        let args = Box::new([Spanned::with_span(Some(span), Val::Int(1))]);
        let app = Spanned::with_span(Some(span), CompKind::App { head, args });
        let out = evaluate(
            Arc::new(app),
            shell.env.clone(),
            &Mooring::adrift(),
            &mut shell,
        );
        match out {
            Err(Break::Error(e)) => {
                assert!(
                    matches!(&e.reason, Reason::Invariant(f) if **f == InvariantFailure::AppliedUnforcedValue(ValueShape::Int)),
                    "got {:?}",
                    e.describe()
                );
                assert_eq!(
                    e.provenance
                        .as_ref()
                        .and_then(crate::shell::runtime::Provenance::span),
                    Some(span),
                    "the value application error must carry the call's span"
                );
            }
            other => panic!("expected a not-a-function error, got {other:?}"),
        }
    }

    #[test]
    fn a_partial_map_runs_when_saturated() {
        let mut shell = crate::test_helper::fresh_shell();
        let out = run_source(
            "let inc = { |x| return $[$x + 1] }; let m = map $inc; m [1, 2]",
            &mut shell,
        )
        .expect("saturated map");
        assert_eq!(out, Value::list(vec![Value::int(2), Value::int(3)]));
    }

    #[test]
    fn forcing_an_arity_zero_native_runs_its_body() {
        let mut shell = new_shell();
        let entry = shell.lookup_builtin("reset").expect("reset builtin");
        let reset = Value::builtin(entry.into());
        let (out, retained) = with_capture(&mut shell, |shell| {
            apply(&reset, vec![], &Mooring::adrift(), shell)
        });
        assert_eq!(out.expect("forced reset"), Value::UNIT);
        assert!(retained.is_whole());
        assert_eq!(retained.bytes, b"\x1bc");
    }

    #[test]
    fn blocks_respect_alpha_equivalence_and_cbpv_extensionality() {
        let mut shell = new_shell();
        run_source("let add = { |a b| return $[$a + $b] }", &mut shell).expect("add");
        for source in [
            "{ |x| return $x }",
            "{ |y| return $y }",
            "{ try { add 1 } { |_| add 2 } }",
        ] {
            let value = run_source(source, &mut shell).expect("block");
            assert_eq!(value.shape(), ValueShape::Block, "{source}");
            assert_eq!(value.type_name(), "Block", "{source}");
            assert_eq!(value.to_string(), "<block>", "{source}");
        }
    }

    #[test]
    fn an_under_applied_builtin_in_a_body_takes_the_callers_next_argument() {
        let mut shell = new_shell();
        let out = run_source("let at = { |i| nth $i }; at 1 [2, 3]", &mut shell)
            .expect("the native crosses the body's call site");
        assert_eq!(out, Value::int(3));
    }

    /// A λ or a native meeting any frame but its argument, or none: checked
    /// code never does, so it is an invariant failure, and each frame unwinds.
    #[test]
    fn a_function_meeting_no_argument_is_an_invariant_failure() {
        let unit = || Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit)));
        let lam = Arc::new(Spanned::synthetic(CompKind::Lam {
            param: "x".into(),
            body: unit(),
        }));
        let native = Arc::new(Spanned::synthetic(CompKind::Force(Val::Variable(
            "has".into(),
        ))));
        for function in [lam, native] {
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
                let mut shell = new_shell();
                let shown = format!("{comp:?}");
                let out = evaluate(
                    Arc::new(Spanned::synthetic(comp)),
                    Env::EMPTY,
                    &Mooring::adrift(),
                    &mut shell,
                );
                assert!(is_unapplied(&out), "{shown}: {out:?}");
                assert!(matches!(shell.io.stdout, Sink::Stdout), "{shown}");
            }
        }
    }

    #[test]
    fn native_arg_errors_name_the_builtin_at_the_saturating_call() {
        let mut shell = new_shell();
        run_source("let held = nth 0", &mut shell).expect("a suspended nth");
        let file = shell.install_script_context(
            &crate::source::SourceOrigin::named("<native-call>"),
            "held           held 1",
        );
        let force_span = Span::new(file, 0, 4);
        let call_span = Span::new(file, 15, 21);
        let app = Arc::new(Spanned::with_span(
            Some(call_span),
            CompKind::App {
                head: Arc::new(Spanned::with_span(
                    Some(force_span),
                    CompKind::Force(Val::Variable("held".into())),
                )),
                args: Box::new([Spanned::with_span(Some(call_span), Val::Int(1))]),
            },
        ));
        let out = evaluate(app, shell.env.clone(), &Mooring::adrift(), &mut shell);
        let Err(Break::Error(error)) = out else {
            panic!("expected nth's list refusal, got {out:?}")
        };
        let provenance = error.provenance.as_ref().expect("located native refusal");
        assert_eq!(provenance.name(), "nth");
        assert_eq!(provenance.span(), Some(call_span));
    }

    #[test]
    fn a_suspended_boundary_lambda_captures_only_what_it_mentions() {
        let mut shell = new_shell();
        let source = format!(
            "let big = '{}'; let decode = from-json-at; return $decode",
            "payload".repeat(4096),
        );
        let out = run_source(&source, &mut shell).expect("suspended boundary");
        let View::Thunk { comp, env } = out.view() else {
            panic!("expected a suspended boundary lambda, got {out:?}")
        };
        assert!(matches!(comp.item, CompKind::Lam { .. }));
        assert!(env.binding("big").is_none());
        let occ = Occ::of(comp);
        assert!(env.iter().all(|(name, _)| occ.contains(name)));
    }

    /// `apply` — the boundary natives reach `machine::apply` through —
    /// meeting a closed lambda value directly, with no `Comp` in sight.
    #[test]
    fn apply_meets_a_closed_lambda_value() {
        let mut shell = new_shell();
        let f = run_source("{ |a b| return $[$a + $b] }", &mut shell).expect("closure must close");
        let mooring = Mooring::adrift();
        let out = apply(&f, vec![Value::int(1), Value::int(2)], &mooring, &mut shell)
            .expect("apply must succeed");
        assert_eq!(out, Value::int(3));
    }

    /// `Rec` reuses the restricted environment and the node for self-reference.
    #[test]
    fn a_recursive_call_reuses_its_node_and_its_environment() {
        let mut shell = new_shell();
        let mooring = Mooring::adrift();
        shell.set_var("k".into(), Value::int(1), Binders::close(|_| Ty::int()));

        // `even`/`odd`, both closing over the session `k`: occ(g) = {k}.
        let even_body = Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
            "k".into(),
        ))));
        let odd_body = Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
            "k".into(),
        ))));
        let group = GroupNode::new(Box::from([
            (Name::from("even"), even_body),
            (Name::from("odd"), odd_body),
        ]));
        let rec_even = Arc::new(Spanned::synthetic(CompKind::Rec {
            group: Arc::clone(&group),
            index: 0,
        }));

        let mut stk = Stack::new(&mooring);
        let ControlFlow::Continue((_, env1)) = stk.step(&rec_even, shell.env.clone(), &mut shell)
        else {
            panic!("first unfold")
        };
        let odd1 = env1.get("odd").expect("odd bound");
        let Either::Left((odd_comp, forced_env)) = target(odd1).expect("odd must be a thunk")
        else {
            panic!("odd must be a thunk")
        };
        let ControlFlow::Continue((_, env2)) = stk.step(&odd_comp, forced_env.clone(), &mut shell)
        else {
            panic!("second unfold")
        };
        let even2 = env2.get("even").expect("even bound");
        assert!(
            captured(Some(even2)).ptr_eq(&forced_env),
            "a later unfold's siblings hold the environment that forced it, unchanged"
        );

        // A group of one: its own member is the node being unfolded.
        let self_body = Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit)));
        let solo = GroupNode::new(Box::from([(Name::from("f"), self_body)]));
        let rec_solo = Arc::new(Spanned::synthetic(CompKind::Rec {
            group: Arc::clone(&solo),
            index: 0,
        }));
        let ControlFlow::Continue((_, solo_env)) =
            stk.step(&rec_solo, shell.env.clone(), &mut shell)
        else {
            panic!("solo unfold")
        };
        let solo_closure = solo_env.get("f").expect("f bound");
        let View::Thunk { comp, .. } = solo_closure.view() else {
            panic!("f must be a thunk");
        };
        assert!(
            Arc::ptr_eq(comp, &rec_solo),
            "a group of one's own member is the node being unfolded"
        );
    }

    /// A literal evaluates eagerly to a closed runtime `Value`: a record iterates
    /// in ascending key order and matches `Value::map`, and nested lists evaluate
    /// to closed lists with no environment.
    #[test]
    fn a_literal_evaluates_eagerly_to_a_closed_value() {
        let mut shell = new_shell();
        let out = run_source(
            "let x = 1\nlet r = [b: [$x, 2], a: $x]\nreturn $r",
            &mut shell,
        )
        .expect("a literal record must evaluate");
        let View::Map(record) = out.view() else {
            panic!("expected a record, got {out:?}")
        };

        let expected = Value::map(vec![
            (
                "b".to_string(),
                Value::list(vec![Value::int(1), Value::int(2)]),
            ),
            ("a".to_string(), Value::int(1)),
        ]);
        assert_eq!(out, expected, "a literal reads the same as the built value");
        assert_eq!(
            record
                .iter()
                .map(|(k, _)| k.to_string())
                .collect::<Vec<_>>(),
            ["a", "b"],
            "a literal record iterates in a built map's order"
        );

        let inner = record.get("b").expect("a list field");
        assert_eq!(inner, &Value::list(vec![Value::int(1), Value::int(2)]));

        let out = run_source("let l = [1, 2]\nreturn $l", &mut shell)
            .expect("a literal naming nothing must still evaluate");
        assert_eq!(out, Value::list(vec![Value::int(1), Value::int(2)]));
    }

    /// Two runs, as two turns: within one, the grouping pre-pass would lift
    /// the later `let` above `h`.
    #[test]
    fn a_definition_made_after_a_closure_is_invisible_to_it() {
        let mut shell = new_shell();
        run_source("let h = { zqx-cmd }", &mut shell).expect("define h");
        let out = run_source("let zqx-cmd = { 1 }\n!$h", &mut shell);
        assert!(
            out.is_err(),
            "`h` must not see a later `zqx-cmd`, got {out:?}"
        );
        assert!(captured(shell.env.get("h")).binding("zqx-cmd").is_none());
    }

    #[test]
    fn a_block_captures_only_the_names_it_mentions() {
        let mut shell = new_shell();
        run_source(
            "let big = 'payload'\nlet f = { 1 }\nlet g = { $big }\nlet h = { echo $big }",
            &mut shell,
        )
        .expect("define");
        let holds_big = |name| captured(shell.env.get(name)).binding("big").is_some();
        assert!(!holds_big("f"), "`f` does not mention `big`");
        assert!(
            holds_big("g") && holds_big("h"),
            "`g` and `h` mention `big`"
        );
    }

    #[test]
    fn a_recursive_group_captures_what_it_mentions() {
        let mut shell = new_shell();
        let out = run_source(
            "let k = 1\n\
             let big = 'payload'\n\
             let even = { |n| if $[$n == 0] { return true } else { odd $[$n - 1] } }\n\
             let odd = { |n| if $[$n == 0] { return false } else { even $[$n - $k] } }\n\
             even 10",
            &mut shell,
        )
        .expect("mutual recursion must terminate");
        assert!(
            matches!(out.view(), View::Bool(true)),
            "expected true, got {out:?}"
        );
        for name in ["even", "odd"] {
            let env = captured(shell.env.get(name));
            assert!(env.binding("k").is_some(), "`{name}` holds `k`");
            assert!(env.binding("big").is_none(), "`{name}` lacks `big`");
        }
    }

    #[test]
    fn call_site_accounting_tracks_coalescing_return_and_halt() {
        let mut shell = new_shell();
        shell.session.stack_limit = 2;
        let file = shell
            .install_script_context(&crate::source::SourceOrigin::named("<accounting>"), "f g");
        let span = Some(Span::new(file, 0, 1));
        let before = shell.local.audit.call_site().clone();
        let mooring = Mooring::adrift();
        let mut stk = Stack::new(&mooring);
        stk.enter_call("f", span, &mut shell);
        stk.enter_call("g", span, &mut shell);
        assert_eq!((stk.frames.len(), stk.call_site_frames), (1, 1));
        stk.push_args(vec![Value::UNIT, Value::UNIT], span, &shell)
            .expect("provenance costs no computational frames");
        stk.enter_call("f", span, &mut shell);
        stk.enter_call("g", span, &mut shell);
        assert_eq!((stk.frames.len(), stk.call_site_frames), (4, 2));
        assert!(stk.reserve(&shell).is_err());
        assert_eq!((stk.frames.len(), stk.call_site_frames), (4, 2));

        // The value restores the call site, meets an `Arg`, and the failure
        // unwinds the rest, restoring the outer site on its way.
        assert!(matches!(
            stk.resume(Ok(Value::UNIT), &mut shell),
            ControlFlow::Break(Err(_))
        ));
        assert_eq!((stk.frames.len(), stk.call_site_frames), (0, 0));
        assert!(stk.pop_frame().is_none());
        assert!(stk.room(2, &shell).is_ok());
        assert_eq!(shell.local.audit.call_site(), &before);
    }

    #[test]
    fn panic_abandons_interleaved_call_site_and_computational_frames() {
        let mut shell = new_shell();
        let file =
            shell.install_script_context(&crate::source::SourceOrigin::named("<panic>"), "f g");
        let span = Some(Span::new(file, 0, 1));
        let before = shell.local.audit.call_site().clone();
        let panicking = Value::builtin(Arc::new(BuiltinEntry::new(
            Cow::Borrowed("machine-panic"),
            |_| {
                crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(
                    crate::ty::Ty::unit(),
                ))
            },
            "test-only panic",
            crate::builtin::BuiltinBody::Static(|_, _, _| panic!("abandon the continuation")),
        )));
        let mooring = Mooring::adrift();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut stk = Stack::new(&mooring);
            stk.enter_call("f", span, &mut shell);
            stk.push_args(vec![Value::UNIT], span, &shell).unwrap();
            stk.enter_call("g", span, &mut shell);
            assert_eq!((stk.frames.len(), stk.call_site_frames), (3, 2));
            let mut env = Env::EMPTY;
            env.bind(
                "p".into(),
                Binding {
                    value: panicking,
                    scheme: None,
                },
            );
            let comp = Arc::new(Spanned::synthetic(CompKind::Force(Val::Variable(
                "p".into(),
            ))));
            let _ = Machine { comp, env, stk }.run(&mut shell);
        }));
        assert!(result.is_err());
        assert_eq!(shell.local.audit.call_site(), &before);
        assert_eq!(shell.local.machine_depth, 0);
    }

    #[test]
    fn panic_restores_the_matched_handler_suffix() {
        let mut shell = new_shell();
        let panicking = BuiltinEntry::new(
            Cow::Borrowed("handler-panic"),
            crate::typecheck::builtins::scheme::diverges,
            "test-only panic",
            crate::builtin::BuiltinBody::Static(|_, _, shell| {
                assert!(!shell.has_handler("older-arm"));
                assert!(!shell.has_handler("newer-arm"));
                panic!("handler panic probe")
            }),
        );
        let scheme = Arc::clone(panicking.decl.scheme());
        shell.set_var(
            "handler-panic".into(),
            Value::builtin(Arc::new(panicking)),
            scheme,
        );
        let older = run_source("return { |args| handler-panic }", &mut shell).unwrap();
        shell.install_handler("older-arm".into(), older).unwrap();
        let newer = run_source("return { |args| echo newer }", &mut shell).unwrap();
        shell.install_handler("newer-arm".into(), newer).unwrap();

        let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_source("older-arm", &mut shell)
        }))
        .expect_err("the older arm panics");
        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("handler panic probe")
        );
        assert_eq!(
            shell.handler_names().collect::<Vec<_>>(),
            ["newer-arm", "older-arm"]
        );
    }

    /// The stack cap: its error text, and a refused push leaves
    /// `io.stdout` exactly where it was.
    #[test]
    fn stack_cap_refuses_and_leaves_stdout_untouched() {
        let mut shell = new_shell();
        // Sequential `;` costs no stack (the tail-call property), so the cap
        // needs genuine non-tail recursion: `let prev = f …` keeps this
        // call's `To` frame alive while its own recursive call runs.
        shell.session.stack_limit = 4;
        let before = matches!(shell.io.stdout, Sink::Stdout);
        let out = run_source(
            "let f = { |n| if $[$n <= 0] { return 0 } else { let prev = f $[$n - 1]; return $[$n + $prev] } }\nf 100",
            &mut shell,
        );
        match out {
            Err(Break::Error(e)) => {
                assert!(
                    matches!(&e.reason, Reason::State(f) if **f == StateFailure::Depth { kind: DepthKind::EvalStack, limit: 4usize.into() }),
                    "got {:?}",
                    e.describe()
                );
            }
            other => panic!("expected a recursion-limit error, got {other:?}"),
        }
        assert_eq!(
            matches!(shell.io.stdout, Sink::Stdout),
            before,
            "a refused push must leave stdout untouched"
        );
    }

    #[test]
    fn map_assembly_needs_no_stack_frame() {
        let mut shell = new_shell();
        shell.session.stack_limit = 0;
        let node = Arc::new(Spanned::synthetic(CompKind::Prim(crate::ir::Prim::Map(
            Box::new([crate::ir::MapEntryV::Entry(
                Spanned::synthetic(Val::String("a".into())),
                Spanned::synthetic(Val::Int(1)),
            )]),
        ))));
        let out = evaluate(node, shell.env.clone(), &Mooring::adrift(), &mut shell);
        assert!(matches!(out.as_ref().map(Value::view), Ok(View::Map(_))));
    }

    #[test]
    fn map_validation_errors_name_the_operand_span() {
        use crate::ir::{MapEntryV, Prim};
        let mut shell = new_shell();
        let file = shell.install_script_context(
            &crate::source::SourceOrigin::named("<map>"),
            "                     ",
        );
        let span = Span::new(file, 10, 20);
        let bad = || Spanned::with_span(Some(span), Val::Int(1));
        for entry in [MapEntryV::Entry(bad(), bad()), MapEntryV::Spread(bad())] {
            let node = Arc::new(Spanned::synthetic(CompKind::Prim(Prim::Map(Box::new([
                entry,
            ])))));
            match evaluate(node, shell.env.clone(), &Mooring::adrift(), &mut shell) {
                Err(Break::Error(e)) => assert_eq!(
                    e.provenance
                        .as_ref()
                        .and_then(crate::shell::runtime::Provenance::span),
                    Some(span)
                ),
                other => panic!("expected located map validation failure, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_bind_polls_before_its_rhs() {
        let mut shell = new_shell();
        let mooring = Mooring::adrift();
        shell.scope = Scope::clone(&mooring.home);
        let file = shell.install_script_context(
            &crate::source::SourceOrigin::named("<bind>"),
            "                     ",
        );
        let span = Span::new(file, 10, 20);
        let node = Arc::new(Spanned::with_span(
            Some(span),
            CompKind::bind(
                Pattern::Name(crate::ir::synthetic("map", 0)),
                Spanned::synthetic(CompKind::Return(Val::Variable("unbound".into()))),
                Spanned::synthetic(CompKind::Prim(crate::ir::Prim::Map(Box::new([])))),
            ),
        ));
        mooring
            .home
            .cancel(crate::process::cancel::CancelCause::Cancelled);
        let out = evaluate(node, shell.env.clone(), &mooring, &mut shell);
        assert!(
            matches!(out, Err(Break::Escape(Escape::Stopped(Stop { at: Some(at), .. }))) if at.span() == Some(span))
        );
    }

    #[test]
    fn map_operand_hoists_propagate_exit_without_running_later_operands() {
        let mut shell = new_shell();
        let out = run_source(
            "let k = 'a'; try { let _ = [$k: !{exit 5}, ...!{fail 'later'}]; return () } { |e| return () }",
            &mut shell,
        );
        assert!(matches!(out, Err(Break::Escape(Escape::Exit(5)))));
    }

    /// A tight recursive force must poll at `Rec`.
    #[test]
    fn a_cancelled_tight_loop_returns() {
        let mut shell = new_shell();
        let mooring = Mooring::adrift();
        shell.scope = Scope::clone(&mooring.home);
        mooring
            .home
            .cancel(crate::process::cancel::CancelCause::Cancelled);
        let out = run_with("let f = { !$f }\n!$f", &mooring, &mut shell);
        assert!(
            out.is_err(),
            "a cancelled tight loop must halt rather than spin"
        );
    }

    /// A cancellation is a `Break` like any other: whichever polled rule
    /// sees it, the halt leaves `eval` through `locate` and so
    /// carries that node's span.
    #[test]
    fn a_cancelled_rec_and_a_cancelled_bind_both_carry_a_span() {
        for source in ["let f = { !$f }\n!$f", "if true { let x = 1; return $x }"] {
            let mut shell = new_shell();
            let mooring = Mooring::adrift();
            shell.scope = Scope::clone(&mooring.home);
            mooring
                .home
                .cancel(crate::process::cancel::CancelCause::Cancelled);
            match run_with(source, &mooring, &mut shell) {
                Err(Break::Escape(Escape::Stopped(Stop { at, .. }))) => {
                    assert!(at.is_some(), "a stop in `{source}` must be located");
                }
                other => panic!("`{source}` must halt when cancelled, got {other:?}"),
            }
        }
    }

    /// Enter `map $length [[1], [1, 2]]` at β, bypassing the phrase and
    /// application polls.
    #[test]
    fn map_polls_cancellation_with_a_native_callback() {
        use crate::fact::ExitCode as _;

        let mut shell = crate::test_helper::fresh_shell();
        let map = shell.scope_lookup("map").expect("prelude map").clone();
        let length = shell.scope_lookup("length").expect("native length").clone();
        let lists = run_source("[[1], [1, 2]]", &mut shell).expect("lists");
        let mooring = Mooring::adrift();
        shell.scope = Scope::clone(&mooring.home);
        mooring
            .home
            .cancel(crate::process::CancelCause::Interrupted);
        let err = apply(&map, vec![length, lists], &mooring, &mut shell)
            .expect_err("a cancelled scope must abort map");
        assert_eq!(err.code(), 130);
    }

    #[test]
    fn map_stops_between_elements() {
        use crate::fact::ExitCode as _;

        let mut shell = crate::test_helper::fresh_shell();
        let map = shell.scope_lookup("map").expect("prelude map").clone();
        let stop = Value::builtin(Arc::new(BuiltinEntry::new(
            "stop".into(),
            crate::typecheck::builtins::scheme::length,
            "test-only: interrupt on the first element",
            crate::builtin::BuiltinBody::Static(|_, mooring, _| {
                assert!(!mooring.home.is_cancelled(), "visited a second element");
                mooring
                    .home
                    .cancel(crate::process::CancelCause::Interrupted);
                Ok(Value::int(0))
            }),
        )));
        let lists = run_source("[[], []]", &mut shell).expect("lists");
        let mooring = Mooring::adrift();
        shell.scope = Scope::clone(&mooring.home);
        let err = apply(&map, vec![stop, lists], &mooring, &mut shell)
            .expect_err("map must notice its callback's interrupt");
        assert_eq!(err.code(), 130);
    }

    #[test]
    fn recursion_through_map_uses_the_eval_stack() {
        std::thread::spawn(|| {
            let mut shell = crate::test_helper::fresh_shell();
            let out = run_source(
                "let f = { |n| if $[$n == 0] { return 0 } else { \
                 let r = map { |k| f $k } [$[$n - 1]]; return $[$r[0] + 1] } }\n\
                 f 1000",
                &mut shell,
            );
            assert_eq!(out.expect("map stays on the machine"), Value::int(1000));
            let Err(Break::Error(error)) = run_source("f 100000", &mut shell) else {
                panic!("expected a recursion-limit error")
            };
            assert_eq!(
                error.reason,
                Reason::State(Box::new(StateFailure::Depth {
                    kind: DepthKind::EvalStack,
                    limit: shell.stack_limit().into(),
                }))
            );
        })
        .join()
        .expect("recursion through map must fit a 2 MiB host stack");
    }

    /// A host callback nests `machine::run` once per level. Test on
    /// `std::thread::spawn`'s 2 MiB default, well under a worker's 8 MiB.
    #[test]
    fn nested_machines_fit_a_worker_stack() {
        use crate::typecheck::builtins::{fun, pure, thunk};

        static REENTER: [BuiltinEntry; 1] = [BuiltinEntry::new(
            Cow::Borrowed("re-enter"),
            |_| thunk(fun(thunk(pure(Ty::int())), pure(Ty::int()))),
            "test-only: force a callback on the host stack",
            crate::builtin::BuiltinBody::Static(|args, mooring, shell| {
                crate::shell::evaluator::apply(&args[0], vec![], mooring, shell)
            }),
        )];
        let handle = std::thread::spawn(|| {
            let mut shell = crate::HostSurface {
                statics: vec![&REENTER],
                ..crate::HostSurface::default()
            }
            .shell(
                crate::io::terminal::TerminalState::default(),
                crate::test_helper::process_cwd(),
            )
            .expect("a test host resolves its baseline");
            let out = run_source(
                "let f = { |n| if $[$n <= 0] { return 0 } else { \
                 re-enter { f $[$n - 1] } } }\n\
                 f 100000",
                &mut shell,
            );
            match out {
                Err(Break::Error(e)) => {
                    assert!(
                        matches!(&e.reason, Reason::State(failure) if matches!(**failure, StateFailure::Depth { kind: DepthKind::NativeReentry, .. })),
                        "expected the depth-exceeded error, got {:?}",
                        e.describe()
                    );
                }
                other => panic!("expected the native re-entry cap to fire, got {other:?}"),
            }
        });
        handle
            .join()
            .expect("nested host calls must not overflow a worker's own stack");
    }

    #[test]
    fn the_nested_machine_cap_refuses_before_any_step() {
        let mut shell = new_shell();
        shell.local.machine_depth = NESTED_MACHINE_LIMIT;
        let Err(Break::Error(error)) = evaluate(
            Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit))),
            Env::new(),
            &Mooring::adrift(),
            &mut shell,
        ) else {
            panic!("depth refusal")
        };
        assert_eq!(
            error.reason,
            Reason::State(Box::new(StateFailure::Depth {
                kind: DepthKind::NativeReentry,
                limit: NESTED_MACHINE_LIMIT.into()
            }))
        );
    }
    #[test]
    fn unchecked_condition_case_and_boundary_arity_are_typed() {
        let mut shell = new_shell();
        let unit_comp = || Arc::new(Spanned::synthetic(CompKind::Return(Val::Unit)));
        let node = CompKind::If {
            cond: Spanned::synthetic(Val::Int(1)),
            then: unit_comp(),
            else_: unit_comp(),
        };
        let Err(Break::Error(error)) = evaluate(
            Arc::new(Spanned::synthetic(node)),
            Env::new(),
            &Mooring::adrift(),
            &mut shell,
        ) else {
            panic!("invalid condition")
        };
        assert_eq!(
            error.reason,
            Value::int(1)
                .expected("if", Expected::Shape(ValueShape::Bool))
                .reason
        );
        let arms = [CaseArm {
            tag: Spanned::synthetic("other".into()),
            body: unit_comp(),
        }];
        let Err(error) = step_case(
            &Spanned::synthetic(Val::Int(1)),
            &arms,
            Env::new(),
            shell.sig(),
        ) else {
            panic!("invalid scrutinee")
        };
        assert_eq!(
            error.reason,
            Value::int(1)
                .expected("case", Expected::Shape(ValueShape::Variant))
                .reason
        );
        let scrutinee = Spanned::synthetic(Val::Variant {
            label: "tag".into(),
            payload: Box::new(Val::Unit),
        });
        let Err(error) = step_case(&scrutinee, &arms, Env::new(), shell.sig()) else {
            panic!("missing arm")
        };
        assert_eq!(
            error.reason,
            Reason::Evaluation(Box::new(EvalFailure::CaseArm {
                tag: "tag".into(),
                handled: vec!["other".into()]
            }))
        );
        let entry = &crate::shell::builtins::BOUNDARY_BUILTINS[0];
        let arity = entry.decl.fixed_arity();
        let Err(Break::Error(error)) = run_boundary(
            entry,
            &vec![Value::UNIT; arity + 1],
            None,
            None,
            &Mooring::adrift(),
            &mut shell,
        ) else {
            panic!("arity backstop")
        };
        assert!(
            matches!(error.reason, Reason::Invalid(f) if f.detail.cause == InvalidCause::Arity { expected: CountRule::Exactly(arity.into()), got: (arity + 1).into() })
        );
    }

    fn is_unapplied(out: &Settled<Value>) -> bool {
        matches!(out, Err(Break::Error(e))
            if e.reason == Reason::Invariant(Box::new(InvariantFailure::UnappliedFunction)))
    }

    /// A host supplies every argument: fewer is unapplied, more than a
    /// builtin's arity is its arity refusal, exactly its arity runs it with
    /// no machine (a full nesting budget does not refuse it).
    #[test]
    fn host_apply_needs_exactly_the_arguments_a_function_takes() {
        let mut shell = new_shell();
        let mooring = Mooring::adrift();
        let block = run_source("{ |a b| return $[$a + $b] }", &mut shell).expect("a block");
        let entry = shell.lookup_builtin("nth").expect("nth builtin");
        let nth = Value::builtin(entry.into());
        for f in [&block, &nth] {
            for supplied in 0..2 {
                let out = apply(f, vec![Value::UNIT; supplied], &mooring, &mut shell);
                assert!(is_unapplied(&out), "{supplied} of 2, got {out:?}");
            }
        }
        let Err(Break::Error(error)) = apply(&nth, vec![Value::UNIT; 3], &mooring, &mut shell)
        else {
            panic!("3 arguments to a binary builtin")
        };
        assert!(
            matches!(error.reason, Reason::Invalid(f) if f.detail.cause == InvalidCause::Arity { expected: CountRule::Exactly(2usize.into()), got: 3usize.into() })
        );

        shell.local.machine_depth = NESTED_MACHINE_LIMIT;
        let list = Value::list(vec![Value::int(5), Value::int(6)]);
        let out = apply(&nth, vec![Value::int(0), list], &mooring, &mut shell);
        assert_eq!(
            out.expect("a saturated builtin needs no machine"),
            Value::int(5)
        );
        let out = apply(&block, vec![Value::int(1); 2], &mooring, &mut shell);
        assert!(out.is_err(), "a block does need one");
    }

    /// A native taking its last argument from its caller crosses the call
    /// sites and the `try` between them, written or held: it fails at the
    /// caller's command, outside that `try`, and the caller's site is restored.
    #[test]
    fn a_native_crossing_a_try_fails_at_its_callers_command() {
        for definition in [
            "let at = { |i| try { nth $i } { |_| nth 0 } }",
            "let at = { try $nth { |_| nth } }",
        ] {
            let mut shell = new_shell();
            let top = compile(&format!("{definition}\nat 5 [1]"), &mut shell);
            let Phrase::Run(call) = &top.phrases[1].item else {
                panic!("the call runs")
            };
            let before = shell.local.audit.call_site().clone();
            let out = run_top(&top, &Mooring::adrift(), &mut shell);
            assert_eq!(shell.local.audit.call_site(), &before, "{definition}");
            let Err(Break::Error(error)) = out else {
                panic!("{definition}: expected nth's range refusal, got {out:?}")
            };
            let provenance = error.provenance.as_ref().expect("located refusal");
            assert_eq!(provenance.name(), "nth", "{definition}");
            assert_eq!(provenance.span(), call.span, "{definition}");
        }
    }

    /// Delivery is one loop: native handlers that fail at once feed the next
    /// frame, never the host stack.
    #[test]
    fn delivering_a_failure_through_native_handlers_never_grows_the_host_stack() {
        use crate::typecheck::builtins::{fun, pure, thunk};

        std::thread::spawn(|| {
            let mut shell = new_shell();
            let before = shell.local.audit.call_site().clone();
            let refusing = Value::builtin(Arc::new(BuiltinEntry::new(
                Cow::Borrowed("machine-refuse"),
                |_| thunk(fun(Ty::unit(), pure(Ty::unit()))),
                "test-only: always fails",
                crate::builtin::BuiltinBody::Static(|_, _, _| Err(capture_overflowed().into())),
            )));
            let mooring = Mooring::adrift();
            let mut stk = Stack::new(&mooring);
            for _ in 0..10_000 {
                stk.push_frame(Frame::Try {
                    handler: refusing.clone(),
                    span: None,
                });
            }
            let outcome = stk.resume(Err(capture_overflowed().into()), &mut shell);
            assert!(matches!(outcome, ControlFlow::Break(Err(_))));
            assert!(stk.frames.is_empty());
            assert_eq!(shell.local.audit.call_site(), &before);
        })
        .join()
        .expect("failing handlers must be delivered iteratively on a 2 MiB host stack");
    }

    /// A refusal by a builtin its command saturates is located at that command.
    #[test]
    fn a_saturated_builtins_refusal_is_located_at_its_command() {
        let mut shell = new_shell();
        let top = compile("nth 5 [1]", &mut shell);
        let [phrase] = &top.phrases[..] else {
            panic!("one phrase")
        };
        let Phrase::Run(comp) = &phrase.item else {
            panic!("a command to run")
        };
        assert!(matches!(comp.item, CompKind::Exec(_)));
        let out = evaluate(
            comp.clone(),
            shell.env.clone(),
            &Mooring::adrift(),
            &mut shell,
        );
        let Err(Break::Error(error)) = out else {
            panic!("expected nth's range refusal, got {out:?}")
        };
        let provenance = error.provenance.as_ref().expect("located native refusal");
        assert_eq!(provenance.name(), "nth");
        assert_eq!(provenance.span(), comp.span);
    }

    #[test]
    fn spawned_worker_drops_captured_value_before_finishing() {
        use std::sync::{Mutex, mpsc};

        struct Release(Option<mpsc::Sender<()>>);
        impl Drop for Release {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }

        let captured = Arc::new(BuiltinEntry::new(
            Cow::Borrowed("captured-probe"),
            |_| crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(Ty::unit())),
            "test-only drop probe",
            crate::builtin::BuiltinBody::Static(|_, _, _| Ok(Value::UNIT)),
        ));
        let weak = Arc::downgrade(&captured);

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_guard = Release(Some(release_tx));

        let entered_tx = Mutex::new(Some(entered_tx));
        let release_rx = Mutex::new(Some(release_rx));
        let park_native = Value::builtin(Arc::new(BuiltinEntry::new(
            Cow::Borrowed("park-worker"),
            |_| crate::typecheck::builtins::thunk(crate::typecheck::builtins::pure(Ty::unit())),
            "test-only worker gate",
            crate::builtin::BuiltinBody::Captured(Arc::new(move |_, _, _| {
                let tx = entered_tx.lock().unwrap().take();
                if let Some(tx) = tx {
                    let _ = tx.send(());
                }
                let rx = release_rx.lock().unwrap().take();
                if let Some(rx) = rx {
                    let _ = rx.recv();
                }
                Ok(Value::UNIT)
            })),
        )));

        // A closed thunk with its own environment so forcing it in the second
        // step drops the worker body's environment before `park-worker` runs.
        let mut park_env = Env::EMPTY;
        park_env.bind(
            "park".into(),
            Binding {
                value: park_native,
                scheme: None,
            },
        );
        let park_thunk = Value::thunk(
            Arc::new(Spanned::synthetic(CompKind::Force(Val::Variable(
                "park".into(),
            )))),
            &park_env,
        );
        drop(park_env);

        let body_comp = Arc::new(Spanned::synthetic(CompKind::Seq {
            first: Arc::new(Spanned::synthetic(CompKind::Return(Val::Variable(
                "captured".into(),
            )))),
            rest: Arc::new(Spanned::synthetic(CompKind::Force(Val::Variable(
                "wait".into(),
            )))),
        }));
        let mut body_env = Env::EMPTY;
        body_env.bind(
            "captured".into(),
            Binding {
                value: Value::builtin(captured),
                scheme: None,
            },
        );
        body_env.bind(
            "wait".into(),
            Binding {
                value: park_thunk,
                scheme: None,
            },
        );
        let body = Value::thunk(body_comp, &body_env);
        drop(body_env);
        assert!(
            weak.upgrade().is_some(),
            "captured value is alive before spawn"
        );

        let mut shell = new_shell();
        let mooring = Mooring::adrift();
        let spawned = spawn(None, body, &mooring, &mut shell).expect("spawn worker");
        let handle = spawned.expect_handle("spawn").expect("handle");

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker enters second step");
        assert!(
            weak.upgrade().is_none(),
            "captured value must drop before the spawned worker finishes"
        );
        drop(release_guard);

        let out = crate::shell::concurrency::await_handle(handle, "await", &mut shell)
            .expect("worker finishes");
        assert_eq!(out, Value::UNIT);
    }
}
