//! The rows an engine answers a probe in: data, rendered engine-side, never
//! a live handle. The vocabulary itself is [`crate::fact::Probe`].
//!
//! An answer outside its probe's shape is the engine breaking the protocol,
//! and severs the carrier that heard it ([`crate::carrier`]).

use crate::authority::grant::value::LayerValue;
use crate::authority::policy::{GrantLayer, GrantStack};
use crate::data::datum::Datum;
use crate::data::{Bytes, FOValue};
use crate::fact::{DecodeCause, DecodeFailure, JsonInputFailure};
use crate::{record, variant};

pub use crate::fact::{WorkerRow, WorkerState};
pub use crate::process::domain::RemnantRow;

/// One binding in scope, rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRow {
    pub name: String,
    pub scheme: Option<String>,
    /// One line, truncated.
    pub preview: String,
    pub handle: Option<HandleRow>,
}

record!(BindingRow {
    name: "name",
    scheme: "scheme",
    preview: "preview",
    handle: "handle",
});

/// A bound worker handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleRow {
    pub state: HandleStatus,
    pub title: String,
}

record!(HandleRow {
    state: "state",
    title: "title",
});

/// A handle's worker sample, or withheld in a marshalled parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleStatus {
    Running,
    Stopping,
    Ready,
    Consumed,
    Withheld,
}

variant!(HandleStatus {
    Running: "running",
    Stopping: "stopping",
    Ready: "ready",
    Consumed: "consumed",
    Withheld: "withheld",
});

/// Opaque to ral: the stack crosses in the codec `Root.grants` and a
/// marshalled parent use.
impl Datum for GrantStack {
    fn encode(self) -> FOValue {
        Bytes::from(crate::data::json::to_vec(&self).expect("grant paths use lossless OS strings"))
            .encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        crate::data::json::from_slice(&Bytes::decode(v)?).map_err(|why| match why {
            JsonInputFailure::Syntax(cause) => DecodeFailure::new(DecodeCause::JsonSyntax(cause)),
            JsonInputFailure::Decode(cause) => cause,
        })
    }
}

/// What `Probe::Grants` answers: each layer a reader needs
/// ([`GrantLayer::is_shown`]), oldest first, as its value, and whether the
/// answering host holds a `` gpu: `withheld `` (Windows cannot).
#[derive(Debug, Clone, PartialEq)]
pub struct Grants {
    pub layers: Vec<LayerValue>,
    pub withholds_gpu: bool,
}

record!(Grants {
    layers: "layers",
    withholds_gpu: "withholds-gpu",
});

impl Grants {
    /// `stack` as this host answers for it.
    pub fn of(stack: &GrantStack) -> Self {
        Self {
            layers: (stack.layers())
                .filter(|layer| layer.is_shown())
                .map(GrantLayer::value)
                .collect(),
            withholds_gpu: crate::authority::sandbox::WITHHOLDS_GPU,
        }
    }
}

/// The names a completer offers beside the builtins, which have their own
/// probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionNames {
    pub bindings: Vec<String>,
    pub handlers: Vec<String>,
}

record!(CompletionNames {
    bindings: "bindings",
    handlers: "handlers",
});

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEntry {
    pub name: String,
    pub dir: bool,
    pub exec: bool,
}

record!(PathEntry {
    name: "name",
    dir: "dir",
    exec: "exec",
});

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::data::Finite;
    use crate::environ::EnvVars;
    use crate::fact::{Done, Owner};
    use crate::shell::concurrency::Sample;

    /// A row missing a field is named, never defaulted.
    #[test]
    fn an_ill_shaped_worker_row_names_its_field() {
        let why = WorkerRow::decode(&FOValue::Map {
            entries: vec![("id".into(), FOValue::Int { value: 1 })].into(),
        })
        .expect_err("a row with only an id");
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::MissingField("title".into()))
        );
    }

    /// A stack of real directories, exclusions and all: restrictive on exec,
    /// fs and net.
    fn stack_over(root: &std::path::Path) -> GrantStack {
        use crate::authority::policy::{Capabilities, ExecGrant, ExecKey, FsPolicy, Net};
        use crate::path::FrozenPath;
        let spell = |dir: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            FrozenPath::from_surface(crate::path::utf8(&root.join(dir)).unwrap())
        };
        let mut stack = GrantStack::root();
        stack.push(crate::test_helper::layer(Capabilities {
            exec: Some(ExecGrant::of([ExecKey::Dir(spell("bin"))], [])),
            fs: Some(FsPolicy {
                read_prefixes: vec![spell("work")],
                write_prefixes: vec![spell("scratch")],
                deny_paths: vec![spell("work/secret")],
            }),
            net: Some(Net::Offline),
            ..Capabilities::default()
        }));
        stack
    }

    /// A codec is pure: a stack deserialises with no walk, and what the
    /// receiver owes it is a call of its own.
    #[test]
    fn a_stack_decodes_without_walking() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = stack_over(tmp.path());
        let encoded = stack.clone().encode();
        let before = crate::path::steps_taken();
        let decoded = GrantStack::decode(&encoded);
        assert_eq!(crate::path::steps_taken(), before, "a walk was taken");
        assert_eq!(decoded, Ok(stack));
    }

    /// What `Probe::Grants` answers crosses as grant values alone.
    #[test]
    fn the_grants_answer_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let grants = Grants::of(&stack_over(tmp.path()));
        assert_eq!(grants.layers.len(), 1, "the ambient root states nothing");
        assert_eq!(Grants::decode(&grants.clone().encode()), Ok(grants));
    }

    /// A layer that restricts nothing is answered only where its exec runs
    /// something.
    #[test]
    fn the_answer_holds_the_layers_a_reader_needs() {
        use crate::authority::grant::freeze::FreezeCtx;
        use crate::authority::policy::{Capabilities, EditorVerb, ExecGrant, ExecKey};
        use crate::path::FrozenPath;
        use strum::VariantArray;
        let tmp = tempfile::tempdir().unwrap();
        let every_verb = crate::test_helper::layer(Capabilities {
            editor: Some(EditorVerb::VARIANTS.iter().copied().collect()),
            ..Capabilities::default()
        });
        let dir = FrozenPath::from_surface(crate::path::utf8(tmp.path()).unwrap());
        let runs = Capabilities {
            exec: Some(ExecGrant::of([ExecKey::Dir(dir)], [])),
            ..Capabilities::default()
        };
        let ctx = FreezeCtx::at(EnvVars::new(), crate::test_helper::process_cwd());
        let fragment = crate::shell::grant::decode_fragment(runs.value().as_ref(), "test", &ctx);
        let runs = GrantLayer::root().extend(fragment.unwrap());
        assert!(!every_verb.is_restrictive() && !runs.is_restrictive());
        let stack = crate::test_helper::stack([every_verb, runs.clone()]);
        assert_eq!(Grants::of(&stack).layers, [runs.value()]);
    }

    /// Every row a new reading answers in survives its own round trip.
    #[test]
    fn rows_round_trip() {
        for state in [
            HandleStatus::from(Sample::Running(())),
            HandleStatus::from(Sample::Stopping),
            HandleStatus::from(Sample::Ready(())),
            HandleStatus::from(Sample::Consumed),
            HandleStatus::Withheld,
        ] {
            let row = BindingRow {
                name: "h".into(),
                scheme: Some("Int".into()),
                preview: "1".into(),
                handle: Some(HandleRow {
                    state,
                    title: "block".into(),
                }),
            };
            assert_eq!(BindingRow::decode(&row.clone().encode()), Ok(row));
        }
        for state in [
            WorkerState::Running,
            WorkerState::Stopping,
            WorkerState::Ready(Done::Ok(())),
        ] {
            let row = WorkerRow {
                id: 1,
                title: "job".into(),
                owner: Owner::Session,
                state,
                started: 100,
                elapsed: Finite::new(0.5).unwrap(),
                settled: Some(101),
                retention_left: Some(2),
            };
            assert_eq!(WorkerRow::decode(&row.clone().encode()), Ok(row));
        }
    }
}
