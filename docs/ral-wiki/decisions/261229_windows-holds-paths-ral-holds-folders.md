---
status: active
verified_at_commit: b75811581
verified_at_date: 2026-12-29
anchors: [confine, Policy, hold, Held, PathSandbox, ConfinedJob]
---

# Windows holds paths, ral holds folders

**On Windows each confined launch hands `CreateProcessSecurityEnvironment` a list of paths, and ral holds the listed places where they are until the last program of the launch has ended.**

## Context

- A sandbox built from permission entries writes them on the person's own files, and they stay there. An access list cannot take back beneath a grant what the grant gives, so a deny inside one has to be cut out of it, and nothing new can then be made in the folders on the way.
- Windows 11 has a sandbox by path, which writes nothing to any file. It obeys the longest listed path that covers a name, and it judges by name at each access: a folder renamed above a denied file carries the file out of the denial, a folder moved to a listed name is opened there, and a listed place that is a link when Windows takes the list is followed.

## Decision

- **The list is ral's rules, asked at each place** ([[invariants/a-listed-path-says-what-ral-says-there|a-listed-path-says-what-ral-says-there]]).
- **ral holds what the names mean** by open handles that do not share deletion, and ends the program's job before it lets go ([[invariants/held-folders-outlive-the-job|held-folders-outlive-the-job]]).
- **An older Windows is refused**, Windows Server with it. There is no second sandbox to fall back on.

## Rejected

- **Permission entries on the person's files** (capability identifiers stamped on folders, exclusions carved out): permanent changes to files that are not ral's, proportional to the size of the tree, and a deny that stops new files beside it.
- **Granting by name the folders above a denial**, to stop their renaming: it does not stop it. Granting them their listing alone does, and then nothing can be made in them.
- **ral opening every folder above the project for listing**, or the project's parent alone, so that git on a Dev Drive works, and with all of them `cargo new`: listing reaches all the way down, so the agent would see every name there.
- **Refusing a launch where a denied file has a second hard link:** one stray link would stop all work in a folder. Every name is denied instead.

## Consequences

- A held folder cannot be renamed or deleted by anybody while a command runs.
- Permission entries that the earlier sandbox wrote stay on files; nothing takes them back.
- There is no proof at each launch that nothing denied is in reach: a closed component of Windows is trusted, and tests on Windows 11 try to break out of it.
- What this cannot hold is listed in [[design/sandbox-limits|sandbox-limits]].

## Where

- `core/src/authority/sandbox/windows/confine.rs`: `confine`.
- `windows/policy.rs`: `Policy`; `windows/hold.rs`: `hold`, `Held`.
- `core/src/process/launch/windows/sandbox.rs`: `PathSandbox`, `Pin`; `core/src/process/group/windows.rs`: `ConfinedJob`.

See also [[internals/windows-appcontainer|windows-appcontainer]].
