//! The user handler stack, ordered innermost-last. Scoped frames come off by
//! handle; host-installed handler frames also come off by name.

use super::{Error, Value, View};
use crate::builtin::BuiltinEntry;
use crate::fact::{DecodeCause, Expected, InvalidFailure, Reason, ValueShape};
use std::borrow::Cow;
use std::fmt;

/// Frame identity, minted from a monotonic counter on [`HandlerStack`].
///
/// Removal finds the frame by handle rather than index, so a handler dropped
/// between a push and its paired pop cannot shift the wrong frame out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHandle(pub(crate) u64);

/// Calling convention of a handler — fixed by its surface form at install,
/// never inferred from the thunk at the call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum HandlerArity {
    /// `within [handler: …]` — the thunk receives `(name, args)`.
    CatchAll,
    /// A named handler — the thunk receives `(args)`.
    Unary,
}

/// One user handler — the unit of installation in a [`HandlerFrame`].
/// Builtins are `BuiltinEntry` instead.
#[derive(Clone)]
pub struct HandlerEntry {
    pub name: Cow<'static, str>,
    pub(crate) arity: HandlerArity,
    pub(crate) thunk: Value,
}

impl HandlerEntry {
    /// Build a per-name entry, unary by construction. The caller has checked the thunk.
    pub(crate) fn ral_per_name(name: String, thunk: Value) -> Self {
        Self {
            name: Cow::Owned(name),
            arity: HandlerArity::Unary,
            thunk,
        }
    }

    /// Vet `thunk` as the persistent handler for `name` (rc, manifest) and build
    /// its entry. A name that a binding or a native holds installs, and no bare
    /// head reaches it; `^name` bypasses every handler.
    ///
    /// The installing host supplies a block of the handler map's arm type;
    /// nothing here checks it.
    ///
    /// # Errors
    /// `thunk` is not a block.
    pub fn vet(name: String, thunk: Value) -> Result<Self, Error> {
        arm_closure(&thunk, &name)?;
        Ok(Self::ral_per_name(name, thunk))
    }
}

/// Whether `value` is an arm's block, natives excluded.
///
/// # Errors
/// `value` is not a block; a native names itself and how to wrap it.
fn arm_closure(value: &Value, subject: &str) -> Result<(), Error> {
    let expected = match value.view() {
        View::Thunk { .. } => return Ok(()),
        View::Builtin(entry) => Expected::BlockNotBuiltin(entry.decl.name.to_string()),
        _ => Expected::Shape(ValueShape::Block),
    };
    Err(Error::new(Reason::Invalid(Box::new(
        InvalidFailure::new(
            "handler".into(),
            DecodeCause::Shape {
                expected,
                found: value.found(),
            },
        )
        .field(subject),
    ))))
}

impl fmt::Debug for HandlerEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandlerEntry")
            .field("name", &self.name)
            .field("arity", &self.arity)
            .field("thunk", &self.thunk)
            .finish_non_exhaustive()
    }
}

/// What installed a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum FrameKind {
    /// `within [handlers: …, handler: …]`: popped by handle when the scope ends.
    Within,
    /// Host-installed: retained between units.
    Handler,
}

/// One frame of the handler stack, shared by scoped and persistent handlers.
#[derive(Debug, Clone)]
pub(crate) struct HandlerFrame {
    pub(crate) entries: Vec<HandlerEntry>,
    /// `within [handler: thunk]`; `None` on persistent handler frames.
    pub(crate) catch_all: Option<Value>,
    pub(crate) kind: FrameKind,
}

impl HandlerFrame {
    /// Whether this is the persistent handler frame for `name`.
    pub(crate) fn is_handler_for(&self, name: &str) -> bool {
        self.kind == FrameKind::Handler && self.entries.first().is_some_and(|e| e.name == name)
    }
}

/// Only a matched user frame is masked while its body runs.
#[derive(Debug, Clone)]
pub(crate) enum HandlerLookup {
    Frame(Box<HandlerEntry>, usize),
    ArgvBuiltin(BuiltinEntry),
}

/// Frames run outermost to innermost. Only frames are mutable and marshalled;
/// argv builtins are supplied by the receiving runtime.
#[derive(Debug, Clone, Default)]
pub(crate) struct HandlerStack {
    frames: Vec<(FrameHandle, HandlerFrame)>,
    argv_builtins: Vec<BuiltinEntry>,
    next_handle: u64,
}

impl HandlerStack {
    /// Rebuild inherited frames with fresh handles.
    pub(crate) fn over(argv_builtins: Vec<BuiltinEntry>, frames: Vec<HandlerFrame>) -> Self {
        let mut stack = Self {
            argv_builtins,
            ..Self::default()
        };
        for frame in frames {
            stack.push_frame(frame);
        }
        stack
    }

    /// Push a scoped `within` frame.  `Shell::with_handlers` owns the paired
    /// [`Self::remove_by_handle`].
    pub fn push(&mut self, entries: Vec<HandlerEntry>, catch_all: Option<Value>) -> FrameHandle {
        self.push_frame(HandlerFrame {
            entries,
            catch_all,
            kind: FrameKind::Within,
        })
    }

    /// Push a host-installed handler frame.
    pub(crate) fn push_handler(&mut self, entries: Vec<HandlerEntry>) -> FrameHandle {
        self.push_frame(HandlerFrame {
            entries,
            catch_all: None,
            kind: FrameKind::Handler,
        })
    }

    /// Append a whole frame under a fresh handle: identity belongs to this
    /// stack, so a wire-hydrated handler stays removable by the host.
    pub(crate) fn push_frame(&mut self, frame: HandlerFrame) -> FrameHandle {
        let handle = FrameHandle(self.next_handle);
        self.next_handle += 1;
        self.frames.push((handle, frame));
        handle
    }

    /// Remove the frame carrying `handle`, searching innermost-first.
    pub(crate) fn remove_by_handle(&mut self, handle: FrameHandle) -> Option<HandlerFrame> {
        let pos = self.frames.iter().rposition(|(h, _)| *h == handle)?;
        Some(self.frames.remove(pos).1)
    }

    /// Remove the innermost persistent handler frame for `name`.
    /// [`FrameKind`] keeps scoped frames out, even with the same shape.
    pub fn remove_handler(&mut self, name: &str) -> Option<HandlerFrame> {
        let pos = self
            .frames
            .iter()
            .rposition(|(_, f)| f.is_handler_for(name))?;
        Some(self.frames.remove(pos).1)
    }

    /// Named handlers take precedence over argv builtins, then catch-alls.
    /// Each pass over the frames starts at the innermost frame.
    pub(crate) fn lookup(&self, name: &str) -> Option<HandlerLookup> {
        for (depth, (_, frame)) in self.frames.iter().rev().enumerate() {
            if let Some(entry) = frame.entries.iter().find(|e| e.name == name) {
                return Some(HandlerLookup::Frame(Box::new(entry.clone()), depth + 1));
            }
        }
        if let Some(entry) = self.argv_builtins.iter().find(|e| e.decl.name == name) {
            return Some(HandlerLookup::ArgvBuiltin(entry.clone()));
        }
        for (depth, (_, frame)) in self.frames.iter().rev().enumerate() {
            if let Some(thunk) = &frame.catch_all {
                return Some(HandlerLookup::Frame(
                    Box::new(HandlerEntry {
                        name: Cow::Owned(name.to_string()),
                        arity: HandlerArity::CatchAll,
                        thunk: thunk.clone(),
                    }),
                    depth + 1,
                ));
            }
        }
        None
    }

    /// Every per-name entry on the stack, innermost first.  A shadowed name
    /// appears once per frame that binds it.
    pub(crate) fn entries(&self) -> impl Iterator<Item = &HandlerEntry> {
        self.iter().rev().flat_map(|f| f.entries.iter())
    }

    /// Installed per-name handlers, outermost first, for checker diagnostics.
    pub(crate) fn handled_names(&self) -> Vec<String> {
        self.iter()
            .flat_map(|frame| frame.entries.iter())
            .map(|entry| entry.name.to_string())
            .collect()
    }

    /// The frames, outermost first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &HandlerFrame> {
        self.frames.iter().map(|(_, frame)| frame)
    }

    /// Lift the frame at `depth`, as returned by [`Self::lookup`], off the
    /// stack; pair with [`Self::restore_matched`].  Only that frame goes, so
    /// outer handlers for *other* names stay visible to the running body.
    pub(crate) fn strip_matched(&mut self, depth: usize) -> (FrameHandle, HandlerFrame) {
        let index = self.frames.len() - depth;
        self.frames.remove(index)
    }

    /// Put a frame taken by [`Self::strip_matched`] back where it was.
    ///
    /// Handles are monotonic, so inserting after the rightmost strictly older
    /// handle restores the original order; the only newer frames are those the
    /// masked body pushed itself.
    pub(crate) fn restore_matched(&mut self, (handle, frame): (FrameHandle, HandlerFrame)) {
        let insert_at = self
            .frames
            .iter()
            .rposition(|(h, _)| h.0 < handle.0)
            .map_or(0, |i| i + 1);
        self.frames.insert(insert_at, (handle, frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{InvalidCause, Projection};

    #[test]
    fn a_handler_closure_expectation_excludes_natives() {
        let shell = crate::test_helper::core_shell();
        let native = crate::shell::runtime::lookup("length", &shell.env, shell.sig()).unwrap();
        assert_eq!(native.shape(), crate::fact::ValueShape::Block);
        let Err(error) = arm_closure(native, "length") else {
            panic!("a native is not a handler closure")
        };
        let Reason::Invalid(failure) = error.reason else {
            panic!("invalid handler closure")
        };
        assert_eq!(failure.operation, "handler");
        assert_eq!(failure.located.path, [Projection::Field("length".into())]);
        assert_eq!(
            failure.located.cause,
            InvalidCause::Decode(DecodeCause::Shape {
                expected: Expected::BlockNotBuiltin("length".into()),
                found: native.found(),
            })
        );
        let described = failure.describe();
        assert!(
            described.contains("expected a block, got the builtin `length`"),
            "{described}"
        );
        assert!(!described.contains("got a block"), "{described}");
    }
}
