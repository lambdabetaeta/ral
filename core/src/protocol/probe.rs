//! Record shapes returned by [`crate::fact::Probe`].

use crate::authority::grant::value::ExtendedGrant;
use crate::authority::policy::{Grant, GrantStack, Resolved};
use crate::authority::sandbox;
use crate::record;

pub use crate::fact::{WorkerRow, WorkerState};
pub use crate::process::domain::RetainedCgroupRow;

/// What `Probe::Grants` answers: each layer a reader needs
/// ([`Grant::<Resolved>::is_shown`]), oldest first, in written form, and which
/// restrictions the answering host cannot hold in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grants {
    pub layers: Vec<ExtendedGrant>,
    /// Some layer withholds the GPU, but this host cannot (Windows).
    pub gpu_unheld: bool,
    /// Some layer restricts `exec`, but this host holds it only where ral starts
    /// a program, not in the kernel for that program's descendants (Windows).
    /// Where the kernel holds `exec`, this is false even if a name veto under an
    /// every-program allowance or beneath a directory the program can write
    /// remains ral's alone (see `docs/ral-wiki/design/sandbox-limits.md`).
    pub exec_spawn_only: bool,
}

record!(Grants {
    layers: "layers",
    gpu_unheld: "gpu-unheld",
    exec_spawn_only: "exec-spawn-only",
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
            gpu_unheld: stack.gpu().is_some() && !sandbox::WITHHOLDS_GPU,
            exec_spawn_only: !stack.exec_is_top() && !sandbox::EXEC_ENFORCED,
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
    use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
    use crate::authority::policy::{EditorVerb, Gpu};
    use crate::data::datum::Datum;
    use crate::test_helper::{absolute, layer, stack};

    #[test]
    fn a_stack_decodes_without_walking() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = stack([layer(Grant {
            fs: Some(FsTable {
                read: vec![absolute(tmp.path())],
                deny: vec![absolute(tmp.path().join("secret"))],
                ..FsTable::default()
            }),
            ..Grant::default()
        })]);
        let encoded = stack.clone().encode();
        let before = crate::path::steps_taken();
        let decoded = GrantStack::decode(&encoded);
        assert_eq!(crate::path::steps_taken(), before, "a walk was taken");
        assert_eq!(decoded, Ok(stack));
    }

    /// Neither the ambient root nor a layer that restricts and extends nothing
    /// is shown.
    #[test]
    fn the_answer_holds_the_layers_a_reader_needs() {
        use crate::authority::grant::freeze::GrantResolver;
        use strum::VariantArray;
        let tmp = tempfile::tempdir().unwrap();
        let every_verb = layer(Grant {
            editor: Some(EditorVerb::VARIANTS.iter().copied().collect()),
            ..Grant::default()
        });
        let runs = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Dir(absolute(tmp.path()))],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        let cwd = crate::test_helper::process_cwd();
        let resolver = GrantResolver::at(crate::environ::EnvVars::new(), cwd);
        let runs = runs.resolve_extension("test", &resolver).unwrap();
        let runs = crate::authority::policy::Grant::<Resolved>::root().extend(runs);
        assert!(!every_verb.is_restrictive() && !runs.is_restrictive());
        let grants = Grants::of(&stack([every_verb, runs.clone()]));
        assert_eq!(grants.layers, [runs.written()]);
    }

    #[test]
    fn an_exclusion_only_exec_restricts_it() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let layer = layer(Grant {
            exec: Some(ExecTable {
                deny: vec![Target::File(absolute(tmp.path()))],
                ..ExecTable::default()
            }),
            ..Grant::default()
        });
        let stack = stack([layer.with_every()]);
        assert!(!stack.exec_is_top());
        let grants = Grants::of(&stack);
        assert!(grants.layers[0].grant.exec.is_none());
        assert_eq!(grants.exec_spawn_only, !sandbox::EXEC_ENFORCED);
    }

    #[test]
    fn a_gpu_veto_is_unheld_only_where_the_host_cannot_withhold_it() {
        let stack = stack([layer(Grant {
            gpu: Some(Gpu::Withheld),
            ..Grant::default()
        })]);
        assert_eq!(Grants::of(&stack).gpu_unheld, !sandbox::WITHHOLDS_GPU);
    }
}
