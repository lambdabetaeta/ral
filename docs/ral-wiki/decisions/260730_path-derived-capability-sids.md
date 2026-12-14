---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [fs_capability_name, ensure_frozen_grant, ensure_unreachable, GrantKind, FrozenPin, confine, carve, refuse_deny_meeting_grant]
---

# Windows fs grants are path-derived capability SIDs

**A Windows fs grant is a capability SID derived from (path, kind) and stamped once; since a capability cannot be denied, an exclusion inside a grant is carved out of it.**

## Context

A sandboxed Windows child is an AppContainer process whose fs reach is the set of capability SIDs its token carries, each matched against an ACE stamped on a granted folder.

- **The stamp is the expensive part.** An inheritable ACE written on a directory is propagated into every existing descendant before the call returns, because NTFS access checks consult only each file's own descriptor. On a build tree that is tens of seconds to minutes. Keying the SID to the AppContainer makes the stamp set a function of the container, so every new projection in every session pays it again, and pays again to restore.
- **A path's ACE says what the path admits; a container's identity says which authority a process holds.** Fusing them makes the first quantity per-container, and therefore repeated.
- **A capability cannot be denied.** The access check's AppContainer pass matches an *allow* ACE against the token's package and capability SIDs, but a *deny* ACE only against its ordinary groups (and, in the restricted pass, its restricting SIDs). A deny ACE naming a capability is inert, so no ACE can take back what a capability's allow admits.

## Decision

Derive the SID from the path, let the token select, and treat an exclusion as the absence of a grant.

- **Name.** A grant maps to `ral.fs.<kind>.<128 bits of SHA-256 of the canonical path>` with kind `rw`, `ro` or `ls`, and a capability SID is derived from that name. Any session on the host computes the same SID for the same path, with no registry. The path is hashed as spelled, not case-folded: canonicalisation already gives one spelling per object, and folding would merge two distinct names in a case-sensitive NTFS directory.
- **Stamp once, never revert.** The ACE is stamped and left. That is safe because a capability SID is evaluated only in the AppContainer pass, whose result intersects the ordinary user pass: an ACE no live token names is inert and cannot widen anyone's reach past the user's own.
- **Two witnesses gate a skip.** A completion store (`stamps.json`) records finished propagations, and a probe of the root's own DACL confirms the tree is still the one stamped. The store entry is removed before each apply and recorded after it, so a crash mid-propagation leaves none and the next grant re-stamps while the child fails closed.
- **The token is the projection.** A launch's reach is exactly the capabilities minted into its token, derived afresh at each launch from that launch's grants: the program image and the carving of the tree as it stands included. A narrowed grant spawns under a token lacking the wider paths' capabilities. The projection key picks only the AppContainer profile, which supplies the deny-by-default token and the named-object namespace.
- **A read-write directory also takes the `Low` mandatory label,** container-inherit only. The mandatory check runs before the AppContainer pass and refuses a `Low` child's *create* in an unlabeled directory whatever the DACL grants. Inheriting the label to files would cap every host-built executable beneath the tree at `Low`. The label has its own witness, asked before the ACE's, so neither mutation vouches for the other.
- **An exclusion stamps nothing.** An allowance holding an exclusion is replaced by grants on its existing entries less the excluded ones, each directory on the way granted only its listing (`ls`); an exclusion on or around an allowance, the image included, is refused; and every launch proves with the access check that the token reaches nothing beneath any exclusion. The mechanism is [[internals/windows-appcontainer|windows-appcontainer]]; the exclusion is judged at the position its walk followed alone, since carving never grants a link entry.

## Rejected

- **Container-keyed stamps:** the per-projection, per-session propagation above.
- **A deny ACE per exclusion (`ral.fs.deny.*`):** inert, as the Context states.
- **A restricted token carrying one restricting SID per exclusion,** whose deny ACE the restricted pass does honour. Unmeasured: whether a `LowBox` token can be built on a restricted one and still launch through `SECURITY_CAPABILITIES`.
- **Tracking moves with the USN journal:** journal wrap and crash-resume make it a durable state machine larger than the drift it closes.
- **An ACE-free confinement** would avoid mutating user files at all. It is not built; this design forecloses nothing about it.

## Consequences

- **Cost.** With the store and the root probe agreeing, `confine` is one lookup and one probe, in any session, for any projection; the walk is paid once per (path, kind) for the life of the host, and teardown reverts nothing. A hot root carries at most three capability ACEs, one per kind. Drift repair is O(N) and is not run per session.
- **Permanent mutation of user files** is the design, bought by the intersection semantics above. The label is a second permanent mutation: it lowers only the floor a write must clear and grants no DACL principal anything.
- **A deny holds only where no grant reaches.** In a carved directory nothing can be created or renamed into place and the entries' names are visible ([[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]]). A name made there during the launch, the excluded one included, inherits nothing granted and stays dark.
- **Authority is object-sticky; grants are path-based.** Windows never re-inherits on a same-volume rename. A file moved into a granted tree keeps its descriptor and stays dark (fail closed). A file moved out of a read-write tree, or hard-linked across differently granted prefixes, keeps that tree's capability (fail open). No tooling reconciles either. A session-scoped stamp would bound the fail-open drift to one session; persistence makes it outlast the session, and that is the trade accepted. The session memo is keyed by capability name, so a replaced object fails closed.
- **The ledger is boot's one untrusted input.** It lives in the user's state directory, and boot deletes every AppContainer profile name a dead session's ledger lists without validating it, so a confined child that can write the ledger can have the next boot delete the user's profiles. Unresolved; the candidate removes the ledger, naming each profile by its creator's pid and creation time so that boot deletes only names whose creator is dead.

## Where

- `fs_capability_name`, `ensure_frozen_grant`, `GrantKind`, `FrozenPin` (`core/src/authority/sandbox/windows/dacl/`): naming, stamping, witnesses, held-handle stamping.
- `confine`, `refuse_deny_meeting_grant`, `boot_recover` (`windows/session.rs`); `ensure_unreachable` (`windows/dacl/deny.rs`).
- `carve` (`core/src/authority/sandbox/carve.rs`).
- Tests: `a_deny_inside_a_grant_is_carved_out`, `an_xdg_config_style_grant_is_carved_and_launches`, `a_deny_apart_from_every_grant_launches_and_stays_dark`, `a_deny_the_token_reaches_anyway_is_refused` (`windows/session/tests.rs`); `carve/tests.rs`.

See also [[decisions/260702_windows-spawn-boundary|windows-spawn-boundary]], [[design/two-enforcers|two-enforcers]].
