//! Record shapes returned by [`crate::fact::Probe`].

use crate::authority::grant::value::ExtendedGrant;
use crate::authority::policy::{Grant, GrantStack, Resolved};
use crate::record;

pub use crate::fact::{WorkerRow, WorkerState};
pub use crate::process::domain::RetainedCgroupRow;

/// What `Probe::Grants` answers: each layer a reader needs
/// ([`Grant::<Resolved>::is_shown`]), oldest first, in written form, and whether the
/// answering host holds a `` gpu: `withheld `` (Windows cannot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grants {
    pub layers: Vec<ExtendedGrant>,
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
            layers: stack
                .layers()
                .filter(|layer| layer.is_shown())
                .map(Grant::<Resolved>::written)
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
    use crate::fact::{DecodeCause, Done, Owner, WorkerId};

    #[test]
    fn an_ill_shaped_worker_row_names_its_field() {
        let why = WorkerRow::decode(&FOValue::Map {
            entries: vec![("id".into(), 1_u64.encode())].into(),
        })
        .expect_err("a row with only an id");
        assert_eq!(
            why,
            DecodeFailure::new(DecodeCause::MissingField("title".into()))
        );
    }

    fn stack_over(root: &std::path::Path) -> GrantStack {
        use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
        use crate::authority::policy::Net;
        let spell = |dir: &str| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            crate::test_helper::absolute(root.join(dir))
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

    #[test]
    fn the_grants_answer_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let grants = Grants::of(&stack_over(tmp.path()));
        assert_eq!(grants.layers.len(), 1, "the ambient root states nothing");
        assert_eq!(Grants::decode(&grants.clone().encode()), Ok(grants));
    }

    #[test]
    fn the_answer_holds_the_layers_a_reader_needs() {
        use crate::authority::grant::freeze::GrantResolver;
        use crate::authority::grant::value::{ExecTable, Grant, Target};
        use crate::authority::policy::EditorVerb;
        use strum::VariantArray;
        let tmp = tempfile::tempdir().unwrap();
        let every_verb = crate::test_helper::layer(Grant {
            editor: Some(EditorVerb::VARIANTS.iter().copied().collect()),
            ..Grant::default()
        });
        let dir = crate::test_helper::absolute(tmp.path());
        let runs = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Dir(dir)],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        let resolver = GrantResolver::at(EnvVars::new(), crate::test_helper::process_cwd());
        let runs =
            Grant::<Resolved>::root().extend(runs.resolve_extension("test", &resolver).unwrap());
        assert!(!every_verb.is_restrictive() && !runs.is_restrictive());
        let stack = crate::test_helper::stack([every_verb, runs.clone()]);
        assert_eq!(Grants::of(&stack).layers, [runs.written()]);
    }

    #[test]
    fn a_worker_row_round_trips_full_width_counts() {
        for state in [
            WorkerState::Running,
            WorkerState::Stopping,
            WorkerState::Ready(Done::Ok(())),
        ] {
            let row = WorkerRow {
                id: u64::MAX,
                title: "job".into(),
                owner: Owner::Worker(WorkerId(u64::MAX - 1)),
                state,
                started: 100,
                elapsed: Finite::new(0.5).unwrap(),
                settled: Some(101),
                retention_left: Some(u64::MAX),
            };
            assert_eq!(WorkerRow::decode(&row.clone().encode()), Ok(row));
        }
    }
}
