---
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [confine, fs_capability_name, ensure_frozen_grant, FrozenPin, carve, refuse_deny_meeting_grant, ensure_unreachable, ContainerAccess, GrantKind]
---

# The Windows AppContainer

**On Windows a confined child runs under a per-launch AppContainer token whose fs grants are capability SIDs derived from (path, kind), stamped once on held handles, with exclusions carved out of the grants they sit inside.** There is no trampoline: the parent's own `CreateProcessW` carries the token, so nothing the child runs precedes its confinement. The reasons for path-keyed SIDs are [[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]]'s; this page is how a launch is confined.

## One launch

`Connected::spawn` runs `session::confine` (`core/src/authority/sandbox/windows/session.rs`), which mints a `SecurityCapabilitiesAttr`: a profile SID plus exactly this launch's capability SIDs. The launch carries it as a `ContainerToken` and hands its `SECURITY_CAPABILITIES` to `CreateProcessW`. Building a `ProgramLaunch::Contained` only describes the token (the projection and the image); every spawn mints again, so no launch holds a token apart from its confinement. A stop is seen before each stamp and between the directories of each proof; a stamp's own Win32 propagation runs to its end. Handle inheritance is [[invariants/a-child-inherits-only-named-handles|a-child-inherits-only-named-handles]]'s.

- **The profile** is per fs projection and supplies a deny-by-default token and a private named-object namespace; it decides no capability.
- **The network** is the `internetClient` and `privateNetworkClientServer` capabilities, minted unless the network is denied; an AppContainer with neither cannot open a socket.
- **Unrestricted fs** asks for no capability but the image's and rests on the ambient `ALL APPLICATION PACKAGES` grants.

## From a grant to a capability

- **Derivation.** `fs_capability_name` hashes the canonical path as spelled and `DeriveCapabilitySidsFromName` turns `ral.fs.<kind>.<hash>` into a SID, with kind `rw`, `ro` or `ls` (`GrantKind`). Any session computes the same SID for the same (path, kind).
- **Allowances.** Read, write and exec allowances render at their resolved positions. The program image is granted read and execute to this launch alone, and a bundled tool's image is `ral.exe` itself, granted the same way.
- **Stamping on a held handle.** `FrozenPin` walks the position root first, each component opened relative to its parent's handle without following; only a name surrogate (symlink, junction, mount point) refuses the launch, naming the path and the link on it, and a cloud placeholder passes. The leaf is reopened from that walk's handle with no name lookup, including for a directory, and a share or a position that is not Unicode is refused. The ACE (`ensure_frozen_grant`) and, for a read-write directory, the `Low` mandatory label go through that handle, so the object checked is the object stamped.
- **The check precedes every shortcut.** A path not on disk, the two witnesses of an earlier stamp (the store and the object's own DACL) and the ambient-access probe all spare a stamp, but `pin_all` pins every resolved allowance first, so a path stamped earlier and since replaced by a junction refuses this launch. The witnesses are read at every launch, so a folder made anew at a granted path is stamped by the next one.
- **No list, no stamp.** An object with no permission list (a NULL or absent DACL, which admits everyone) is refused before anything is written, since a list merged from nothing would hold the capability's entry alone. Only the granted object is looked at: Windows gives an object beneath it that has no list one of the inherited entry alone, which shuts everyone else out.
- **A token names its own launch.** Capabilities are derived afresh at each launch, so nothing one launch was granted reaches another under the same projection.

## An exclusion is carved out

An AppContainer cannot lose access beneath a grant: the access check ignores a deny ACE naming a capability. So no exclusion is stamped; it is withheld by what is not granted.

- **Carving.** `carve` replaces an allowance that has an exclusion strictly beneath it by grants on its entries as they exist at this launch, less the excluded ones, recursing down every entry that leads to an exclusion: `cfg` less `cfg/gh` is every entry of `cfg` but `gh`. Excluded names match under the deny reading of names, so every spelling a filesystem could merge is withheld.
- **A write denial is carved from the writable grant alone.** The written place that holds it is carved a second time for reading, under the outright exclusions only, so what is denied for writing is granted read-only.
- **The spine gets a listing.** Each directory on the way is granted `GrantKind::List`: read rights on the directory object alone, by an ACE nothing inherits, so the child can enter and list it and reaches nothing through it. A name made there after carving, the excluded one included, inherits nothing granted and stays dark. That the spine carries no `DELETE` is the Windows half of [[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]]; its price is that nothing can be created in a carved directory.
- **Links are never granted or followed** among the entries, and each listed entry is stamped on the handle it was examined by, so a link put at its name later gets nothing. A non-directory entry with an exclusion beneath it is withheld. An absent directory on the way is not granted. The exclusion is judged at its followed position alone.
- **What carving cannot answer is refused** before anything is minted: an exclusion on or around an allowance, the program image included (`refuse_deny_meeting_grant`), and an allowance of every path, which would stamp one drive whole.

## Proof, every launch

After the capabilities are settled, `ensure_unreachable` asks the access check itself. `ContainerAccess` is an AuthZ context built from ral's own token, set to the child's package SID and exactly its capability SIDs (`AuthzSetAppContainerInformation`); for each exclusion on disk, `AuthzAccessCheck` for `MAXIMUM_ALLOWED` runs on the exclusion and every object beneath it. An outright exclusion admits no right, a write denial no right that changes anything. A write denial that overlaps no written place is not walked: no capability of the token writes there, so only an object whose own rights let this token write is written (those granted to every sandbox, or those of a written place that it was linked or moved out of), and the launch goes on. exarch's denial of the state folders would otherwise cost each command a read of every log's rights.

- **It catches what carving cannot:** an `ALL APPLICATION PACKAGES` grant, an explicit ACE on a descendant, or a hard link carrying a granted file's ACE to a name inside the exclusion. Any right granted refuses the launch and names the object.
- **Objects are held, not listed.** Each is held in its parent and classified by what the hold acquired, so a directory found where a file was listed is descended; reparse points are checked as themselves and not followed. Where ral cannot reopen an object for `READ_CONTROL` or list a directory, nothing is proven and the launch is refused.
- **The context keeps ral's integrity level** where the child runs at `Low`; the mandatory check only removes access, so the context is granted at least what the child is.
- **An exclusion not on disk passes.** If made during the run it inherits from a parent no grant reaches; an ambient grant on that parent is the residual.
- **Never memoised:** a proof passed once says nothing of the tree now.

## Residual

An ACE lives on the NTFS object while a grant names a path, and Windows does not re-inherit on a same-volume rename, so path rules and object stamps agree only while the tree stays still ([[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]]; [[design/sandbox-limits|sandbox-limits]]).

See also [[internals/confined-launch|confined-launch]], [[internals/capability-enforcement|capability-enforcement]], [[map/core/sandbox|sandbox]].
