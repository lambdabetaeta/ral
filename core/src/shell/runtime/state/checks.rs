//! The shell's authority boundary: its live grant stack handed to
//! [`crate::authority::guard`], refusals recorded in one place, and scope
//! guards that push and pop grant layers. A layer holding no opinion on an
//! effect abstains, so a check passes unless some layer withholds.

use crate::authority::guard::{Denial, check_device_name, check_flag, fs_denial};
use crate::authority::policy::{
    Baseline, Flag, FsOp, Grant, GrantStack, LocateError, Meet as _, Refused, Resolved,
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
    pub fn check(&self, flag: Flag, who: &str) -> Settled<()> {
        check_flag(&self.dynamic_env.grants, flag, who).map_err(|denial| denied(denial).into())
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
        self.judge_named::<O>(located, &path)
    }

    fn judge_named<O: Op>(&mut self, located: Located, path: &LexicalPath) -> Settled<Located<O>> {
        self.dynamic_env
            .grants
            .judge::<O, _>(self.baseline(), located)
            .map_err(|refused| self.refuse_fs::<O>(path, refused).into())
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

    /// [`locate`](Self::locate) for a probe, which must tell *absent* from
    /// *refused*: `Ok(None)` where nothing is at the name, so `exists` and
    /// its siblings answer `false` rather than raising, while a grant refusal
    /// is still an `Err`.
    ///
    /// The refusal is judged on what the walk found, the absent leaf
    /// included, and on the name where the walk found nothing — otherwise a
    /// denied path that does not exist would leak the difference by reading
    /// as merely absent.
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
        let held = self.judge_named::<O>(located, path)?;
        Ok(held.stat().is_some().then_some(held))
    }

    /// [`locate`](Self::locate) as a predicate: `None` where the walk fails,
    /// the name is a reserved device, or the grant refuses, so a scan skips
    /// what it may not read instead of aborting.  One off-limits entry must
    /// not blank a whole listing.
    pub fn locate_if_admitted<O: Op>(&mut self, path: &LexicalPath) -> Option<Located<O>> {
        check_device_name(path).ok()?;
        let located = walk(path, LeafMode::Follow).ok()?;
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

    /// Run `f` with `layer` pushed on the caller's stack, then pop it, on
    /// unwind too: `f`'s authority is the caller's ∩ `layer`.  A `grant` block
    /// pushes the machine's `Frame::Grant` instead.
    pub fn with_layer<R>(&mut self, layer: Grant<Resolved>, f: impl FnOnce(&mut Self) -> R) -> R {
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

    /// Push a layer with no paired pop: it survives to process exit.  Where
    /// `ral --capabilities <file.ral>`'s session-wide ceiling lands, above the
    /// [`Grant::<Resolved>::root`] layer [`Shell::fresh`] installs.  Lexical
    /// attenuation (`grant {}`) is the machine's `Frame::Grant`.
    pub fn push_session_capabilities(&mut self, layer: Grant<Resolved>) {
        self.dynamic_env.grants.push(layer);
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

    /// True when a non-root capabilities layer is active.
    pub(crate) fn has_active_capabilities(&self) -> bool {
        self.dynamic_env.grants.is_restrictive()
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::WrittenPath;
    use crate::authority::grant::value::{FsTable, Grant};
    use crate::path::Reading;
    use crate::test_helper::layer;

    fn place(p: &std::path::Path) -> WrittenPath {
        crate::test_helper::absolute(crate::path::utf8(p).unwrap())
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
        assert!(rp.is_discard(), "{}", spelling.display());
        let layer = layer(Grant {
            fs: Some(FsTable {
                read: vec![place(&root)],
                deny: vec![place(&root.join("secret"))],
                ..FsTable::default()
            }),
            ..Grant::default()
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
            fs: Some(FsTable {
                read: vec![place(std::path::Path::new("/"))],
                deny: vec![place(&secret)],
                ..FsTable::default()
            }),
            ..Grant::default()
        };

        for (name, target, hidden_leaf) in [
            ("absent_link", secret.join("missing"), "missing"),
            ("loop_link", secret.join("cycle"), "cycle"),
        ] {
            let link = work.join(name);
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let spelling = link.join(&ups).join("dev/null");
            let rp = LexicalPath::absolute(&spelling).unwrap();
            assert!(rp.is_discard(), "{}", spelling.display());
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
        assert!(open_rp.is_discard());
        let mut shell = crate::test_helper::core_shell();
        let outcome = shell.with_layer(layer(policy), |sh| {
            sh.locate_existing::<Reading>(&open_rp, LeafMode::Follow)
        });
        assert!(matches!(outcome, Ok(None)));
    }
}
