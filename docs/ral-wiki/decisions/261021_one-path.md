---
status: active
amended_by: [decisions/261229_windows-holds-paths-ral-holds-folders]
verified_at_commit: b75811581
verified_at_date: 2026-12-29
anchors: [Trace, RealPath, ExclusionEvidence, Excluded, Dir, Located, walk, walk_excluded, Grant, Extent, GrantStack::judge, rehold]
---

# One path

**Every path ral judges is the path of an object its own walk opened, and every operation on it goes through that walk's handle.** A name is never authority: it is a way to find an object, resolved once, by the walk in `path/handle/resolve.rs`, through directory handles and never by the kernel's following. What the grant judges is the transcript of that walk; what is then read or written is the object it acquired. How a judgment runs is [[internals/path-judgment|path-judgment]].

## Context

A check that judges a leniently canonicalised string and then re-walks the original with `open(2)` runs two walks, and they differ wherever a symlink does something `realpath` cannot follow: a dangling link inside a writable directory canonicalises to itself, passes, and `>>` follows it to create a file outside the grant. A directory component swapped for a link between the two walks by a concurrent child is the same hole with a timer.

Every gap between two lookups of a name lets it change meaning: a canonicaliser and a walk, a judgment of a string and an open of the original, an enumeration that lists, stats and follows by name. Exclusions re-resolved at every check expose the rules to the same trick, and a policy holding its authored form beside its resolution lets the two disagree.

## Decision

- **The walk is the one resolver, and the step is its unit.** One primitive per
  host opens a child of a held handle and reports that child's stored name and
  identity, both read through the handle just opened. An intermediate component
  is opened as a search handle without following a link (`O_PATH` on Linux,
  `O_SEARCH` on Apple), the right to resolve names through it and nothing
  more, which is all a sandbox need grant an ancestor; a link met anywhere,
  leaf included, is read and spliced into the remaining name. A `Trace` (the root's
  identity, the steps, the missing tail) is the evidence; its `RealPath`, its
  identities and its leaf are projections of the steps, so the three hosts share
  one construction.
- **Four roles, four types.** A `Trace` is evidence; an `ExclusionEvidence` is an anchor (a
  trace plus a handle, only the trace as sent, re-held on arrival); `Dir`
  and `Located` are possession; a `Listed` is what a listing saw. The handle's
  type says who vouched (`Unjudged`, `Reading`, `Writing`,
  `Installing`), each stamped at one site, so `walk(p)?.read()` does not compile
  ([[invariants/a-handle-is-used-only-as-far-as-it-was-judged|a-handle-is-used-only-as-far-as-it-was-judged]]).
- **Two readings, one per polarity.** An allowance holds by position
  (`RealPath::contains`), which is transitive and survives a directory removed
  and recreated. An exclusion holds by position under `collision_key` *or* by
  identity (`Excluded::matches`): the object, wherever it is reached and
  whatever it is called, and its name under a renamed ancestor. Identity's only
  effect is negative, so a reused id over-denies and never admits. A
  transcript's identity is read once, and holding the handle does not keep it
  the object's alone: macOS revokes an event-only descriptor at an unmount,
  after which a remount may reuse the id, and a FAT id is a directory slot that
  a rename vacates for the next file. So no admission rests on two transcripts'
  identities being equal: git discovery checks a back-pointer by the positions
  two walks reached.
- **An exclusion reaches the object it was fixed to, not what is moved out of
  it.** A file renamed or hard-linked out of a denied folder by a process that
  may write that folder is a new name, judged on its own. A planted link is not
  the denied object, and what it reaches is judged on its own.
- **A layer is resolved where it is decoded and is its rules and nothing
  beside them.** Each spelling is walked once; an exclusion holds the object and,
  where it was a link, its target, both through the handles of that walk; a bare
  exec name is resolved on the decoding `PATH`. Nothing is resolved again. A
  stack crosses a process boundary as traces and the receiver re-holds by
  walking; a received stack is never refused.
- **Use goes through the handle.** A `Located` opens, stats, stages and
  publishes relative to its directory handle; a leaf absent at the walk is
  created exclusively; ral enumerates trees itself. A program is judged as a
  `Located` and started by its real name ([[invariants/a-launch-execs-the-path-it-judged|a-launch-execs-the-path-it-judged]]). A child walk from a held directory —
  a link followed by the tree walk, an ignore file located beneath it — splices
  `..` through the directories the walk opened above that directory, never
  through the names a caller descended by.
- **Anchoring is not folding.** A `LexicalPath` is absolute and anchored, with `.`, `..` and a trailing separator kept; only the logical consumers (`absolute-path`, a display base) fold, explicitly, with `LexicalPath::folded`. What reaches the disk is handed unfolded, so it means what the kernel makes of it.
- **The OS sandbox side consumes `RealPath` and `ExclusionEvidence`.** Linux and macOS
  render exclusions at recorded and verified current positions at launch;
  Landlock also judges enumerated entries by identity. Windows takes names, and
  ral holds the folders that give them their meaning
  ([[decisions/261229_windows-holds-paths-ral-holds-folders|windows-holds-paths-ral-holds-folders]]).
  The remaining limits are stated in [[design/sandbox-limits|sandbox-limits]].

## Rejected

- *Identity on both polarities (the meet).* The `Table` meet needs positive
  containment to be transitive, and "same object or same name" is not; a
  directory recreated under a grant would stop working, as the kernel enforcer
  also sees it.
- *Live exclusions.* Re-resolving at every check is two instants and a race
  between them.
- *Resolution-time handles for allowances.* They are positional, and the kernel
  sees the recreated directory.
- *Ancestor protection in the guard.* It is the kernel's, through `pinned_dirs`.
- *Exec through a descriptor.* An interpreter needs a name for `$0`, and Landlock
  rules only allow and cannot require the judged object.
- *Refusing a received stack.* Every atomic save of a denied file would refuse
  the next spawn.
- *A summary record instead of a transcript.* A path string and an aligned
  vector of identities are two observations stitched together, and the stitching
  comes apart under a move.
- *One type for evidence and anchor.* A judgment would accept an address where it
  needs evidence, and a consumer wanting evidence would keep possession for a
  pipeline.
- *A hierarchy of protocol types beside the runtime types.* The unheld state is sound, so a
  type parameter proving a stack was re-held guards no safety property; an `ExclusionEvidence`
  serialises as its trace and `GrantStack::rehold` at the two receive sites is
  the protocol.
- *Refusing exclusions on volumes that reuse ids.* It bricks a default profile
  on a host with a redirected home; over-denying is the cost, as for FUSE and NFS.

## Where

- **`core/src/path/handle/`**: `resolve.rs` (`walk`, `walk_excluded`), `trace.rs` (`Trace`, `RealPath`), `exclusion.rs` (`ExclusionEvidence`, `Excluded`), `object.rs` (`Dir`, `Located`, the markers).
- **`core/src/path/identity.rs`**: the two readings.
- **`core/src/authority/policy/{lattice,fs}.rs`**: `Layer`, `Extent`, `GrantStack::{judge, rehold}`.
- **`core/src/path/tree.rs`**: domain enumeration, with `core/src/shell/runtime/walk.rs` the live-shell adapter (`Shell::admitted_walk`).
- Tests: `core/src/path/handle/tests/`.
