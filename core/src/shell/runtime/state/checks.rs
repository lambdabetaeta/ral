//! Shell authority checks against the active grant stack.

use crate::authority::guard::{Denial, check_device_name, check_flag, fs_denial};
use crate::authority::policy::{
    Baseline, Flag, FsOp, GrantStack, Layer, LocateError, Meet as _, Refused,
};
use crate::authority::sandbox::SandboxProjection;
use crate::fact::{IoOperation, IoSubject, Reason};
use crate::path::{Dir, Handle, LeafMode, LexicalPath, Located, Op, Trace, is_loop, walk};
use crate::shell::runtime::{Break, Check, Error, Mooring, Resource, Settled, Shell};
use std::collections::BTreeMap;
use std::io;

fn denied(denial: Denial) -> Error {
    Error::new(Reason::Denied(Box::new(denial)))
}

impl Shell {
    /// Check a boolean capability: `Err` if a layer of the active stack
    /// withholds `flag`, naming `who` in the refusal.
    ///
    /// # Errors
    /// `Err` if a layer of the active stack withholds it.
    pub fn check(&mut self, flag: Flag, who: &str) -> Settled<()> {
        check_flag(&self.dynamic_env.grants, flag, who)
            .map_err(|denial| self.record_refusal(None, denial).into())
    }

    fn record_refusal(&mut self, mooring: Option<&Mooring>, denial: Denial) -> Error {
        if let Some(check) = denial.audit_check() {
            self.record_check(mooring, check);
        }
        denied(denial)
    }

    /// Record an exec `denial` against `mooring` and mint the `Break` that refuses.
    pub(crate) fn exec_refused(&mut self, denial: Denial, mooring: &Mooring) -> Break {
        self.record_refusal(Some(mooring), denial).into()
    }

    /// The baseline every fs judgment of this shell reads: its runtime's.
    pub fn baseline(&self) -> &Baseline {
        self.session.runtime.baseline()
    }

    /// An object a caller already holds, judged for `O` by the live stack: the
    /// absent leaf a name ral invents is, before anything makes it.
    ///
    /// # Errors
    /// The grant's refusal.
    pub fn judge<O: Op>(&mut self, located: Located) -> Settled<Located<O>> {
        let path = self.anchor(located.real().as_path());
        self.dynamic_env
            .grants
            .judge::<O, _>(self.baseline(), located)
            .map_err(|refused| self.refuse_fs::<O>(&path, refused).into())
    }

    fn refuse_fs<O: Op>(&mut self, path: &LexicalPath, refused: Refused) -> Error {
        let denial = fs_denial(&self.dynamic_env.grants, refused, O::FS, path);
        self.record_refusal(None, denial)
    }

    fn io_failure(operation: IoOperation, path: &LexicalPath, e: &io::Error) -> Error {
        Error::io(
            operation,
            IoSubject::Path(crate::text::quote_native(path.as_path().as_os_str())),
            e,
        )
    }

    /// The stack's verdict on `path` raised: a refusal worded and recorded; a
    /// walk failure phrased with the name as written.
    fn raised<O: Op, T>(
        &mut self,
        operation: IoOperation,
        path: &LexicalPath,
        verdict: Result<T, LocateError>,
    ) -> Result<T, Error> {
        match verdict {
            Ok(found) => Ok(found),
            Err(LocateError::Io(e)) => Err(Self::io_failure(operation, path, &e)),
            Err(LocateError::Refused(refused)) => Err(self.refuse_fs::<O>(path, refused)),
        }
    }

    /// Walk `path` to an `H`, judge it for `O`, and report I/O failures under
    /// `operation`.
    ///
    /// # Errors
    /// As [`locate`](Self::locate), preserving `operation` on walk I/O failure.
    pub(crate) fn locate_for<O: Op, H: Handle>(
        &mut self,
        operation: IoOperation,
        path: &LexicalPath,
    ) -> Result<H::As<O>, Error> {
        check_device_name(path).map_err(denied)?;
        let verdict = self
            .dynamic_env
            .grants
            .locate::<O, H>(self.baseline(), path);
        self.raised::<O, _>(operation, path, verdict)
    }

    /// The fs check: walk `path` to the object it names, symlink-free, and
    /// authorise *that object* for `O`.  The handle handed back performs
    /// every operation relative to the object's directory handle, so what was
    /// judged is what gets opened — a dangling link is judged at its target,
    /// and a component swapped after the judgment is never followed.  Every
    /// write in ral comes through here.
    ///
    /// # Errors
    /// The grant's refusal, of the name where the walk fails; else the walk's
    /// I/O error, phrased with the name as written; or the refusal of a
    /// reserved device name.
    pub fn locate<O: Op>(&mut self, path: &LexicalPath) -> Settled<Located<O>> {
        Ok(self.locate_for::<O, Located>(IoOperation::Walk, path)?)
    }

    /// [`locate`](Self::locate) for a directory entered.
    ///
    /// # Errors
    /// As [`locate`](Self::locate).
    pub fn locate_dir<O: Op>(&mut self, path: &LexicalPath) -> Settled<Dir<O>> {
        Ok(self.locate_for::<O, Dir>(IoOperation::Walk, path)?)
    }

    /// Return `Ok(None)` for absence only after judging the access. A denial must
    /// not disclose whether the path exists.
    ///
    /// # Errors
    /// The grant's refusal, on the object or on the name; or the refusal of a
    /// reserved device name.
    pub fn locate_existing<O: Op>(
        &mut self,
        path: &LexicalPath,
        leaf: LeafMode,
    ) -> Settled<Option<Located<O>>> {
        check_device_name(path).map_err(denied)?;
        let located = match walk(path, leaf) {
            Ok(located) => located,
            Err(e) => {
                let verdict =
                    self.dynamic_env
                        .grants
                        .judge_failure(self.baseline(), O::FS, path, &e);
                self.raised::<O, _>(IoOperation::Walk, path, verdict)?;
                return if is_loop(&e) {
                    Err(Self::io_failure(IoOperation::Walk, path, &e).into())
                } else {
                    Ok(None)
                };
            }
        };
        let held = (self.dynamic_env.grants)
            .judge_named::<O, _>(self.baseline(), path, located)
            .map_err(|refused| self.refuse_fs::<O>(path, refused))?;
        Ok(held.stat().is_some().then_some(held))
    }

    /// Skip entries whose walk fails, names are reserved, or access is denied.
    pub fn locate_if_admitted<O: Op>(
        &mut self,
        path: &LexicalPath,
        leaf: LeafMode,
    ) -> Option<Located<O>> {
        check_device_name(path).ok()?;
        let located = walk(path, leaf).ok()?;
        self.dynamic_env
            .grants
            .judge::<O, _>(self.baseline(), located)
            .ok()
    }

    /// Whether the live stack admits `op` on an access already walked — no
    /// audit, no refusal: the question an fs check asks about a *side* read it
    /// may simply forgo, such as a write's before-image.
    pub fn admits_fs(&self, op: FsOp, trace: &Trace) -> bool {
        self.dynamic_env
            .grants
            .admits_fs(self.baseline(), op, trace)
    }

    /// The OS-renderable projection of the live capability stack; `None` when
    /// no layer restricts enough to need an OS sandbox at all.
    pub fn sandbox_projection(&self) -> Option<SandboxProjection> {
        SandboxProjection::of(&self.dynamic_env.grants, self.baseline(), None)
    }

    /// Run `f` with the caller's authority intersected with `layer`, removing it on unwind too.
    pub fn with_layer<R>(&mut self, layer: Layer, f: impl FnOnce(&mut Self) -> R) -> R {
        let at = self.dynamic_env.grants.len();
        self.dynamic_env.grants.push(layer);
        self.audit_deputy_prefixes();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.dynamic_env.grants.remove(at);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Push a layer for the remainder of the session.
    pub fn push_session_capabilities(&mut self, layer: Layer) {
        self.dynamic_env.grants.push(layer);
        self.audit_deputy_prefixes();
    }

    /// Push `grants` for the remainder of the session, peers side by side:
    /// the first chain continues the session's, the rest are independent.
    pub fn push_session_stack(&mut self, grants: GrantStack) {
        self.dynamic_env.grants.push_stack(grants);
        self.audit_deputy_prefixes();
    }

    /// Put `house` beneath the session's grants, as chains of its own and part of its ceiling.
    pub(crate) fn hold_beneath(&mut self, house: &GrantStack) {
        self.session.ceiling_len = self.session.ceiling_len.saturating_add(house.len());
        let session = std::mem::take(&mut self.dynamic_env.grants);
        self.dynamic_env.grants = house.clone().meet(session);
        self.audit_deputy_prefixes();
    }

    /// Meet `grants` with the session's as independent chains: like
    /// [`Shell::push_session_capabilities`], they survive to process exit.
    pub(crate) fn meet_session_capabilities(&mut self, grants: GrantStack) {
        self.dynamic_env.grants = std::mem::take(&mut self.dynamic_env.grants).meet(grants);
        self.audit_deputy_prefixes();
    }

    /// The narrowings pushed above this session's launch ceiling.
    pub(crate) fn recorded_grants(&self) -> GrantStack {
        self.dynamic_env.grants.slice_from(self.session.ceiling_len)
    }

    /// Observe a `deputy` capability check per flagged prefix of the stack
    /// just pushed.  [`crate::authority::policy::deputy_prefixes`] takes the stack
    /// and only reports, never denies.  No-op unless a trail is open; a
    /// `Flagged` check has no rail branch, and the scope guards hold no
    /// `Mooring`.
    pub(crate) fn audit_deputy_prefixes(&mut self) {
        if !self.local.audit.active() {
            return;
        }
        let prefixes =
            crate::authority::policy::deputy_prefixes(&self.dynamic_env.grants, self.baseline());
        for prefix in prefixes {
            let fields = BTreeMap::from([("prefix".to_string(), prefix.shown())]);
            self.record_check(None, Check::new(Resource::Deputy, fields));
        }
    }

    /// Whether every program launched here is confined.
    pub(crate) fn confines(&self) -> bool {
        SandboxProjection::confines(&self.dynamic_env.grants)
    }

    /// True when a non-root capabilities layer is active.
    pub(crate) fn has_active_capabilities(&self) -> bool {
        self.dynamic_env.grants.is_restrictive()
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::authority::policy::Baseline;
    use crate::io::{Source, terminal::TerminalState};
    use crate::path::Reading;
    use crate::shell::runtime::Runtime;
    use crate::test_helper::{absolute, layer};

    /// The device is probed under any grant, but by its own name alone.
    #[test]
    fn the_discard_device_is_probed_by_its_own_name_and_no_other() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        let link = link.to_str().unwrap();
        // macOS's baseline reads all of `/dev`: an empty one leaves only the exemption.
        let runtime =
            Runtime::bare_on(Baseline::default(), TerminalState::default(), Source::Empty);
        let mut shell = Shell::fresh(runtime.into(), crate::test_helper::process_cwd(), true);
        for (spelling, admitted) in [
            ("/dev/null", true),
            ("/dev//./null", true),
            ("/dev/../dev/null", false),
            ("/dev/zero", false),
            ("/dev", false),
            (link, false),
        ] {
            let rp = LexicalPath::absolute(std::path::Path::new(spelling)).unwrap();
            for leaf in [LeafMode::Follow, LeafMode::NoFollow] {
                let policy = layer(Grant {
                    allow: Side {
                        read: listed([absolute("/nowhere")]),
                        ..Side::default()
                    },
                    ..Grant::default()
                });
                let probed =
                    shell.with_layer(policy, |sh| sh.locate_existing::<Reading>(&rp, leaf));
                assert_eq!(matches!(probed, Ok(Some(_))), admitted, "{spelling}");
            }
        }
    }

    /// A discard spelling that walks elsewhere is judged where it walks.
    #[test]
    fn a_spelling_folding_to_the_discard_device_is_judged_where_it_walks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let depth = root.components().count() - 1;
        let deep: std::path::PathBuf = std::iter::repeat_n("a", depth + 1).collect();
        std::fs::create_dir_all(root.join("work").join(&deep)).unwrap();
        std::os::unix::fs::symlink(root.join("work").join(&deep), root.join("work/l")).unwrap();
        std::fs::create_dir(root.join("dev")).unwrap();
        std::fs::write(root.join("secret"), "key").unwrap();
        std::os::unix::fs::symlink(root.join("secret"), root.join("dev/null")).unwrap();
        let ups: std::path::PathBuf = std::iter::repeat_n("..", depth + 2).collect();
        let spelling = root.join("work/l").join(ups).join("dev/null");
        let rp = LexicalPath::absolute(&spelling).unwrap();
        assert!(!rp.is_direct_discard(), "{}", spelling.display());
        let layer = layer(Grant {
            allow: Side {
                read: listed([absolute(&root)]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(root.join("secret"))]),
                ..Side::default()
            },
        });
        let mut shell = crate::test_helper::core_shell();
        let refused = shell.with_layer(layer, |sh| sh.locate::<Reading>(&rp).err());
        let refused = refused.expect("the walk lands on the denied secret");
        assert!(refused.to_string().contains("denied"), "{refused}");
    }

    /// A spelling folding to `/dev/null` via `..` that fails in an excluded
    /// absent or looping subtree is refused, never leaked as `Ok(None)` or `ELOOP`.
    #[test]
    fn locate_existing_refuses_a_discard_spelling_failing_in_a_denied_subtree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let depth = root.components().count() - 1;
        let ups: std::path::PathBuf = std::iter::repeat_n("..", depth + 2).collect();
        let work = root.join("work");
        let secret = root.join("secret");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::os::unix::fs::symlink(secret.join("cycle"), secret.join("cycle")).unwrap();

        let policy = Grant {
            allow: Side {
                read: listed([absolute("/")]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(&secret)]),
                ..Side::default()
            },
        };

        for (name, target, hidden_leaf) in [
            ("absent_link", secret.join("missing"), "missing"),
            ("loop_link", secret.join("cycle"), "cycle"),
        ] {
            let link = work.join(name);
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let spelling = link.join(&ups).join("dev/null");
            let rp = LexicalPath::absolute(&spelling).unwrap();
            assert!(!rp.is_direct_discard(), "{}", spelling.display());

            let mut shell = crate::test_helper::core_shell();
            let outcome = shell.with_layer(layer(policy.clone()), |sh| {
                sh.locate_existing::<Reading>(&rp, LeafMode::Follow)
            });
            let Err(Break::Error(error)) = outcome else {
                panic!("{name}: expected refusal");
            };
            let Reason::Denied(denial) = &error.reason else {
                panic!("{name}: expected Reason::Denied, got {:?}", error.reason);
            };
            assert!(!denial.missing_allowance(), "{name}: {error}");
            assert!(!error.to_string().contains(hidden_leaf), "{name}: {error}");
        }

        let open_link = work.join("open_link");
        std::os::unix::fs::symlink(work.join("missing"), &open_link).unwrap();
        let open_rp = LexicalPath::absolute(&open_link.join(&ups).join("dev/null")).unwrap();
        assert!(!open_rp.is_direct_discard());
        let mut shell = crate::test_helper::core_shell();
        let outcome = shell.with_layer(layer(policy), |sh| {
            sh.locate_existing::<Reading>(&open_rp, LeafMode::Follow)
        });
        assert!(matches!(outcome, Ok(None)));
    }
}
