//! The rows an engine answers a probe in: data, rendered engine-side, never
//! a live handle. The vocabulary itself is [`crate::fact::Probe`].
//!
//! An answer outside its probe's shape is the engine breaking the protocol,
//! and severs the carrier that heard it ([`crate::carrier`]).

use crate::authority::grant::value::LayerValue;
use crate::authority::policy::{Grant, GrantStack, Resolved};
use crate::record;

pub use crate::fact::{WorkerRow, WorkerState};
pub use crate::process::domain::RemnantRow;

/// What `Probe::Grants` answers: each layer a reader needs
/// ([`Grant::<Resolved>::is_shown`]), oldest first, as its value, and whether the
/// answering host holds a `` gpu: `withheld `` (Windows cannot).
#[derive(Debug, Clone, PartialEq, Eq)]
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
                .map(Grant::<Resolved>::value)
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
    use crate::data::FOValue;
    use crate::data::Finite;
    use crate::data::datum::Datum;
    use crate::environ::EnvVars;
    use crate::fact::DecodeFailure;
    use crate::fact::{DecodeCause, Done, Owner};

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
        use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
        use crate::authority::policy::Net;
        let spell = |dir: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            crate::test_helper::absolute(crate::path::utf8(&root.join(dir)).unwrap())
        };
        let mut stack = GrantStack::root();
        stack.push(crate::test_helper::layer(Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Dir(spell("bin"))],
                ..ExecTable::default()
            }),
            fs: Some(FsTable {
                read: vec![spell("work")],
                write: vec![spell("scratch")],
                deny: vec![spell("work/secret")],
            }),
            net: Some(Net::Offline),
            ..Grant::default()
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
        use crate::authority::grant::value::{ExecTable, Grant, Target};
        use crate::authority::policy::EditorVerb;
        use strum::VariantArray;
        let tmp = tempfile::tempdir().unwrap();
        let every_verb = crate::test_helper::layer(Grant {
            editor: Some(EditorVerb::VARIANTS.iter().copied().collect()),
            ..Grant::default()
        });
        let dir = crate::test_helper::absolute(crate::path::utf8(tmp.path()).unwrap());
        let runs = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Dir(dir)],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        let ctx = FreezeCtx::at(EnvVars::new(), crate::test_helper::process_cwd());
        let runs = Grant::<Resolved>::root().extend(runs.fragment("test", &ctx).unwrap());
        assert!(!every_verb.is_restrictive() && !runs.is_restrictive());
        let stack = crate::test_helper::stack([every_verb, runs.clone()]);
        assert_eq!(Grants::of(&stack).layers, [runs.value()]);
    }

    /// A worker row survives its own round trip, whatever its state.
    #[test]
    fn a_worker_row_round_trips() {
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
