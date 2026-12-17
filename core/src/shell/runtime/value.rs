//! Evaluated runtime values.

#[cfg(test)]
use super::Binding;
use super::Env;
use crate::builtin::BuiltinEntry;
use crate::data::print::tag_run;
use crate::data::{Bytes, Finite, Str};
use crate::fact::{Found, TextPreview, ValueShape};
use crate::ir::{Comp, Node, ThunkNode};
use crate::shell::concurrency::{Handle, HandleInner};
use crate::syntax::Name;
use crate::ty::Head;
use std::fmt;
use std::sync::Arc;

mod first_order;
mod list;
mod map;

pub use list::ListRef;
pub use map::MapRef;

/// An evaluated runtime value. Only `Thunk` carries an [`Env`].
#[derive(Debug, Clone)]
pub struct Value(Repr);

const _: () = assert!(
    std::mem::size_of::<Value>() <= 48,
    "Value must fit in 48 bytes"
);

#[derive(Debug, Clone)]
enum Repr {
    Unit,
    Bool(bool),
    Int(i64),
    Float(Finite),
    String(Str),
    Bytes(Bytes),
    List(Option<Arc<imbl::Vector<Value>>>),
    Map(Option<Arc<imbl::OrdMap<Name, Value>>>),
    /// `None` is the unit payload, so bare tags allocate no `Arc`.
    Variant {
        label: Name,
        payload: Option<Arc<Value>>,
    },
    Thunk {
        node: Arc<ThunkNode>,
        env: Env,
    },
    Builtin {
        entry: Arc<BuiltinEntry>,
        supplied: Option<Arc<[Value]>>,
    },
    Handle(Handle),
}

/// Shared unit value returned when borrowing a bare variant's payload.
static UNIT: Value = Value::UNIT;

/// Whether dropping `repr` can recurse into nested values.
fn nests(repr: &Repr) -> bool {
    match repr {
        Repr::List(Some(_))
        | Repr::Map(Some(_))
        | Repr::Variant {
            payload: Some(_), ..
        }
        | Repr::Builtin {
            supplied: Some(_), ..
        }
        | Repr::Handle(Handle::Live(_)) => true,
        Repr::Thunk { env, .. } => !env.is_empty(),
        Repr::Unit
        | Repr::Bool(_)
        | Repr::Int(_)
        | Repr::Float(_)
        | Repr::String(_)
        | Repr::Bytes(_)
        | Repr::List(None)
        | Repr::Map(None)
        | Repr::Variant { payload: None, .. }
        | Repr::Builtin { supplied: None, .. }
        | Repr::Handle(Handle::Withheld(_)) => false,
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        if nests(&self.0) {
            dismantle(std::mem::replace(&mut self.0, Repr::Unit));
        }
    }
}

thread_local! {
    static DISMANTLE_QUEUE: std::cell::RefCell<Option<Vec<Repr>>> =
        const { std::cell::RefCell::new(None) };
}

/// While one drop runs, a nested one queues its representation, bounding the stack.
fn dismantle(repr: Repr) {
    let Ok(Some(repr)) = DISMANTLE_QUEUE.try_with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(queue) = slot.as_mut() {
            queue.push(repr);
            None
        } else {
            *slot = Some(Vec::new());
            Some(repr)
        }
    }) else {
        return;
    };
    struct Disarm;
    impl Drop for Disarm {
        fn drop(&mut self) {
            let _ = DISMANTLE_QUEUE.try_with(|slot| slot.borrow_mut().take());
        }
    }
    let _disarm = Disarm;
    let mut next = Some(repr);
    while let Some(repr) = next {
        take_apart(repr);
        next = DISMANTLE_QUEUE.with(|slot| slot.borrow_mut().as_mut().and_then(Vec::pop));
    }
}

/// Peel uniquely-owned variant spines iteratively; any terminal or shared tail drops in place.
fn take_apart(mut repr: Repr) {
    while let Repr::Variant {
        payload: Some(inner),
        ..
    } = repr
    {
        let Some(mut v) = Arc::into_inner(inner) else {
            break;
        };
        repr = std::mem::replace(&mut v.0, Repr::Unit);
    }
}

/// A value's head and nothing below it.
#[derive(Debug, Clone, Copy)]
pub enum View<'a> {
    Unit,
    Bool(bool),
    Int(i64),
    Float(Finite),
    String(&'a Str),
    Bytes(&'a Bytes),
    List(ListRef<'a>),
    Map(MapRef<'a>),
    /// A bare tag's payload is `()`.
    Variant {
        label: &'a Name,
        payload: &'a Value,
    },
    Thunk {
        comp: &'a Arc<Comp>,
        env: &'a Env,
    },
    Builtin {
        entry: &'a Arc<BuiltinEntry>,
        supplied: &'a [Value],
    },
    Handle(&'a Handle),
}

impl Value {
    pub const UNIT: Self = Self(Repr::Unit);
    pub const EMPTY_LIST: Self = Self(Repr::List(None));
    pub const EMPTY_MAP: Self = Self(Repr::Map(None));

    pub fn bool(b: bool) -> Self {
        Self(Repr::Bool(b))
    }
    pub fn int(n: i64) -> Self {
        Self(Repr::Int(n))
    }
    pub fn float(f: Finite) -> Self {
        Self(Repr::Float(f))
    }
    pub fn string(s: impl Into<Str>) -> Self {
        Self(Repr::String(s.into()))
    }
    pub fn bytes(b: impl Into<Bytes>) -> Self {
        Self(Repr::Bytes(b.into()))
    }
    /// `None` and `Value::UNIT` normalise to `None`, so bare tags allocate no `Arc`.
    pub fn variant(label: impl Into<Name>, payload: Option<Self>) -> Self {
        Self(Repr::Variant {
            label: label.into(),
            payload: payload.filter(|p| !p.is_unit()).map(Arc::new),
        })
    }
    pub fn builtin(entry: Arc<BuiltinEntry>) -> Self {
        Self(Repr::Builtin {
            entry,
            supplied: None,
        })
    }
    /// A native holding `supplied` arguments, fewer than its fixed arity.
    ///
    /// # Panics
    /// If `supplied.len() >= entry.decl.fixed_arity()`.
    pub fn partial_builtin(entry: Arc<BuiltinEntry>, supplied: impl Into<Arc<[Self]>>) -> Self {
        let supplied: Arc<[Self]> = supplied.into();
        assert!(
            supplied.len() < entry.decl.fixed_arity(),
            "partial builtin `{}` given {} of {} arguments",
            entry.decl.name,
            supplied.len(),
            entry.decl.fixed_arity(),
        );
        Self(Repr::Builtin {
            entry,
            supplied: (!supplied.is_empty()).then_some(supplied),
        })
    }
    pub fn thunk(comp: Arc<Comp>, env: &Env) -> Self {
        Self::thunk_node(Node::new(comp), env)
    }
    pub fn thunk_node(node: Arc<ThunkNode>, env: &Env) -> Self {
        let env = env.restrict(node.occ());
        Self(Repr::Thunk { node, env })
    }
    pub(crate) fn handle(inner: HandleInner) -> Self {
        Self(Repr::Handle(Handle::Live(Box::new(inner))))
    }
    pub(crate) fn withheld(title: impl Into<Str>) -> Self {
        Self(Repr::Handle(Handle::Withheld(title.into())))
    }

    pub fn view(&self) -> View<'_> {
        match &self.0 {
            Repr::Unit => View::Unit,
            Repr::Bool(b) => View::Bool(*b),
            Repr::Int(n) => View::Int(*n),
            Repr::Float(f) => View::Float(*f),
            Repr::String(s) => View::String(s),
            Repr::Bytes(b) => View::Bytes(b),
            Repr::List(items) => View::List(ListRef::new(items.as_ref())),
            Repr::Map(entries) => View::Map(MapRef::new(entries.as_ref())),
            Repr::Variant { label, payload } => View::Variant {
                label,
                payload: payload.as_deref().unwrap_or(&UNIT),
            },
            Repr::Thunk { node, env } => View::Thunk {
                comp: node.shape(),
                env,
            },
            Repr::Builtin { entry, supplied } => View::Builtin {
                entry,
                supplied: supplied.as_deref().unwrap_or(&[]),
            },
            Repr::Handle(handle) => View::Handle(handle),
        }
    }

    /// `()`, which is also a bare tag's payload.
    pub fn is_unit(&self) -> bool {
        matches!(self.0, Repr::Unit)
    }

    /// The value beneath any tag spine, without allocating a label vector.
    pub(crate) fn foot(&self) -> &Self {
        let mut at = self;
        while let Repr::Variant { payload, .. } = &at.0 {
            match payload {
                Some(inner) => at = inner,
                None => return &UNIT,
            }
        }
        at
    }

    /// Read a whole tag spine, outermost tag first, and the value under it.
    pub(crate) fn peel_variants(&self) -> (Vec<&Name>, &Self) {
        let mut labels = Vec::new();
        let mut at = self;
        while let Repr::Variant { label, payload } = &at.0 {
            labels.push(label);
            match payload {
                Some(inner) => at = inner,
                None => return (labels, &UNIT),
            }
        }
        (labels, at)
    }

    pub fn shape(&self) -> ValueShape {
        match &self.0 {
            Repr::Unit => ValueShape::Unit,
            Repr::Bool(_) => ValueShape::Bool,
            Repr::Int(_) => ValueShape::Int,
            Repr::Float(_) => ValueShape::Float,
            Repr::String(_) => ValueShape::String,
            Repr::Bytes(_) => ValueShape::Bytes,
            Repr::List(_) => ValueShape::List,
            Repr::Map(_) => ValueShape::Map,
            Repr::Variant { .. } => ValueShape::Variant,
            Repr::Thunk { .. } | Repr::Builtin { .. } => ValueShape::Block,
            Repr::Handle(_) => ValueShape::Handle,
        }
    }

    pub fn found(&self) -> Found {
        match self.view() {
            View::Unit => Found::Unit,
            View::Bool(b) => Found::Bool(b),
            View::Int(n) => Found::Int(n),
            View::Float(f) => Found::Float(f),
            View::String(s) => Found::Text(TextPreview::new(s)),
            View::Bytes(_) => Found::Bytes,
            View::List(_) => Found::List,
            View::Map(_) => Found::Map,
            View::Variant { label, .. } => Found::Variant(label.to_string()),
            View::Thunk { .. } | View::Builtin { .. } => Found::Block,
            View::Handle(_) => Found::Handle,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self.view() {
            View::Int(n) => Some(n),
            _ => None,
        }
    }

    pub(crate) fn as_float(&self) -> Option<f64> {
        match self.view() {
            #[allow(
                clippy::cast_precision_loss,
                reason = "Int→Float loses precision beyond 2^53"
            )]
            View::Int(n) => Some(n as f64),
            View::Float(f) => Some(f.get()),
            _ => None,
        }
    }

    pub(crate) fn heads(&self) -> &'static [Head] {
        match self.shape() {
            ValueShape::Unit => &[Head::Unit],
            ValueShape::Bool => &[Head::Bool],
            ValueShape::Int => &[Head::Int],
            ValueShape::Float => &[Head::Float],
            ValueShape::String => &[Head::String],
            ValueShape::Bytes => &[Head::Bytes],
            ValueShape::List => &[Head::List],
            ValueShape::Map => &[Head::Map, Head::Record],
            ValueShape::Variant => &[Head::Variant],
            ValueShape::Block => &[Head::Thunk],
            ValueShape::Handle => &[Head::Handle],
        }
    }

    pub fn scalar_text(&self) -> Option<String> {
        matches!(
            self.view(),
            View::String(_) | View::Int(_) | View::Float(_) | View::Bool(_)
        )
        .then(|| self.to_string())
    }

    pub fn type_name(&self) -> &'static str {
        match self.shape() {
            ValueShape::Unit => "Unit",
            ValueShape::Bool => "Bool",
            ValueShape::Int => "Int",
            ValueShape::Float => "Float",
            ValueShape::String => "String",
            ValueShape::Bytes => "Bytes",
            ValueShape::List => "List",
            ValueShape::Map => "Map",
            ValueShape::Variant => "Variant",
            ValueShape::Block => "Block",
            ValueShape::Handle => "Handle",
        }
    }

    /// Estimate data bytes; never descends a capture or a handle's buffers.
    pub(crate) fn shallow_size(&self) -> usize {
        let mut size = 0;
        let mut work = vec![self];
        while let Some(value) = work.pop() {
            let (labels, terminal) = value.peel_variants();
            size += labels.into_iter().map(|label| label.len()).sum::<usize>();
            size += match terminal.view() {
                View::Unit => 0,
                View::Bool(_) => 1,
                View::Int(_) | View::Float(_) => 8,
                View::String(s) => s.len(),
                View::Bytes(b) => b.len(),
                View::List(items) => {
                    work.extend(items.iter());
                    0
                }
                View::Map(entries) => {
                    work.extend(entries.iter().map(|(_, v)| v));
                    entries.keys().map(str::len).sum::<usize>()
                }
                View::Variant { .. } => unreachable!("the tag spine was peeled above"),
                View::Thunk { .. } | View::Builtin { .. } | View::Handle(_) => 32,
            };
        }
        size
    }

    /// Render every argument through the total text conversion.
    pub(crate) fn render_argv(args: &[Self]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }
}

/// Structural first-order equality: a block or handle equals nothing.
/// ral's `==` refuses them instead.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        let mut work = vec![(self, other)];
        while let Some((left, right)) = work.pop() {
            let (left_labels, left) = left.peel_variants();
            let (right_labels, right) = right.peel_variants();
            if left_labels != right_labels {
                return false;
            }
            let equal = match (left.view(), right.view()) {
                (View::Unit, View::Unit) => true,
                (View::Bool(a), View::Bool(b)) => a == b,
                (View::Int(a), View::Int(b)) => a == b,
                (View::Float(a), View::Float(b)) => a == b,
                (View::String(a), View::String(b)) => a == b,
                (View::Bytes(a), View::Bytes(b)) => a == b,
                (View::List(a), View::List(b)) => {
                    let same_len = a.len() == b.len();
                    if same_len {
                        work.extend(a.iter().zip(b.iter()).rev());
                    }
                    same_len
                }
                (View::Map(a), View::Map(b)) if a.len() == b.len() => {
                    let mut matched = true;
                    for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()).rev() {
                        if ka != kb {
                            matched = false;
                            break;
                        }
                        work.push((va, vb));
                    }
                    matched
                }
                _ => false,
            };
            if !equal {
                return false;
            }
        }
        true
    }
}

/// A pending piece of `Display`'s output.
enum Piece<'a> {
    Value(&'a Value),
    Text(&'static str),
    Key(&'a str),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut work = vec![Piece::Value(self)];
        while let Some(piece) = work.pop() {
            match piece {
                Piece::Text(text) => f.write_str(text)?,
                Piece::Key(key) => write!(f, "{key}: ")?,
                Piece::Value(value) => fmt_head(value, f, &mut work)?,
            }
        }
        Ok(())
    }
}

/// Write what `value` shows before its children, and queue the children
/// and the punctuation between them, last first.
fn fmt_head<'a>(
    value: &'a Value,
    f: &mut fmt::Formatter<'_>,
    work: &mut Vec<Piece<'a>>,
) -> fmt::Result {
    let (labels, terminal) = value.peel_variants();
    if !labels.is_empty() {
        f.write_str(&tag_run(labels))?;
        if terminal.is_unit() {
            return Ok(());
        }
        write!(f, " ")?;
    }
    match terminal.view() {
        View::Unit => write!(f, "()"),
        View::Bool(b) => write!(f, "{b}"),
        View::Int(n) => write!(f, "{n}"),
        View::Float(n) => write!(f, "{n}"),
        View::String(s) => write!(f, "{s}"),
        View::Bytes(b) => write!(f, "{}", String::from_utf8_lossy(b)),
        View::List(items) => {
            write!(f, "[")?;
            work.push(Piece::Text("]"));
            for (i, item) in items.iter().enumerate().rev() {
                work.push(Piece::Value(item));
                if i > 0 {
                    work.push(Piece::Text(", "));
                }
            }
            Ok(())
        }
        View::Map(entries) => {
            if entries.is_empty() {
                return write!(f, "[:]");
            }
            write!(f, "[")?;
            work.push(Piece::Text("]"));
            for (i, (key, item)) in entries.iter().enumerate().rev() {
                work.push(Piece::Value(item));
                work.push(Piece::Key(key));
                if i > 0 {
                    work.push(Piece::Text(", "));
                }
            }
            Ok(())
        }
        View::Variant { .. } => unreachable!("the tag spine was peeled above"),
        View::Thunk { .. } => write!(f, "<block>"),
        View::Builtin { entry, supplied } => {
            write!(f, "<native {}", entry.decl.name)?;
            if !supplied.is_empty() {
                write!(
                    f,
                    ", {} of {} arguments",
                    supplied.len(),
                    entry.decl.fixed_arity()
                )?;
            }
            write!(f, ">")
        }
        View::Handle(h) => write!(f, "<handle:{}>", h.title()),
    }
}

#[cfg(test)]
pub(crate) fn block_over(env: &Env) -> Value {
    let names = env
        .names()
        .map(|n| crate::source::Spanned::synthetic(crate::ir::Val::Variable(n.clone())))
        .collect::<Vec<_>>();
    Value::thunk(
        Arc::new(crate::source::Spanned::synthetic(
            crate::ir::CompKind::Return(crate::ir::Val::List(names.into_boxed_slice())),
        )),
        env,
    )
}

#[cfg(test)]
pub(crate) fn captured(v: Option<&Value>) -> &Env {
    match v.map(Value::view) {
        Some(View::Thunk { env, .. }) => env,
        other => panic!("expected a block, got {other:?}"),
    }
}

#[cfg(test)]
pub(crate) fn deep_block_chain(n: usize, foot: Value) -> Value {
    let body = Arc::new(crate::source::Spanned::synthetic(
        crate::ir::CompKind::Return(crate::ir::Val::Variable("tail".into())),
    ));
    let mut v = foot;
    for _ in 0..n {
        let mut env = Env::EMPTY;
        env.bind(
            "tail".into(),
            Binding {
                value: v,
                scheme: None,
            },
        );
        v = Value::thunk(Arc::clone(&body), &env);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::FOValue;
    use crate::test_helper::deep::{DEPTH, deep_spine};

    /// `n` lists, each holding the one before.
    fn deep_list_chain(n: usize, foot: Value) -> Value {
        (0..n).fold(foot, |inner, _| Value::list(vec![inner]))
    }

    /// `n` tags over `foot`, in one spine.
    fn deep_tag_chain(n: usize, foot: Value) -> Value {
        (0..n).fold(foot, |inner, _| Value::variant("t", Some(inner)))
    }

    /// Every traversal of a value, on the default test stack.
    fn traversals_hold_in_constant_stack(build: fn(Value) -> Value, text_len: usize, size: usize) {
        let (deep, twin, other) = (
            build(Value::int(0)),
            build(Value::int(0)),
            build(Value::int(1)),
        );
        // Not `assert_eq!`: a failure would Debug-print the whole depth.
        assert!(deep.eq(&twin));
        assert!(deep.ne(&other));
        assert!(deep.equals(&twin).unwrap());
        assert!(!deep.equals(&other).unwrap());
        assert_eq!(deep.to_string().len(), text_len);
        assert_eq!(deep.shallow_size(), size);
        assert!(!crate::shell::concurrency::pins_live_work(&deep));
    }

    fn on_small_stack(work: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(work)
            .expect("spawn")
            .join()
            .expect("the work finishes without exhausting the stack");
    }

    #[test]
    fn a_variants_view_borrows_its_payload_and_normalises_unit() {
        let tagged = Value::variant("ok", Some(Value::withheld("h")));
        let View::Variant { label, payload } = tagged.view() else {
            panic!("a tag")
        };
        assert_eq!(label.as_ref(), "ok");
        assert_eq!(payload.type_name(), "Handle");
        for bare in [
            Value::variant("bare", None),
            Value::variant("bare", Some(Value::UNIT)),
        ] {
            assert!(matches!(bare.0, Repr::Variant { payload: None, .. }));
            assert!(matches!(
                bare.view(),
                View::Variant { payload, .. } if payload.is_unit()
            ));
        }
    }

    #[test]
    fn shallow_size_never_descends_into_closure_captures() {
        let block = block_over(&Env::EMPTY);
        let size = block.shallow_size();
        assert!(size > 0);
        let mut env = Env::EMPTY;
        env.bind(
            "heavy".into(),
            Binding {
                value: Value::string("x".repeat(10_000)),
                scheme: None,
            },
        );
        assert_eq!(block_over(&env).shallow_size(), size);
        assert_eq!(Value::list(vec![block]).shallow_size(), size);
    }

    #[test]
    fn a_deep_list_chain_drops_on_a_small_stack() {
        on_small_stack(|| drop(deep_list_chain(1_000_000, Value::UNIT)));
    }

    #[test]
    fn a_deep_list_chain_over_a_handle_drops_on_a_small_stack() {
        on_small_stack(|| drop(deep_list_chain(100_000, Value::withheld("h"))));
    }

    #[test]
    fn a_deep_tag_chain_drops_and_clones_on_a_small_stack() {
        on_small_stack(|| {
            let chain = (0..100_000).fold(Value::UNIT, |inner, _| Value::variant("t", Some(inner)));
            drop(chain.clone());
            drop(chain);
        });
    }

    #[test]
    fn a_deep_map_chain_drops_on_a_small_stack() {
        on_small_stack(|| {
            drop((0..100_000).fold(Value::UNIT, |prev, _| Value::map(vec![("k".into(), prev)])));
        });
    }

    #[test]
    fn a_list_holding_a_deep_tag_chain_clones_and_drops_on_a_small_stack() {
        on_small_stack(|| {
            let chain = (0..100_000).fold(Value::UNIT, |inner, _| Value::variant("t", Some(inner)));
            let list = Value::list(vec![chain]);
            drop(list.clone());
            drop(list);
        });
    }

    #[test]
    fn a_first_order_list_holding_a_deep_tag_chain_drops_on_a_small_stack() {
        on_small_stack(|| {
            let items = vec![deep_spine(DEPTH)].into();
            drop(Value::from(FOValue::List { items }));
        });
    }

    #[test]
    fn a_deep_partial_builtin_chain_clones_and_drops_on_a_small_stack() {
        let shell = crate::test_helper::core_shell();
        let entry = Arc::new(shell.lookup_builtin("has").unwrap());
        on_small_stack(move || {
            let chain = (0..30_000).fold(Value::UNIT, |acc, _| {
                Value::partial_builtin(Arc::clone(&entry), [acc])
            });
            drop(chain.clone());
            drop(chain);
        });
    }

    #[test]
    fn a_deep_completed_handle_chain_drops_on_a_small_stack() {
        use crate::fact::WorkerId;
        use crate::io::Streams;
        use crate::process::DurableRoot;
        use crate::shell::runtime::End;

        on_small_stack(|| {
            let home = DurableRoot::default().child();
            let buffers = Streams::default();
            let chain = (0..30_000).fold(Value::UNIT, |prev, _| {
                let (handle, permit) =
                    HandleInner::new(WorkerId::mint(), "h", home.clone(), buffers.clone());
                permit.finish(End::Ok(prev));
                Value::handle(handle)
            });
            drop(chain.clone());
            drop(chain);
        });
    }

    #[test]
    fn a_deep_list_chain_is_traversed_in_constant_stack() {
        traversals_hold_in_constant_stack(|foot| deep_list_chain(DEPTH, foot), 2 * DEPTH + 1, 8);
    }

    #[test]
    fn a_deep_tag_chain_is_traversed_in_constant_stack() {
        traversals_hold_in_constant_stack(
            |foot| deep_tag_chain(DEPTH, foot),
            3 * DEPTH + 1,
            DEPTH + 8,
        );
    }
}
