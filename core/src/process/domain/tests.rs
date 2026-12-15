//! A domain's lifetime over stand-ins, then over a delegated cgroup2 tree.
//!
//! A stand-in session is a plain directory: a leaf without control files
//! reads as empty, and its kill as that of a cgroup already gone. A regular
//! file stands in for a control file the test sets or reads back; a
//! directory in its place fails the step. Root cases opt in through
//! `RAL_TEST_CGROUP_ROOT`, an empty delegated cgroup2 directory.

use super::{Adoption, News, Session};
use crate::fact::{
    DomainFailure, DomainFailureOs, DomainFailureOutlived, DomainStep, LaunchFailure,
    StandardStream,
};
use crate::protocol::probe::RemnantRow;
use guest_abi::layout::EXEC_CONTROLLERS;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Bounds every wait a root case makes on a helper or a cgroup.
const WAIT: Duration = Duration::from_secs(10);

/// The refusal of `detach` inside a command domain, and the way out it offers.
const REFUSED: &str = "detach: this ral runs inside guest command domain \
                       `ral-exec/session-3/exec-17`, which ends when that command is cancelled \
                       or its session ends, so nothing started here can outlive it";
const WAY_OUT: &str = "Run `detach` from the session's own shell; a program that daemonises \
                       here is adopted by the session.";

fn put(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// A stand-in session over a fresh directory, kept alive by the test.
fn stand_in() -> (tempfile::TempDir, &'static Session) {
    let dir = tempfile::tempdir().expect("a stand-in session's directory");
    let session = Session::stand_in(dir.path());
    (dir, session)
}

/// What `cgroup.events`, `cgroup.procs` and `pids.current` say of a leaf
/// holding `pids`.
fn populate(leaf: &Path, pids: &[u32]) {
    put(&leaf.join("cgroup.events"), "populated 1\nfrozen 0\n");
    let procs = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    put(&leaf.join("cgroup.procs"), &procs);
    put(&leaf.join("pids.current"), &pids.len().to_string());
}

fn failed_at(failure: &DomainFailure, at: DomainStep) {
    assert!(
        matches!(failure, DomainFailure::Os(DomainFailureOs { step, .. }) if *step == at),
        "expected a failure to {at:?}: {failure:?}"
    );
}

fn remnant(tasks: u64, unkilled: bool) -> RemnantRow {
    RemnantRow {
        command: "stand-in".into(),
        tasks,
        unkilled,
    }
}

fn adoptions(news: &[News]) -> Vec<&Adoption> {
    news.iter()
        .filter_map(|item| match item {
            News::Adopted(adoption) => Some(adoption),
            News::Failed { .. } => None,
        })
        .collect()
}

/// The command and step of each failure the news holds.
fn failures(news: &[News]) -> Vec<(&str, Option<DomainStep>)> {
    news.iter()
        .filter_map(|item| match item {
            News::Failed { command, failure } => Some((
                command.as_str(),
                match failure {
                    DomainFailure::Os(DomainFailureOs { step, .. }) => Some(*step),
                    DomainFailure::Outlived(_) => None,
                },
            )),
            News::Adopted(_) => None,
        })
        .collect()
}

// ── Admission ──────────────────────────────────────────────────────────

#[test]
fn leaves_are_numbered_in_memory_from_zero_and_named_below_their_session() {
    let (dir, session) = stand_in();
    let first = session.stand_in_leaf();
    let second = session.stand_in_leaf();
    let shown = crate::path::shown(dir.path());
    assert_eq!(first.name(), format!("{shown}/exec-0"));
    assert_eq!(second.name(), format!("{shown}/exec-1"));
    assert_eq!(first.command(), "stand-in");
    assert!(std::ptr::eq(first.session(), session));
    assert!(dir.path().join("exec-1").is_dir());
    first.release().expect("release an empty leaf");
    second.release().expect("release an empty leaf");
    assert!(!dir.path().join("exec-0").exists() && !dir.path().join("exec-1").exists());
}

#[test]
fn a_session_that_cannot_be_opened_is_an_open_failure() {
    let dir = tempfile::tempdir().expect("a directory");
    let failure = Session::open(&dir.path().join("missing"))
        .err()
        .expect("a missing session cannot be opened");
    failed_at(&failure, DomainStep::Open);
}

#[test]
fn a_leaf_whose_name_is_taken_is_a_creation_failure() {
    let (dir, session) = stand_in();
    put(&dir.path().join("exec-0"), "");
    let failure = session
        .admit("tool".into())
        .err()
        .expect("a taken name admits nobody");
    failed_at(&failure, DomainStep::Create);
}

/// A plain leaf has no `cgroup.procs`, so the admission cannot be opened:
/// nobody was admitted, and the leaf goes again.
#[test]
fn an_admission_that_cannot_be_opened_leaves_no_leaf() {
    let (dir, session) = stand_in();
    let failure = session
        .admit("tool".into())
        .err()
        .expect("a leaf without cgroup.procs admits nobody");
    failed_at(&failure, DomainStep::Open);
    assert!(!dir.path().join("exec-0").exists());
    assert!(session.take_news().is_empty());
}

// ── Kill and observation ───────────────────────────────────────────────

#[test]
fn a_kill_writes_cgroup_kill_and_one_already_gone_succeeds() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    domain.kill().expect("a leaf without cgroup.kill is gone");
    put(&dir.path().join("exec-0/cgroup.kill"), "");
    domain.kill().expect("the kill's write");
    assert_eq!(read(&dir.path().join("exec-0/cgroup.kill")), "1");
}

#[test]
fn a_kill_that_cannot_write_is_a_kill_failure() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    std::fs::create_dir(dir.path().join("exec-0/cgroup.kill")).expect("a directory");
    failed_at(&domain.kill().expect_err("EISDIR"), DomainStep::Kill);
}

#[test]
fn population_is_read_from_cgroup_events() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let events = dir.path().join("exec-0/cgroup.events");
    assert_eq!(domain.populated(), Ok(false), "no cgroup.events: gone");
    put(&events, "populated 1\nfrozen 0\n");
    assert_eq!(domain.populated(), Ok(true));
    put(&events, "populated 0\nfrozen 0\n");
    assert_eq!(domain.populated(), Ok(false));
}

#[test]
fn unreadable_events_are_an_observation_failure() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    std::fs::create_dir(dir.path().join("exec-0/cgroup.events")).expect("a directory");
    failed_at(
        &domain.populated().expect_err("a directory reads as EISDIR"),
        DomainStep::Observe,
    );
}

// ── Finish ─────────────────────────────────────────────────────────────

#[test]
fn finishing_an_empty_leaf_removes_it_and_keeps_nothing() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    domain
        .finish(Duration::ZERO)
        .expect("an empty leaf finishes");
    assert!(!dir.path().join("exec-0").exists());
    assert!(session.remnants().is_empty() && session.take_news().is_empty());
}

#[test]
fn finishing_a_leaf_already_gone_succeeds() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    std::fs::remove_dir(dir.path().join("exec-0")).expect("remove the leaf");
    domain
        .finish(Duration::ZERO)
        .expect("nothing is left to kill");
}

/// A kill that fails leaves the leaf to the session, unkilled.
#[test]
fn a_failed_kill_keeps_the_leaf_as_unkilled() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    std::fs::create_dir(leaf.join("cgroup.kill")).expect("a directory");
    put(&leaf.join("pids.current"), "2");
    failed_at(
        &domain.finish(Duration::ZERO).expect_err("EISDIR"),
        DomainStep::Kill,
    );
    assert!(leaf.is_dir());
    assert_eq!(session.remnants(), [remnant(2, true)]);
}

#[test]
fn a_failed_observation_keeps_the_leaf_as_unkilled() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    std::fs::create_dir(leaf.join("cgroup.events")).expect("a directory");
    put(&leaf.join("pids.current"), "3");
    failed_at(
        &domain.finish(Duration::ZERO).expect_err("EISDIR"),
        DomainStep::Observe,
    );
    assert_eq!(session.remnants(), [remnant(3, true)]);
}

/// A leaf still populated when the grace ends is reported with its pids,
/// killed again on each populated reading, and kept as unkilled.
#[test]
fn a_leaf_populated_past_the_grace_has_outlived_it() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let name = domain.name();
    let leaf = dir.path().join("exec-0");
    put(&leaf.join("cgroup.kill"), "");
    populate(&leaf, &[4711, 4712]);
    let failure = domain
        .finish(Duration::from_millis(20))
        .expect_err("cgroup.events never says populated 0");
    let DomainFailure::Outlived(DomainFailureOutlived {
        domain,
        grace_ms,
        pids,
    }) = failure
    else {
        panic!("a populated leaf outlives the grace: {failure:?}");
    };
    assert_eq!(
        (domain, grace_ms.to_u64(), pids),
        (name, 20, vec![4711, 4712])
    );
    assert_eq!(read(&leaf.join("cgroup.kill")), "1");
    assert_eq!(session.remnants(), [remnant(2, true)]);
}

/// The kill writes into the plain directory, so `rmdir` meets `ENOTEMPTY`:
/// a failed removal alone leaves nothing running, so nothing is kept.
#[test]
fn a_failed_removal_after_the_kill_keeps_nothing() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    put(&leaf.join("cgroup.kill"), "");
    put(&leaf.join("pids.current"), "1");
    failed_at(
        &domain.finish(Duration::ZERO).expect_err("ENOTEMPTY"),
        DomainStep::Remove,
    );
    assert_eq!(read(&leaf.join("cgroup.kill")), "1");
    assert_eq!(session.remnants(), [] as [RemnantRow; 0]);
}

// ── Release, drop and abandonment ──────────────────────────────────────

#[test]
fn releasing_a_leaf_already_gone_succeeds() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    std::fs::remove_dir(dir.path().join("exec-0")).expect("remove the leaf");
    domain.release().expect("ENOENT is a removal");
}

#[test]
fn a_failed_release_is_a_removal_failure() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    put(&dir.path().join("exec-0/cgroup.kill"), "");
    failed_at(
        &domain.release().expect_err("ENOTEMPTY"),
        DomainStep::Remove,
    );
}

/// A domain dropped by an unwind only requests the kill; the leaf waits
/// for the session's end.
#[test]
fn a_dropped_domain_requests_the_kill_and_keeps_its_leaf() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let kill = dir.path().join("exec-0/cgroup.kill");
    put(&kill, "");
    drop(domain);
    assert_eq!(read(&kill), "1");
    assert!(dir.path().join("exec-0").is_dir());
}

#[test]
fn an_abandoned_empty_leaf_goes_without_news() {
    let (dir, session) = stand_in();
    session.stand_in_leaf().abandon();
    assert!(!dir.path().join("exec-0").exists());
    assert!(session.take_news().is_empty());
}

/// A failed birth's rollback cannot fail its command, which never ran: its
/// failure reaches the session's notices, and the leaf stays unkilled.
#[test]
fn an_abandoned_leaf_that_cannot_be_killed_reaches_the_notices() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    std::fs::create_dir(leaf.join("cgroup.kill")).expect("a directory");
    put(&leaf.join("pids.current"), "1");
    domain.abandon();
    assert_eq!(
        failures(&session.take_news()),
        [("stand-in", Some(DomainStep::Kill))]
    );
    assert_eq!(session.remnants(), [remnant(1, true)]);
}

// ── Adoption and the ledger ────────────────────────────────────────────

#[test]
fn adopting_a_leaf_with_no_processes_finishes_it_without_news() {
    let (dir, session) = stand_in();
    session
        .stand_in_leaf()
        .adopt(vec![StandardStream::Stdout])
        .expect("an empty leaf is finished");
    assert!(!dir.path().join("exec-0").exists());
    assert!(session.take_news().is_empty() && session.remnants().is_empty());
    // Killed, not merely released: exited tasks may still populate it.
    let domain = session.stand_in_leaf();
    let kill = dir.path().join("exec-1/cgroup.kill");
    put(&kill, "");
    failed_at(
        &domain
            .adopt(vec![StandardStream::Stdout])
            .expect_err("ENOTEMPTY"),
        DomainStep::Remove,
    );
    assert_eq!(read(&kill), "1");
    assert!(session.take_news().is_empty() && session.remnants().is_empty());
}

/// At most three processes are named, with `comm`; one whose `comm`
/// cannot be read is counted but not named.
#[test]
fn a_populated_leaf_is_adopted_and_reported_once() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    let (own, parent) = (std::process::id(), std::os::unix::process::parent_id());
    populate(&leaf, &[own, u32::MAX, parent, own]);
    domain
        .adopt(vec![StandardStream::Stdout])
        .expect("adopt a populated leaf");
    let comm = |pid: u32| {
        read(Path::new(&format!("/proc/{pid}/comm")))
            .trim_end()
            .to_owned()
    };
    let news = session.take_news();
    let adopted = adoptions(&news);
    let [adoption] = adopted[..] else {
        panic!("one adoption, reported once");
    };
    assert_eq!(adoption.command, "stand-in");
    assert_eq!(adoption.total, 4);
    assert_eq!(
        adoption.processes,
        [(own, comm(own)), (parent, comm(parent)), (own, comm(own))]
    );
    assert_eq!(adoption.held, [StandardStream::Stdout]);
    assert!(session.take_news().is_empty(), "news is taken once");
    assert!(leaf.is_dir(), "an adopted leaf is not killed");
    assert_eq!(session.remnants(), [remnant(4, false)]);
}

/// Nothing waits on a population it cannot read: the leaf is adopted, and
/// the observation reported.
#[test]
fn a_leaf_whose_population_cannot_be_read_is_still_adopted() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    std::fs::create_dir(leaf.join("cgroup.procs")).expect("a directory");
    put(&leaf.join("pids.current"), "1");
    failed_at(
        &domain.adopt(Vec::new()).expect_err("EISDIR"),
        DomainStep::Observe,
    );
    assert_eq!(session.remnants(), [remnant(1, false)]);
}

/// A remnant leaves the ledger on its own exit, released at the next
/// adoption; one whose release fails reaches the notices.
#[test]
fn adopting_prunes_remnants_that_emptied() {
    let (dir, session) = stand_in();
    let leaf = |k: u32| dir.path().join(format!("exec-{k}"));
    for k in 0..3 {
        let domain = session.stand_in_leaf();
        populate(&leaf(k), &[std::process::id()]);
        domain.adopt(Vec::new()).expect("adopt");
    }
    // exec-0 empties and its files go, as a removed cgroup's would.
    for file in ["cgroup.events", "cgroup.procs", "pids.current"] {
        std::fs::remove_file(leaf(0).join(file)).expect("remove a stand-in file");
    }
    // exec-1 empties, but its directory cannot be removed.
    put(&leaf(1).join("cgroup.events"), "populated 0\n");
    // exec-2 cannot be read: it stays.
    std::fs::remove_file(leaf(2).join("cgroup.events")).expect("remove a stand-in file");
    std::fs::create_dir(leaf(2).join("cgroup.events")).expect("a directory");
    session.take_news();

    let last = session.stand_in_leaf();
    populate(&leaf(3), &[std::process::id()]);
    last.adopt(Vec::new()).expect("adopt");
    assert!(!leaf(0).exists(), "an emptied remnant is released");
    assert_eq!(
        failures(&session.take_news()),
        [("stand-in", Some(DomainStep::Remove))]
    );
    assert_eq!(
        session.remnants(),
        [remnant(1, false), remnant(1, false)],
        "the unreadable remnant and the new one stay"
    );
}

/// The probe reads `pids.current` and lists only the running; it never
/// prunes.
#[test]
fn the_remnant_list_reads_and_never_prunes() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let leaf = dir.path().join("exec-0");
    populate(&leaf, &[std::process::id()]);
    domain.adopt(Vec::new()).expect("adopt");
    assert_eq!(session.remnants(), [remnant(1, false)]);
    put(&leaf.join("pids.current"), "0");
    assert_eq!(session.remnants(), [] as [RemnantRow; 0]);
    assert!(leaf.is_dir(), "listing releases nothing");
}

#[test]
fn queued_failures_are_taken_in_order() {
    let (_dir, session) = stand_in();
    let failure = |step| {
        DomainFailure::Os(DomainFailureOs {
            domain: "d".into(),
            step,
            cause: (&io::Error::from(io::ErrorKind::PermissionDenied)).into(),
        })
    };
    session.queue_failure("a".into(), failure(DomainStep::Kill));
    session.queue_failure("b".into(), failure(DomainStep::Remove));
    assert_eq!(
        failures(&session.take_news()),
        [
            ("a", Some(DomainStep::Kill)),
            ("b", Some(DomainStep::Remove))
        ]
    );
    assert!(session.take_news().is_empty());
}

// ── What the failures say ──────────────────────────────────────────────

/// Each step's failure names the domain, and its advice says what became of
/// the processes.
#[test]
fn a_domain_failure_names_its_domain_and_the_fate_of_its_processes() {
    let (dir, session) = stand_in();
    let domain = session.stand_in_leaf();
    let name = domain.name();
    std::fs::create_dir(dir.path().join("exec-0/cgroup.kill")).expect("a directory");
    let killed = LaunchFailure::Domain(domain.kill().expect_err("EISDIR"));
    assert!(
        killed.describe().starts_with(&format!(
            "could not kill the processes in guest command domain `{name}`: "
        )),
        "{}",
        killed.describe()
    );
    assert_eq!(
        killed.advice(),
        ["Its processes may still be running; the session kills them when it ends."]
    );
    let removed = LaunchFailure::Domain(domain.release().expect_err("ENOTEMPTY"));
    assert!(
        removed
            .describe()
            .starts_with(&format!("could not remove guest command domain `{name}`: ")),
        "{}",
        removed.describe()
    );
    assert_eq!(
        removed.advice(),
        ["Nothing runs in it; the empty directory goes when the session ends."]
    );
}

/// Only a leaf of a session encloses; `detached` and the tree's root do not.
#[test]
fn a_domain_is_read_from_the_unified_hierarchy_line() {
    for (text, domain) in [
        (
            "0::/ral-exec/session-3/exec-17\n",
            Some("ral-exec/session-3/exec-17"),
        ),
        (
            "1:name=systemd:/x\n0::/ral-exec/session-0/exec-0\n",
            Some("ral-exec/session-0/exec-0"),
        ),
        ("0::/ral-exec/detached\n", None),
        ("0::/ral-exec/detached/x\n", None),
        ("0::/ral-exec\n", None),
        ("0::/ral-execs/session-0/exec-0\n", None),
        ("0::/ral-engine\n", None),
        ("1:name=systemd:/ral-exec/session-0/exec-0\n", None),
    ] {
        assert_eq!(super::linux::enclosed(text).as_deref(), domain, "{text:?}");
    }
}

/// The refusal's words, as the `detach` builtin raises them.
#[test]
fn a_detach_refusal_names_its_domain_and_the_way_out() {
    let refusal = crate::error::Error::new(crate::fact::Reason::Launch(Box::new(
        LaunchFailure::DetachInDomain("ral-exec/session-3/exec-17".into()),
    )))
    .with_context("detach");
    assert_eq!(refusal.to_string(), REFUSED);
    assert_eq!(refusal.reason.advice(), [WAY_OUT]);
}

// ── Root: a delegated cgroup2 tree ─────────────────────────────────────

/// `RAL_TEST_CGROUP_ROOT`, an empty delegated cgroup2 directory, for a run
/// as root; `None`, saying so, when the run has not opted in.
pub(crate) fn delegated_root() -> Option<PathBuf> {
    let Some(root) = std::env::var_os("RAL_TEST_CGROUP_ROOT").map(PathBuf::from) else {
        eprintln!(
            "skipping a delegated cgroup regression: set RAL_TEST_CGROUP_ROOT to an empty \
             delegated cgroup2 directory and run as root"
        );
        return None;
    };
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    assert_eq!(euid, 0, "RAL_TEST_CGROUP_ROOT is set, so run as root");
    Some(root)
}

/// A tree under the delegated root, laid out as init lays out `ral-exec`: a
/// session and `detached` beside it, the exec controllers enabled below
/// both. Dropping it kills everything inside and removes it.
pub(crate) struct Delegated {
    tree: PathBuf,
}

impl Delegated {
    /// `None` when the run has not opted in.
    pub(crate) fn open(test: &str) -> Option<Self> {
        let root = delegated_root()?;
        put(&root.join("cgroup.subtree_control"), EXEC_CONTROLLERS);
        let made = Self {
            tree: root.join(format!("ral-test-{}-{test}", std::process::id())),
        };
        for cgroup in [made.tree.clone(), made.session()] {
            std::fs::create_dir(&cgroup)
                .unwrap_or_else(|e| panic!("create {}: {e}", cgroup.display()));
            put(&cgroup.join("cgroup.subtree_control"), EXEC_CONTROLLERS);
        }
        std::fs::create_dir(made.detached()).expect("create the detached cgroup");
        Some(made)
    }

    pub(crate) fn session(&self) -> PathBuf {
        self.tree.join("session")
    }

    pub(crate) fn detached(&self) -> PathBuf {
        self.tree.join("detached")
    }

    pub(crate) fn leaf(&self, k: u64) -> PathBuf {
        self.session().join(format!("exec-{k}"))
    }

    /// The leaves the session holds now.
    pub(crate) fn leaves(&self) -> Vec<PathBuf> {
        let mut leaves: Vec<PathBuf> = std::fs::read_dir(self.session())
            .expect("list the session")
            .map(|entry| entry.expect("a session entry").path())
            .filter(|path| path.is_dir())
            .collect();
        leaves.sort();
        leaves
    }

    /// A session over the tree's: each opens it afresh, numbering its leaves
    /// from 0, so a test opens one.
    pub(crate) fn opened(&self) -> &'static Session {
        Box::leak(Box::new(
            Session::open(&self.session())
                .unwrap_or_else(|failure| panic!("{}", failure.describe())),
        ))
    }

    /// The jail an engine over this session would have.
    #[cfg(seccomp)]
    pub(crate) fn jail(
        &self,
        limits: crate::process::jail::JailLimits,
    ) -> crate::process::jail::GuestJail {
        crate::process::jail::GuestJail {
            session: self.opened(),
            detached: crate::path::shown(self.detached()).leak(),
            limits,
        }
    }

    /// Install the session as this process's, as a guest engine installs
    /// the one its argument names: every external this process runs is then
    /// admitted to it. Only an isolated helper may.
    #[cfg(seccomp)]
    pub(crate) fn install(&self) {
        super::install(&[self.session().into_os_string()]).expect("install the delegated session");
    }

    /// The session's end, as init performs it after its engine's reap: kill,
    /// observe empty, remove every leaf and the session.
    pub(crate) fn end(&self) {
        let session = self.session();
        put(&session.join("cgroup.kill"), "1");
        assert!(emptied(&session), "the session's kill must empty it");
        for leaf in self.leaves() {
            std::fs::remove_dir(&leaf).unwrap_or_else(|e| panic!("remove {}: {e}", leaf.display()));
        }
        std::fs::remove_dir(&session).expect("remove the session");
    }
}

impl Drop for Delegated {
    fn drop(&mut self) {
        if !self.tree.is_dir() {
            return;
        }
        let _ = std::fs::write(self.tree.join("cgroup.kill"), "1");
        if !emptied(&self.tree) {
            eprintln!("{} was still populated after its kill", self.tree.display());
        }
        remove_tree(&self.tree);
    }
}

/// Remove `cgroup` and every cgroup below it, deepest first; a failure is
/// reported, not raised.
pub(crate) fn remove_tree(cgroup: &Path) {
    let children = std::fs::read_dir(cgroup).into_iter().flatten().flatten();
    for child in children.filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir())) {
        remove_tree(&child.path());
    }
    if let Err(e) = std::fs::remove_dir(cgroup)
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("could not remove {}: {e}", cgroup.display());
    }
}

/// Whether `cgroup.events` says `populated 1` now.
#[cfg(seccomp)]
pub(crate) fn populated(cgroup: &Path) -> bool {
    read(&cgroup.join("cgroup.events"))
        .lines()
        .any(|line| line == "populated 1")
}

/// Whether `cgroup.events` says `populated 0` within [`WAIT`]: `POLLPRI`
/// only wakes the wait, the read decides.
pub(crate) fn emptied(cgroup: &Path) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let events = std::fs::File::open(cgroup.join("cgroup.events")).expect("open cgroup.events");
    let deadline = Instant::now() + WAIT;
    loop {
        let mut text = [0; 128];
        let n = rustix::io::pread(&events, &mut text, 0).expect("read cgroup.events");
        if text[..n]
            .split(|&b| b == b'\n')
            .any(|line| line == b"populated 0")
        {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let timeout = Timespec::try_from(left).expect("a wait fits a timespec");
        let _ = poll(&mut [PollFd::new(&events, PollFlags::PRI)], Some(&timeout));
    }
}

/// A control socket: the test's end, whose reads are bounded by [`WAIT`],
/// and the end a helper inherits. A helper says its pid on it, then waits
/// for the test to close its end.
pub(crate) fn control() -> (UnixStream, OwnedFd) {
    let (ours, theirs) = crate::process::cloexec_socketpair().expect("a control socket");
    ours.set_read_timeout(Some(WAIT))
        .expect("bound the control socket's reads");
    (ours, OwnedFd::from(theirs))
}

/// The next line a helper said.
pub(crate) fn said(control: &mut UnixStream) -> String {
    let mut line = Vec::new();
    let mut byte = [0];
    loop {
        match control.read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            Ok(_) => panic!(
                "every helper closed the control socket before saying a line: {:?}",
                String::from_utf8_lossy(&line)
            ),
            Err(e) => panic!("no helper said a line within {WAIT:?}: {e}"),
        }
    }
    String::from_utf8(line).expect("a helper says text")
}

/// The pid a helper said.
pub(crate) fn pid(control: &mut UnixStream) -> u32 {
    let line = said(control);
    line.parse()
        .unwrap_or_else(|_| panic!("a helper says its pid, not {line:?}"))
}

/// What the helpers said until every holder of their end was gone: the
/// evidence that each is dead.
pub(crate) fn ended(control: &mut UnixStream) -> String {
    let mut rest = String::new();
    control
        .read_to_string(&mut rest)
        .unwrap_or_else(|e| panic!("a helper still held the control socket after {WAIT:?}: {e}"));
    rest
}

/// Move this whole process into `cgroup`.
fn join(cgroup: &Path) {
    put(&cgroup.join("cgroup.procs"), "0");
}

/// A real leaf holding a member is killed, observed empty, then removed.
#[test]
fn a_real_leaf_is_killed_until_empty_then_removed() {
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::process::CommandExt;

    let Some(tree) = Delegated::open("finish") else {
        return;
    };
    let session = tree.opened();
    let (domain, admission) = session.admit("member".into()).expect("admit");
    let (mut ours, theirs) = control();
    let mut member = std::process::Command::new("/usr/bin/timeout");
    member
        .args(["60", "/bin/sh", "-c", "echo $PPID >&0; exec cat >/dev/null"])
        .stdin(theirs);
    let procs = admission.as_fd().as_raw_fd();
    // SAFETY: one write of a static byte on an inherited descriptor.
    unsafe {
        member.pre_exec(move || {
            if libc::write(procs, b"0".as_ptr().cast(), 1) == 1 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
    let mut member = crate::process::spawn(&mut member).expect("spawn the member");
    drop(admission);
    assert_eq!(pid(&mut ours), member.id());
    assert_eq!(domain.populated(), Ok(true));
    domain
        .finish(crate::process::TEARDOWN_GRACE)
        .expect("the kill empties the leaf within the grace");
    ended(&mut ours);
    assert!(!member.wait().expect("reap the member").success());
    assert!(!tree.leaf(0).exists());
    assert!(session.take_news().is_empty() && session.remnants().is_empty());
}

/// `enclosing` reads `/proc/self/cgroup`, so the helper roots a cgroup
/// namespace where `ral-exec` would stand and moves itself through it; in a
/// leaf, `detach` refuses before preparing anything.
#[test]
fn a_detach_inside_a_domain_is_refused_naming_it() {
    let Some(root) = delegated_root() else {
        return;
    };
    let tree = |pid: u32| root.join(format!("ral-test-{pid}-enclosing"));
    crate::isolated!(a_detach_inside_a_domain_is_refused_naming_it, || {
        // Named for the outer test, which removes it once this helper,
        // still inside, has exited.
        let ns = tree(std::os::unix::process::parent_id());
        let exec = ns.join("ral-exec");
        let leaf = exec.join("session-3/exec-17");
        std::fs::create_dir_all(&leaf).expect("create the leaf");
        std::fs::create_dir(exec.join("detached")).expect("create detached");
        join(&ns);
        // SAFETY: unshare changes only this thread's namespaces; threads it
        // starts inherit them.
        let unshared = unsafe { libc::unshare(libc::CLONE_NEWCGROUP) };
        assert_eq!(unshared, 0, "unshare: {}", io::Error::last_os_error());
        for (cgroup, inside) in [
            (&ns, None),
            (&exec, None),
            (&exec.join("detached"), None),
            (&leaf, Some("ral-exec/session-3/exec-17")),
        ] {
            join(cgroup);
            assert_eq!(
                super::enclosing().as_deref(),
                inside,
                "{}",
                cgroup.display()
            );
        }
        let mut shell = crate::HostSurface {
            statics: vec![crate::shell::builtins::DETACH_BUILTIN],
            ..crate::HostSurface::default()
        }
        .shell(
            crate::io::terminal::TerminalState::default(),
            crate::test_helper::process_cwd(),
        )
        .expect("a detach shell");
        let report = shell.run(crate::protocol::Run::captured(
            r#"detach "a server" /bin/true []"#,
            crate::source::SourceOrigin::named("<test>"),
        ));
        let crate::shell::run::RunReport::Ran {
            ending: crate::fact::Ending::Err(error),
            ..
        } = report
        else {
            panic!("a detach inside a domain must fail");
        };
        assert_eq!(error.to_string(), REFUSED);
        assert_eq!(error.reason.advice(), [WAY_OUT]);
    });
    remove_tree(&tree(std::process::id()));
}
