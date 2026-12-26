//! Binding leases for idle top-level names. Session-mode `let` starts leases
//! for non-baseline names after arming. Direct host writes do not start leases.
//!
//! The ledger is local to each shell; mutations require `&mut Shell`.

use crate::data::datum::Datum;
use crate::shell::concurrency::pins_live_work;
use crate::shell::runtime::Env;
use std::collections::HashSet;
use std::sync::Arc;

/// Binding expiry and warning thresholds.
///
/// `idle_calls` counts source-run epochs, advanced at run entry.
/// Each install at or above `large_binding_bytes` by shallow-size estimate
/// queues a notice, regardless of lease age.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BindingLease {
    pub idle_calls: u64,
    pub large_binding_bytes: u64,
}

/// The transcript facts of one pruned name.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct Pruned {
    pub name: String,
    /// Epochs elapsed since last use at prune time (`>= lease.idle_calls`).
    pub idle_calls: u64,
    /// The pruned value's [`Value::type_name`](crate::Value::type_name).
    pub kind: String,
}

/// Warning for a session-scope install at or above the shallow-size threshold.
#[derive(Clone, Debug)]
pub(crate) struct LargeBindingNotice {
    pub(crate) name: String,
    pub(crate) bytes: u64,
}

impl std::fmt::Display for LargeBindingNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "note: large binding `{}` (~{} bytes) held in session memory; consider writing it \
             to a file and binding the path instead of the captured bytes",
            self.name, self.bytes,
        )
    }
}

#[derive(Clone)]
struct Armed {
    lease: BindingLease,
    /// The committed-run clock. Ticks once per source run.
    epoch: u64,
    /// Names visible at arm time. Rebindings of those names are also exempt.
    baseline: Arc<HashSet<String>>,
    /// Leased candidates: name -> last-used epoch, one entry per non-baseline
    /// name installed at session scope since arming.
    last_used: imbl::HashMap<String, u64>,
    large_bindings: Vec<LargeBindingNotice>,
}

/// Per-shell binding-lease ledger, inactive by default.
#[derive(Clone, Default)]
pub(crate) struct BindingLedger(Option<Armed>);

impl BindingLedger {
    /// Arm with the given exempt names, replacing any prior ledger.
    pub(crate) fn arm(&mut self, lease: BindingLease, baseline: impl IntoIterator<Item = String>) {
        self.0 = Some(Armed {
            lease,
            epoch: 0,
            baseline: Arc::new(baseline.into_iter().collect()),
            last_used: imbl::HashMap::new(),
            large_bindings: Vec::new(),
        });
    }

    #[cfg(test)]
    pub(crate) fn exempts(&self, name: &str) -> bool {
        self.0
            .as_ref()
            .is_some_and(|armed| armed.baseline.contains(name))
    }

    #[cfg(test)]
    pub(crate) fn epoch(&self) -> u64 {
        self.0.as_ref().expect("armed").epoch
    }

    pub(crate) fn armed(&self) -> bool {
        self.0.is_some()
    }

    /// Advance the committed-run clock by one.
    pub(crate) fn tick(&mut self) {
        if let Some(armed) = &mut self.0 {
            armed.epoch += 1;
        }
    }

    /// Stamp an install or rebind: baseline names are ignored, a candidate
    /// gets the current epoch — writing a name is itself interest in it.
    pub(crate) fn note_install(&mut self, name: &str) {
        let Some(armed) = &mut self.0 else { return };
        if armed.baseline.contains(name) {
            return;
        }
        armed.last_used.insert(name.to_string(), armed.epoch);
    }

    /// Renew existing leases for names in `names`.
    pub(crate) fn renew<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let Some(armed) = &mut self.0 else { return };
        let epoch = armed.epoch;
        for name in names {
            if let Some(last) = armed.last_used.get_mut(name) {
                *last = epoch;
            }
        }
    }

    /// Names idle past the lease's bound with the epochs each has been idle,
    /// in sorted name order so a prune pass is deterministic.
    pub(crate) fn expired(&self) -> Vec<(String, u64)> {
        let Some(armed) = &self.0 else {
            return Vec::new();
        };
        let mut out: Vec<(String, u64)> = armed
            .last_used
            .iter()
            .filter_map(|(name, last)| {
                let idle = armed.epoch.saturating_sub(*last);
                (idle >= armed.lease.idle_calls).then(|| (name.clone(), idle))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The armed lease — read by `Shell::note_define` for its
    /// large-binding check.
    pub(crate) fn lease(&self) -> Option<BindingLease> {
        self.0.as_ref().map(|armed| armed.lease)
    }

    /// Queue one notice for each qualifying install, including rebindings.
    pub(crate) fn queue_large_binding_notice(&mut self, name: String, bytes: u64) {
        if let Some(armed) = &mut self.0 {
            armed
                .large_bindings
                .push(LargeBindingNotice { name, bytes });
        }
    }

    pub(crate) fn take_large_binding_notices(&mut self) -> Vec<LargeBindingNotice> {
        match &mut self.0 {
            Some(armed) => std::mem::take(&mut armed.large_bindings),
            None => Vec::new(),
        }
    }

    /// Prune every leased name idle past the armed lease's bound, from `env`.
    ///
    /// Visit expired names in sorted order. Missing bindings lose their leases
    /// silently. Values reaching `running` or `stopping` handles stay pinned.
    /// Other expired bindings lose both value and scheme.
    pub(crate) fn prune(&mut self, env: &mut Env) -> Vec<Pruned> {
        let expired = self.expired();
        let Some(armed) = &mut self.0 else {
            return Vec::new();
        };
        let mut pruned = Vec::new();
        for (name, idle_calls) in expired {
            match env.get(&name) {
                None => {
                    armed.last_used.remove(&name);
                }
                Some(value) if pins_live_work(value) => {}
                Some(value) => {
                    let kind = value.type_name().to_string();
                    env.unset(&name);
                    armed.last_used.remove(&name);
                    pruned.push(Pruned {
                        name,
                        idle_calls,
                        kind,
                    });
                }
            }
        }
        pruned
    }

    /// Count active leases without renewing them.
    pub(crate) fn leased_count(&self) -> usize {
        self.0.as_ref().map_or(0, |armed| armed.last_used.len())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::BindingLease;
    use crate::RunIo;
    use crate::protocol::{Program, Run};
    use crate::shell::concurrency::HandleInner;
    use crate::shell::run::RunReport;
    use crate::shell::runtime::{
        DefaultPolicy, End, HookName, HookSignature, Settled, Shell, Value, WorkerId,
    };
    use crate::source::SourceOrigin;
    use crate::ty::{Binders, Grade, Ty};

    /// A shell leasing for two calls every binding made after its birth but
    /// `seeded`, a host's.
    fn armed_shell() -> Shell {
        let mut shell = crate::test_helper::fresh_shell();
        seed(&mut shell, "seeded");
        shell.arm_binding_lease(BindingLease {
            idle_calls: 2,
            large_binding_bytes: 64,
        });
        shell
    }

    /// Bind `name` as a host does, outside a run.
    fn seed(shell: &mut Shell, name: &str) {
        shell.set_var(name.into(), Value::int(1), Binders::close(|_| Ty::int()));
    }

    fn run(shell: &mut Shell, program: impl Into<Program>) -> RunReport {
        let origin = SourceOrigin::named("<test>");
        shell.run(Run {
            io: RunIo::Capture,
            ..Run::foreground(program, origin)
        })
    }

    fn top_level(shell: &mut Shell, source: &str) -> Settled<Value> {
        run(shell, source).expect_ran().into_settled()
    }

    /// The epoch `name` was last used at, if it is leased.
    fn last_used(shell: &Shell, name: &str) -> Option<u64> {
        shell
            .session
            .bindings
            .0
            .as_ref()
            .expect("armed")
            .last_used
            .get(name)
            .copied()
    }

    fn pruned(shell: &mut Shell) -> Vec<(String, String)> {
        let pruned = shell.session.bindings.prune(&mut shell.env);
        pruned.into_iter().map(|p| (p.name, p.kind)).collect()
    }

    /// Whatever pattern or group a session `let` binds is leased; a name
    /// bound in a block or a module is not, nor one the prelude or the host
    /// bound.
    #[test]
    fn only_session_lets_are_leased() {
        let mut shell = armed_shell();
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("module.ral");
        std::fs::write(&module, "let internal = 99\n").unwrap();
        let source = format!(
            "let [first, ...rest] = [1, 2, 3]\n\
             let even = {{ |n| if $[$n == 0] {{ return true }} else {{ odd $[$n - 1] }} }}\n\
             let odd = {{ |n| if $[$n == 0] {{ return false }} else {{ even $[$n - 1] }} }}\n\
             let imported = use '{}'\n\
             grant [exec: [allow: []]] {{ let local = 1 }}",
            module.display()
        );
        top_level(&mut shell, &source).unwrap();
        // Rebinding a seeded name starts no lease.
        top_level(&mut shell, "let seeded = 2\nlet map = $[1]").unwrap();
        seed(&mut shell, "host");
        for name in ["first", "rest", "even", "odd", "imported"] {
            assert!(last_used(&shell, name).is_some(), "{name}");
        }
        for name in ["internal", "local", "seeded", "map", "host"] {
            assert!(last_used(&shell, name).is_none(), "{name}");
        }
        assert_eq!(shell.leased_binding_count(), 5);
    }

    /// Each checked run ages every lease by one call, and a run that evaluates
    /// restores those of the session names its source mentions, wherever.
    #[test]
    fn a_lease_is_renewed_by_mention_alone() {
        let mut shell = armed_shell();
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("module.ral");
        std::fs::write(&module, "let x = $[7]\nlet y = $x\n").unwrap();
        top_level(&mut shell, "let x = $[1]\nlet body = { $x }").unwrap();
        let hook = shell.scope_lookup("body").cloned().unwrap();
        let name = HookName::session("prompt");
        shell
            .register_hook(
                name.clone(),
                hook,
                HookSignature::Block,
                DefaultPolicy::denied(),
            )
            .unwrap();
        let hooked = Program::Hook { name, args: vec![] };
        for (program, ticks, renews) in [
            ("return $[$x + 1]".into(), 1, true),
            ("return $[1]".into(), 1, false),
            ("return \"interpolated $x\"".into(), 1, true),
            ("return $[$x + true]".into(), 1, false),
            (hooked, 0, false),
            (format!("use '{}'", module.display()).into(), 1, false),
        ] {
            let program: Program = program;
            let shown = format!("{program:?}");
            let (epoch, used) = (shell.session.bindings.epoch(), last_used(&shell, "x"));
            run(&mut shell, program);
            let now = shell.session.bindings.epoch();
            assert_eq!(now, epoch + ticks, "{shown}");
            assert_eq!(
                last_used(&shell, "x"),
                if renews { Some(now) } else { used },
                "{shown}"
            );
        }
    }

    /// A pruned name goes with its type; one the host's environment dropped
    /// already goes without notice, and a host's own binding never.
    #[test]
    fn an_idle_binding_is_pruned() {
        let mut shell = armed_shell();
        seed(&mut shell, "host");
        let before = shell.env.clone();
        top_level(&mut shell, "let gone = $[1]").unwrap();
        shell.env = before;
        top_level(&mut shell, "let idle = $[1]").unwrap();
        for _ in 0..2 {
            assert_eq!(pruned(&mut shell), []);
            top_level(&mut shell, "return ()").unwrap();
        }
        assert_eq!(pruned(&mut shell), [("idle".to_owned(), "Int".to_owned())]);
        assert_eq!(shell.leased_binding_count(), 0);
        assert!(shell.scope_lookup("host").is_some());
        let RunReport::Static { diagnostics, .. } = run(&mut shell, "return $idle") else {
            panic!("a pruned name is unbound")
        };
        let report = diagnostics.render(shell.exit_hints());
        assert!(report.contains("undefined variable: $idle"), "{report}");
    }

    /// A worker's handle pins its binding while the worker runs, though it was
    /// cancelled, and no longer.
    #[test]
    fn a_live_worker_pins_its_handles_name() {
        for cancelled in [false, true] {
            let mut shell = armed_shell();
            let home = crate::process::SessionScope::default().child();
            let (handle, permit) = HandleInner::new(
                WorkerId(9),
                "pin".into(),
                home,
                crate::io::Streams::default(),
            );
            if cancelled {
                handle.claim_and_stop();
            }
            let scheme = Binders::close(|b| Ty::handle(Grade::Var(b.grade()), Ty::unit()));
            shell.set_var("h".into(), Value::handle(handle), scheme);
            shell.session.bindings.note_install("h");
            for _ in 0..3 {
                top_level(&mut shell, "return ()").unwrap();
            }
            assert_eq!(pruned(&mut shell), []);
            let _ = permit.finish(End::Ok(Value::UNIT), crate::shell::runtime::Done::Ok(()));
            assert_eq!(pruned(&mut shell), [("h".to_owned(), "Handle".to_owned())]);
        }
    }

    #[test]
    fn a_large_binding_is_warned_of_at_each_install() {
        let mut shell = armed_shell();
        for length in [80, 90, 10] {
            let source = format!("let x = '{}'", "a".repeat(length));
            let RunReport::Ran { captured, .. } = run(&mut shell, &*source) else {
                panic!("a `let` runs")
            };
            let stderr = String::from_utf8(captured.unwrap().stderr.bytes).unwrap();
            let warned = usize::from(length > 64);
            assert_eq!(
                stderr.matches("large binding `x`").count(),
                warned,
                "{stderr}"
            );
            assert_eq!(
                stderr.matches(&format!("~{length} bytes")).count(),
                warned,
                "{stderr}"
            );
        }
    }
}
