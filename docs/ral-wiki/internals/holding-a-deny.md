---
verified_at_commit: 3af2c028a
verified_at_date: 2026-12-29
anchors: [pinned_dirs, DenyMask::of, Binds::open, Binds::names, Layer, MountPlan::of, Excluded::positions, standing, denied_at, ExclusionEvidence::rehold, Trace::held, build_profile, carve]
---

# Holding a deny

**A deny must survive the filesystem moving around it: every enforcer pins the deny's ancestors within a write prefix, and on Linux a deny of a name absent at render is held by ral's guard alone.** A kernel enforcer places a deny at names, but a confined child can rename a directory above the denied object and carry its bytes to a name nothing covers. This is the deny half of [[internals/capability-enforcement|capability-enforcement]].

## The threat is an ancestor

**The denied entry is safe; its parent is not.** Writing, unlinking or hard-linking the entry is refused, but an ancestor lies outside the deny and inside the write prefix's allowance.

- **`pinned_dirs`** names every proper ancestor within a write prefix, the prefix's root included, of every position a deny holds: its name's, its link target's, and, where the grant holds the object, where that object is now (`Excluded::positions`). Each is rendered under every spelling the kernel may present.
- **`ExclusionEvidence::rehold` reacquires the held spine infallibly.** Over a socket or from `FreshSession`, an `ExclusionEvidence` arrives unheld, carrying its `Trace` (`root`, `steps` with `ObjectId`s, and any missing `tail`). On Unix, when no live descriptor already matches `trace.last_id()`, `ExclusionEvidence::rehold` walks `Trace::held()` — the path of the deepest directory or leaf the original walk held (`root` plus `steps`, omitting `tail`) — with `Mode::NoFollow`, `OnMissing::Stop` and `Links::Refuse`, keeping the descriptor only if the walk reaches `trace.held()` with `leaf_id() == Some(trace.last_id())`. Thus an absent-at-birth exclusion (`/work/d/.env`) reacquires `d`'s directory fd even after `.env` is created, a spliced ancestor symlink cannot spoof position identity, and an atomically replaced excluded leaf (such as an updated `credentials.json` or rebuilt binary) stays unheld without failing boot or replacement.
- **A pin protects the directory's entry in its parent**; the directory's own entries stay changeable. The cost: a grant that writes a repo and denies `.git/config` also refuses `mv .git .git.bak`.
- **A Linux mask alone does not suffice.** A mount follows its dentry, so a rename carries the mask along within one mount namespace; but every launch renders its masks afresh at the deny's name, so the next launch, and ral's own reads under a later grant, would find nothing there and mask nothing. The pin also closes a race: a concurrent command cannot swap a mountpoint for a symlink between planning and mount.

The rule is [[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]].

## How each platform pins the spine

- **macOS** emits `(deny file-write-unlink (literal "<dir>"))` per pinned directory, after the write prefix's allow, since Seatbelt's last match wins; `literal`, not `subpath`, leaves the entries changeable ([[internals/seatbelt-profile|seatbelt-profile]]).
- **Linux** binds each pinned directory, writable, onto its own name (`Layer::Spine`). A mountpoint cannot be renamed or removed (`EBUSY`), at every name a bind shows it; its entries stay writable.
  - **Order.** The spine follows the shown binds and precedes `/proc`, `/dev` and every mask: a bind shows the host's tree, which holds none of the sandbox's mounts, so a pin of `p` laid after the mask at `p/secret` would show the secret. A parent is pinned before its children.
  - **An absent pinned name gets no bind** ([[invariants/a-sandbox-never-creates-a-host-name|a-sandbox-never-creates-a-host-name]]); one that now resolves through a link refuses the launch, since bound it would show the link's target on the spine.
  - **Landlock sees nothing new:** a self-bind adds no inode to a path walk, so `MountPlan::roots` leaves the pins out.
- **Windows** grants each directory on the way to an exclusion only its listing, with no `DELETE`, so no confined program renames or removes it; nothing can be created in it either ([[internals/windows-appcontainer|windows-appcontainer]]).
- **ral's own `mv`, `rm` and `rmdir`** are bundled tools, confined like any program, so the kernel's pins bind them. The guard leaves ancestor pinning to the kernel ([[decisions/261021_one-path|one-path]]): under a grant ral renames only a staged file over a redirect's target and removes only what it made.

Exclusions are placed at resolved real paths and judge names, so a denied object renamed or hard-linked under an allowed directory is hidden from ral's readers by identity yet visible to a spawned program: a declared limit ([[design/sandbox-limits|sandbox-limits]], [[design/two-enforcers|two-enforcers]]).

## A denial of writing alone

A write denial leaves the object shown and readable, so each backend takes writing only. Its ancestors are pinned as any deny's are, and it has the limits of any deny: on Linux a name absent at launch, and everywhere a second hard link that stood outside it before.

- **Linux** lays a read-only bind over it (`Layer::Unwritable`) instead of a mask: a mount point, so it is neither renamed over nor removed, and no hard link leaves it. A link is skipped, its target being bound. Where an outright denial lies inside, its mask goes on afterwards. A read-only bind lets a socket be connected to; from Landlock ABI 9 the ruleset leaves the denied place out ([[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]), and below it a socket inside is as reachable as any that is shown.
- **macOS** denies `file-write*`, `file-link` and the three socket operations, and neither reading nor running.
- **Windows** carves it out of the writable grant and grants the written place read-only as well; `ensure_unreachable` then refuses only rights that change something. Where no written place overlaps the denial, nothing is carved and nothing walked ([[internals/windows-appcontainer|windows-appcontainer]]).
- **The guard and a guest** judge it as any exclusion of the write table.

## The Linux mask follows the kind of the name

**A Linux deny is a mount over the denied name, and the wrong mount kills the launch (`--tmpfs` over a regular file fails before bwrap runs anything), so `DenyMask::of` takes the kind read once at planning** ([[invariants/a-deny-is-read-once|a-deny-is-read-once]]).

- **A directory** takes `--perms 0000 --tmpfs`: the missing bits refuse the owner too. A command whose working directory lies at or beneath it is refused before bwrap runs.
- **A file or device node** takes `--ro-bind /dev/null`, bound without `MS_DEV`, so it cannot be opened.
- **A symlink** takes no mount; the deny is masked at its resolved target, which the projection carries beside the grant spelling.
- **An absent name** takes none (`LeftAbsent`); see below. A name that cannot be seen is not an absent one: `standing` tells them apart, and a closed folder that a program could open refuses the launch ([[invariants/a-deny-is-read-once|a-deny-is-read-once]]).
- **Masks go on after every bind**, at every name a bind shows the denied path (`Binds::names`). A deny that would hide `/proc`, through which bwrap execs the trampoline, is refused.

The directory mask's tmpfs belongs to the sandboxed uid, so a child that `chmod`s the bits back gets private scratch at that name, never the denied directory; a fixed mode needs a read-only bind of an empty source held for the whole run ([[design/sandbox-limits|sandbox-limits]]). A Linux mask refuses with `EACCES`, Seatbelt with `EPERM`: a cross-platform test asserts the bytes are unreachable, not the errno.

## A name that does not exist

**On Linux a deny of a name absent at render is held by ral's own guard alone.** The case is common: a grant that writes a repo and denies `.env`, on a checkout with no `.env`. macOS holds it in full, since Seatbelt's rules range over names. Windows holds it by carving: a name the host makes in a carved directory inherits nothing granted.

- **No mask exists for it:** every mount bwrap could lay needs a mountpoint, which for an absent name bwrap would create on the host.
- **The guard refuses** ral's own reads and creation of the name under every spelling ([[internals/path-judgment|path-judgment]]), before and after the host creates it. It cannot see a spawned program.
- **During that launch** the program can read a file the host creates at the name, even under a read-only grant; under a writable prefix it can create the name as a file, directory or symlink, and what it made stays on the host. Another process of the same launch, or anything outside the grant later, may trust that planted content.
- **A launch rendered after creation** masks the object as usual, and a planted directory hides its contents with it. A planted link is not the denied object: what it reaches is judged on its own (SPEC §29.2).
- **A mask is planned by kind and mounted by name**, so a host writer that changes the name's kind before the mount kills the launch, and one that creates an absent name in that window leaves it unmasked for that launch.

## Rejected

**No Linux mechanism refuses a child the creation of exactly one name without touching the host or refusing more.** A bwrap mount must first create its mountpoint on the host, and vanishes if the host removes the name. A tmpfs over the parent hides its other entries. An overlay over the write prefix diverts the child's writes to an upper layer, so the grant no longer writes the directory. Creating, masking and later removing the name writes the host. Landlock only allows, and its create rights cover every name in a directory. A seccomp filter sees a pointer, never the path; a user-notification supervisor reads it from memory another thread can change between check and use; fanotify permission events need privilege and none refuses a creation.

See also [[internals/linux-envelope|linux-envelope]], [[map/core/sandbox|sandbox]].
