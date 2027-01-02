//! Record shapes returned by [`crate::fact::Probe`].

use crate::authority::grant::value::{Grant, Server};
use crate::authority::policy::{Flag, GrantStack, Layer, Privilege};
use crate::authority::sandbox;
use crate::data::datum::Datum;
use crate::environ::EnvVars;

pub use crate::fact::{WorkerRow, WorkerState};
pub use crate::process::Footprint;
pub use crate::process::domain::RetainedCgroupRow;

/// What `Probe::Grants` answers: each layer a reader needs
/// ([`Layer::is_shown`]), oldest first, in written form, and which
/// restrictions the answering host cannot hold in full.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct Grants {
    pub layers: Vec<Grant>,
    /// Some layer withholds the GPU, but this host cannot (Windows).
    pub gpu_unheld: bool,
    /// Some layer restricts `run`, but this host holds it only where ral starts
    /// a program, not in the kernel for that program's descendants (Windows).
    /// Where the kernel holds `exec`, this is false even if a name veto under an
    /// every-program allowance or beneath a directory the program can write
    /// remains ral's alone (see `docs/ral-wiki/design/sandbox-limits.md`).
    pub exec_spawn_only: bool,
    /// The names of the answering host's variables that the layers hold back.
    pub not_given: Vec<String>,
}

impl Grants {
    /// `stack` as this host answers for it.
    pub fn of(stack: &GrantStack, env: &EnvVars) -> Self {
        Self {
            layers: stack
                .layers()
                .filter(|layer| layer.is_shown())
                .map(Layer::written)
                .collect(),
            gpu_unheld: stack.gpu_withheld() && !sandbox::WITHHOLDS_GPU,
            exec_spawn_only: !stack.exec_is_top() && !sandbox::EXEC_ENFORCED,
            not_given: env.not_given(stack),
        }
    }

    /// Whether every layer lets programs use the network.
    pub fn online(&self) -> bool {
        self.permits(&Privilege::Net)
    }

    /// Whether every layer lets `server` be called.
    pub fn reaches(&self, server: Server) -> bool {
        self.permits(&Privilege::Verb(Flag::Server(server)))
    }

    fn permits(&self, power: &Privilege) -> bool {
        let permits = |layer: &Grant| layer.filled().powers().evidence(power).permits();
        self.layers.iter().all(permits)
    }
}

/// The names a completer offers beside the builtins, which have their own
/// probe.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct CompletionNames {
    pub bindings: Vec<String>,
    pub handlers: Vec<String>,
}

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub struct PathEntry {
    pub name: String,
    pub dir: bool,
    pub exec: bool,
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{AnyWord, Grant, Item, Side, Target, listed};
    use crate::authority::policy::EditorVerb;
    use crate::data::datum::Datum;
    use crate::test_helper::{absolute, layer, stack};

    #[test]
    fn a_stack_decodes_without_walking() {
        let tmp = tempfile::tempdir().unwrap();
        let stack = stack([layer(Grant {
            allow: Side {
                read: listed([absolute(tmp.path())]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(tmp.path().join("secret"))]),
                ..Side::default()
            },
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
            allow: Side {
                editor: listed(EditorVerb::VARIANTS.iter().copied()),
                ..Side::default()
            },
            ..Grant::default()
        });
        let runs = Grant {
            allow: Side {
                run: listed([Target::Dir(absolute(tmp.path()))]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let cwd = crate::test_helper::process_cwd();
        let resolver = GrantResolver::at(crate::environ::EnvVars::new(), cwd);
        let runs = runs.resolve_extension("test", &resolver).unwrap();
        let runs = crate::authority::policy::Layer::root().extend(runs);
        assert!(!every_verb.is_restrictive() && !runs.is_restrictive());
        let grants = Grants::of(&stack([every_verb, runs.clone()]), &EnvVars::new());
        assert_eq!(grants.layers, [runs.written()]);
    }

    #[test]
    fn an_exclusion_only_exec_restricts_it() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let layer = layer(Grant {
            allow: Side {
                run: Some(vec![Item::Any]),
                ..Side::default()
            },
            deny: Side {
                run: listed([Target::File(absolute(tmp.path()))]),
                ..Side::default()
            },
        });
        let stack = stack([layer]);
        assert!(!stack.exec_is_top());
        let grants = Grants::of(&stack, &EnvVars::new());
        assert!(grants.layers[0].allow.run.is_none());
        assert_eq!(grants.exec_spawn_only, !sandbox::EXEC_ENFORCED);
    }

    #[test]
    fn a_gpu_veto_is_unheld_only_where_the_host_cannot_withhold_it() {
        let stack = stack([layer(Grant {
            deny: Side {
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        })]);
        let grants = Grants::of(&stack, &EnvVars::new());
        assert_eq!(grants.gpu_unheld, !sandbox::WITHHOLDS_GPU);
    }
}
