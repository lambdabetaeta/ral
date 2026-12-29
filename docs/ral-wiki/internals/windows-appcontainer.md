---
verified_at_commit: b75811581
verified_at_date: 2026-12-29
anchors: [confine, Policy, hold, Held, PathSandbox, ConfinedJob]
---

# The Windows sandbox

**On Windows each confined program runs under a security environment made from a list of paths, while ral holds the listed places where they are.** Nothing is written to any file, and there is no trampoline: the parent's own `CreateProcessW` carries the environment. Why it is this way is [[decisions/261229_windows-holds-paths-ral-holds-folders|windows-holds-paths-ral-holds-folders]]'s.

## One launch

`confine` (`core/src/authority/sandbox/windows/confine.rs`) takes three steps, in this order:

1. **Hold.** `hold` finds every given place and every place where something denied lies, and opens what must not move.
2. **List.** `Policy` turns what was found into the list ([[invariants/a-listed-path-says-what-ral-says-there|a-listed-path-says-what-ral-says-there]]).
3. **Put in force.** `PathSandbox` (`core/src/process/launch/windows/sandbox.rs`) hands the list to `CreateProcessSecurityEnvironment` and keeps the handles; the launch creates the program in it, and before it runs asks its token whether it is in a sandbox at all; if not, ral ends it and refuses.

The program gets a job of its own (`ConfinedJob`). When it ends, whatever it left running is ended, then the handles are let go, then the end is reported ([[invariants/held-folders-outlive-the-job|held-folders-outlive-the-job]]).

## The list

- **Three words**, writable, readable and denied, at every given place, every denied one and the program's image. Windows obeys the longest listed path that covers a name.
- **Paths are written `\\?\`**, without which Windows drops one of over 260 characters.
- **What the list does not name** is closed, but as far as a file's own rights admit every sandbox: Windows' own, installed programs', and what somebody opened to Store apps. A denial closes those too. A grant that leaves the files unrestricted names no place, so its programs rest on those rights.
- **A drive's root given to write** opens itself alone, by Windows' own rule, so `tops` names the folders at its top besides.
- **The network** is open or shut as a whole, and the clipboard cannot be read.

## What is held

*Held* is an open handle that does not share deletion, taken through ral's own walk, which follows no link and keeps every folder above open too.

- Every given place, folder or single file.
- Wherever something denied lies in a given place, readable or writable, the folder that holds it, and a denied folder itself.

A given place that is not there is left out.

## A denied name

- **A missing folder:** Windows refuses a list that denies a path whose folder is missing, so the first missing name on the way is denied instead, and no program can make it. New files beside a denied one can be made.
- **A link** is denied with what it leads to at the launch; a **short (8.3) name** with the long one.
- **A file is denied by all its hard links**, which Windows lists; a denied folder's files are walked for them. A link that vanishes while they are read refuses the launch. A file denied for writing alone is not asked where no writable place meets it.

## Refusals

A launch is refused, naming the place or the reason, for: a place on a network share, a removable drive, a volume without a letter, or a drive made by `subst`; a place that is now a link or junction; a place that another program is moving; a denial of the program's own image; a grant of every path; and a Windows without the call (before Windows 11 24H2 with the updates of August 2026, and every Windows Server).

See also [[internals/confined-launch|confined-launch]], [[internals/capability-enforcement|capability-enforcement]], [[design/sandbox-limits|sandbox-limits]], [[map/core/sandbox|sandbox]].
