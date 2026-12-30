---
verified_at_commit: 4957446a7
verified_at_date: 2026-12-30
anchors: [walk, walk_excluded, failure_trace, Trace, RealPath, Located, Dir, ExclusionEvidence, Excluded, GrantStack::judge, Shell::admitted_walk, rehold]
---

# Path judgment: what ral checks when it touches a file

**A name is never authority: the walk turns every name into objects once, a judgment consumes the walk's transcript, and the action goes through the judged handles.** Policy is resolved to objects once, when a layer is decoded, and never again ([[decisions/261021_one-path|one-path]] argues why). This page is the in-process half of [[internals/capability-enforcement|capability-enforcement]] for the filesystem; its files are mapped in [[map/core/path|path]].

The flow is four steps:

1. **Walk.** `walk` resolves a spelling from the root through directory handles and returns an *unjudged* handle with the transcript of what it opened.
2. **Transcript.** The `Trace` is the only evidence: what was opened, under which stored name, with which identity.
3. **Verdict.** `GrantStack::judge` folds the stack against the trace for the operation and, if it admits, vouches for the handle ([[invariants/grants-judge-objects|grants-judge-objects]]).
4. **Use.** Reading and writing go through the judged handle, which is what was walked.

## The walk and its transcript

**The walk descends from the root through directory handles and splices every link itself.** Each open is relative to a handle it already holds, so a swap between steps changes which child is obtained and the transcript says which.

- **A `Trace` is the evidence.** The root's identity; one `Step` per component opened, each with the name as the filesystem stores it, its `ObjectId` and its kind, all read from the handle just opened; and the missing tail, empty for an object, one name for a create target. Its `RealPath` is computed from the steps by the one constructor, so it cannot disagree with them. It also records, as `passed`, each link whose target the walk read and each directory a `..` climbed out of: what else a lookup of the spelling looks up.
- **A `RealPath` is a position**: no link, `.` or `..` in it. A `Trace` is a position and the proof of having walked to it; it is made by the walk, or decoded from same-host data by `Trace`'s `Datum::decode`, which checks the shape of the whole.
- **A link is read through the handle held on it** and its target walked from the link's own directory, so no name is read twice. A `..` climbs out of the link's target, not out of the link's place, and pops the cursor rather than opening the kernel's parent.
- **The stored name is the one the host can prove**, read through the handle, not asked of the string; how each host folds names is in [[internals/name-identity|name-identity]].
- **Anchoring is not folding.** A logical consumer (`cd`, `within [dir: …]`, `absolute-path`, a display base) folds `.` and `..` explicitly; what reaches the disk is handed unfolded, so a path with `link/..` means what the kernel makes of it.
- **A listing makes a `Listed`, not a `Trace`**: what a listing saw of an entry, judged only as a name shown. Each entry's metadata and identity are read when it is yielded, so a removed entry is absent and a replaced one is judged as its new object. On Windows some entries may not be opened (`pagefile.sys` at a disk's root): `list-dir` shows these as the folder's enumeration described them (`DirEntry::shown_stat`); no judgement and no walk reads that description, which carries no identity.

## The judgment

**Possession is separate from evidence, and the handle's type says who vouched for it.** `Dir` is an open directory and `Located` an object named exactly; neither has `Clone`, and the operations that end an object's use take it by value. The walk returns them `Unjudged`; only a verdict from `GrantStack::judge` (or `ReadRegion::judge`, for a walk that judges many objects against one fold) stamps them `Reading` or `Writing`, so `walk(p)?.read()` does not compile ([[invariants/a-handle-is-used-only-as-far-as-it-was-judged|a-handle-is-used-only-as-far-as-it-was-judged]]).

The entry is `Shell::locate` (and `locate_for`, `locate_dir`, `locate_existing`, `locate_if_admitted`): walk, then `GrantStack::judge` on the transcript, then the handle. `cd` (`apply_chdir`) and `within [dir: …]` both locate their target directory for `Reading` before updating the logical cwd. These shell adapters live in `shell/runtime/state/checks.rs`; `authority::guard` returns diagnostic data and the adapter records a denial and raises its runtime error. Every write is a `locate`.

**One method per polarity decides whether a rule covers an access.**

- **`RealPath::contains`, an allowance**: the access's position lies at or within the rule's, component by component, names as stored. Position is transitive, which the `Table` meet needs; a directory removed and recreated under a grant keeps working.
- **`Excluded::matches`, an exclusion**: the same position reading under the collision key, *or* an identity of the rule (a step's, never the root's) appears on the access's trace and the rest of the rule's name continues the access's past it. The object is denied wherever it is reached from and whatever it is called. An identity's only effect is negative, so a reused one over-denies and never admits ([[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]]).

The two readings are two methods on two types, so an allowance cannot hold by identity: there is no code for it.

**A failed walk's diagnostic is judged before it is disclosed.**

- `failure_trace` supplies the one evidence: the transcript ending at the actual link where the budget was spent; otherwise `walk_failed`, which walks as far as the disk goes and pins the entry where the walk stopped without folding that entry away under a trailing `..`.
- `GrantStack::locate` judges it for the requested operation through `judge_failure` (exempting only direct discard spellings without `..`, via `LexicalPath::is_direct_discard`), so a denied absent name or traversal through a denied link reads as denied, just as a present object there would, and a caller with no shell is held to it too. Heads judge it for running through `check_exec_name`.
- A walk that succeeds from such a spelling is admitted if it ends at the device's own position (`judge_named`): a probe of `/dev/null` passes under every grant, and a link to it is judged as any link.
- A module names one regular file, a plugin included (`read_regular`: a FIFO's open would wait for a writer, deaf to a stop); its `locate` judges that path before disclosing its kind or reading it.
- Admission authorizes disclosure only, preserving the walk's error; it permits no operation through an unresolved name.

**Rules the walk's callers must keep:**

- **A refusal names the spelling, never the target.** Refusal messages and denial records name the request's `LexicalPath::shown()`, not `Trace::real()`: resolving a link in a read-withheld directory must not reveal its target. Pinned by `a_refused_link_does_not_disclose_its_target_in_errors_or_audit` (`core/tests/integration/api/paths.rs`).
- **A leaf absent at the walk is created exclusively.** What was judged was an absence; a file that has appeared since was not judged, so the write fails with `AlreadyExists` rather than truncating it. A staged `>` alone replaces such a file: it is renamed over the name when its body has ended, whatever is there by then, since `>` is no lock and concurrent writers race (SPEC §9.6). Pinned by `a_leaf_absent_at_the_walk_is_created_exclusively` (`core/src/path/handle/tests/unix.rs`).
- **A DOS device name is refused** before any region is consulted (`check_device_name`); a write onto a pinned launcher binary is refused before the stack is folded ([[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]]).

## Use through the handle

**What was judged is what is touched.**

- A `Located` opens, stats, stages and renames relative to its directory handle; a `Dir` lists and descends from its own. A data handle on a present leaf is derived from the held one, not re-opened by name, where the host can (`/proc/self/fd/N` on Linux, an empty-name `NtCreateFile` on Windows); macOS opens the leaf by name inside the directory handle and verifies it against the held identity before any byte moves.
- **A write is staged beside the leaf and renamed over it under the held directory.** A present leaf is staged over only if `may_write` admits it: `>` writes the file, staging only makes the write atomic, and the rename alone would ask the directory. On Unix the new file is made owner-only and given the group, owner and mode of the old one, read from the held object, before a byte is written (`copy_permissions`); on Windows it belongs to its writer and inherits its folder's ACL. Where the user may not give it that owner, `>` and the edit tools are refused, and the error names it and points to `>~`, which writes in place. Where only the group is refused they go on, and the mode is narrowed so that no one gains by the change of group (`mode_for_another_group`); a group that a user namespace has no name for counts as refused, since `stat` shows them all as one (`UNNAMED_GROUP`). On Linux the access ACL is copied after the owner and before the mode (`copy_acl`), because the group bits of a file with an ACL are the ACL's mask, not the group's rights; one that the folder handed down is removed. Where the ACL cannot be copied, or the group is not kept, only the owner's bits are. On macOS ACLs are lost, and the folder's are inherited. The after-image is read from the staging handle: what ral wrote, never what landed.
- **A name ral invents** (`temp-dir`, `temp-file`) is an absent child of a write-judged directory, judged as that leaf and created exclusively. `with-temp-*` acquires and releases in the same dynamic context.
- **ral enumerates trees itself** (`path/tree.rs`): it lists with `Dir::read_dir` and judges every directory it enters and every file it reads for its own guidance against one `ReadRegion`. `Shell::admitted_walk` judges the root as `locate_existing` does, so a denied root refuses even where absent, but takes a failed walk for absence only where nothing, or a non-directory, is there. `AdmittedWalk::next` yields each entry as a `Result`: an entry beneath the root that it could not read is an error item naming it as the caller spelled it, and the walk continues; a root it could not read is an error; an entry removed after its listing is skipped; cancellation is a non-catchable stop. `glob` fails on an error item; exarch's searches report it on stderr and skip it.
- **A program** is judged as a `Located` and started by its real name ([[internals/exec-judgment|exec-judgment]]).

## Resolving a layer

**A layer is resolved where it is decoded; the fold of a stack is a pure function of its layers** ([[design/capability-freeze|capability-freeze]]).

- `Grant::resolve` walks each `GrantSpelling`. An allowance keeps the position its walk reached (`Extent`). For an exclusion, `walk_excluded` records `ExclusionEvidence` for the named object. If it is a symlink, the walk reads the target from the open link and records separate evidence for the target walk. Later retargeting changes neither record.
- A bare `` `name `` exec key is resolved on the `PATH` of the decoding environment; a name not found keeps its veto. The walk that found the program is the one that the rule keeps (`Walked::program`), so no second one can fail or reach another file.
- A walk that fails for any reason other than an absent tail refuses the layer, naming the spelling. An allowance's walk may end at a folder closed to the user too; an exclusion's may not (`OnMissing::Seen`), since a link in that folder would be denied without its target.
- A stack crosses a process boundary as traces; at a child read the receiver calls `GrantStack::rehold`, which walks each exclusion again at its position and holds it where the object there is the one recorded; otherwise its position and old identities still refuse, but stand unheld. Nothing is refused by reholding ([[internals/holding-a-deny|holding-a-deny]]).

## What stays by name

**ral judges each object as it stood when the walk entered it.** A directory already entered and then renamed by another process is judged at its old position; the kernel judges current ancestry. The residuals:

- **The rename names its source on Unix**: a process that may write the directory can swap the staged sibling in the instant between sync and rename. On Windows the rename is by the staging handle.
- **A file moved or hard-linked out of a denied directory** by a process that may write it is a new name, judged on its own. A secret that must follow its moves is denied by its own name.
- **Identity is imperfect on some volumes.** FUSE, NFS, overlayfs without `xino` and FAT can reuse or fail to keep ids; an exclusion there can over-deny and position still holds. No volume refuses an exclusion.
- **A held directory keeps its ancestry open**, so a tree walk holds one handle per directory above where it stands, and a deep or looping set of absolute links can exhaust descriptors; a link the walk cannot follow is reported as not entered, never shown as a plain link with its subtree dropped.
- **Probes by name** (`may_write`, git's session-start reading of `.git`) answer by name and grant nothing.

The platform-specific residuals, the macOS special-file opens among them, are declared in [[design/sandbox-limits|sandbox-limits]]. See `docs/SPEC.md` §12.2–12.4.
