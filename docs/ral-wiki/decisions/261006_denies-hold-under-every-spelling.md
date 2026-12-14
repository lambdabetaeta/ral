---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [collision_fold, starts_with_collision, Excluded::matches, RealPath::contains, command_name_key]
---

# Denies hold under every spelling

**An exclusion is judged under the coarsest identity any filesystem gives a
name, an allowance under the name as stored, so each polarity errs towards
refusal.**

## Context

A name has one spelling only where the filesystem folds nothing. Whether a
volume folds is the volume's property, not the OS's: synod's Linux guest reads
APFS and NTFS shares, ext4 and f2fs fold per directory, and APFS has a
case-sensitive variant. So the fold can be neither a `cfg` nor a question put
to the filesystem.

An exclusion that compares bytes loses to the very access it exists to stop.
On case-insensitive APFS, a deny on an absent `` `cwd .env `` is bypassed by
`echo key > .ENV`: the leaf is absent, so it keeps the spelling written, the
bytes differ, and the write creates the object `.env` names. Once the object
exists every later access is refused; the hole is exactly the create. Unicode
normalisation forms and non-ASCII case are the same hole. The per-filesystem
facts are in [[internals/name-identity|name-identity]].

## Decision

- **An exclusion holds under the collision key**, compared per path component so
  no fold crosses a separator. The key is compatibility caseless matching
  (Unicode D147) of the uppercase image of the compatibility decomposition, one
  Unicode version for every step. A name that is not UTF-8 is its own key.
- **An allowance holds the name as stored.** A grant on `Work` admits `Work`,
  never `work`, because on a case-sensitive volume they are two objects.
- **Each polarity takes the identity whose error is a refusal.** A fold merges
  names: merging an exclusion's names withdraws authority, merging an
  allowance's grants it. An exclusion that under-merges lets a spelling
  through; one that over-merges refuses a distinct sibling nobody meant. An
  allowance that folded would over-grant on every case-sensitive volume.
- **The key is at least as coarse as every identity in play**, so a volume that
  is finer over-merges, which fails closed. It is exact on ASCII (its lowercase)
  and stable across Unicode versions.
- **The type picks the reading.** An allowance is asked `RealPath::contains`
  and an exclusion `Excluded::matches`; a caller never chooses an identity
  ([[invariants/grants-judge-objects|grants-judge-objects]]).
- **Exec follows the same split.** An exclusion of a directory or file holds
  folded; an allowance holds as stored; a veto on a bare name holds under
  `command_name_key`, the host's name for it under the collision key. One grant
  key compiles to a folding exact exclusion and a veto, and Seatbelt's veto
  folds, so a stored veto would refuse a macOS child `/x/BASH` that the guard
  admits.
- **Composition keeps the split.** Exclusions join and allowances meet by
  stored name, and a meet writes an exclusion only where a layer wrote one
  ([[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]]).
- **A Windows 8.3 alias is named, not folded.** A short spelling is a name for
  the object, not a fold, so no key closes it: the walk reads the stored name
  from the handle it just opened, and an exclusion meets the object under its
  short spelling.
- **The refusal says why.** When an exclusion holds an access only under
  another spelling, the denial says so: `/w/.ENV is excluded by /w/.env after
  case or Unicode folding; a deny holds under every spelling`.

The rule as a checkable statement is
[[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]].

## Rejected

- **Fold only on macOS and Windows (`cfg`).** Case-insensitivity belongs to the
  volume, and a `cfg` gives one grant three meanings.
- **Ask the filesystem** (`pathconf` on the nearest existing ancestor,
  `FileCaseSensitiveInformation` on Windows). It makes containment depend on the
  disk at check time, where the algebra is a pure function of two policies. An
  absent tail inherits nothing knowable: the flag is per directory on Windows
  and ext4 and is set on an empty directory, so a same-uid writer can create the
  tail with the other flag after the query. Linux has no query for virtiofs or
  9p. All it buys back is the over-deny of distinct siblings on a
  case-sensitive volume.
- **Fold allowances too.** The over-grant above.
- **Store the key in the real path.** The real path is rendered into bwrap
  destinations, Seatbelt rules and Windows capability SIDs, and on a
  case-sensitive volume a folded spelling names a different object. A
  comparison key belongs in the comparison, not in the name.
- **Refuse an exclusion of an absent path.** It breaks the documented
  `` `cwd .env `` exclusion.
- **Mask every colliding sibling** on Linux and Windows so the kernel matches
  the guard's over-deny. It enumerates directories, races, and builds machinery
  to enforce an over-approximation.
- **NFKC_Casefold.** It misses ı≡I, which ZFS merges, and deletes
  default-ignorable code points that no filesystem in play ignores.
- **`to_lowercase(to_uppercase(·))`.** It misses ß≡ẞ, which APFS merges.
- **Leave exec exclusions stored.** One grant would mean two things, and on
  macOS the kernel folds exec exclusions anyway.

## Consequences

- **Over-deny in the guard is accepted.** On a case-sensitive volume an
  exclusion of `Secrets` also refuses the distinct `secrets`, and on every
  volume but a compatibility-normalised ZFS one an exclusion of `secrets` also
  refuses the distinct fullwidth `ｓｅｃｒｅｔｓ`. That is an over-approximation
  in the guard, not a weakness in either enforcer.
- **An exclusion of an absent name reaches no Linux kernel**, a mount needing
  an object; there the guard alone holds it
  ([[internals/holding-a-deny|holding-a-deny]]).
- **An exclusion also matches the object its walk held**, under any name, which
  no spelling rule can say ([[decisions/261021_one-path|one-path]]).

## Where

- `core/src/path/identity.rs`: the collision key (`collision_fold`,
  `starts_with_collision`), `Excluded::matches`
  (position stored, then folded, then by held identity), `RealPath::contains`,
  `command_name_key`.
- `core/src/fact/error/denial.rs`: the refusal's wording.
- `core/src/path/handle/windows.rs`: the stored name read from the handle.
