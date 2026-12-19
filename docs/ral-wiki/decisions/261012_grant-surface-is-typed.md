---
status: active
amended_by: [decisions/261102_the-checked-ir-is-the-calculus]
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Grant, Grant::resolve, WrittenPath, PathBase, Selector, GrantResolver::walked, read_grant, decode_capability_map, Net, Gpu, EditorVerb, ShellVerb]
---

# The grant surface is typed data

**A grant is a record of tagged values, so a misspelling is a type error before the program runs and the decoder parses nothing out of a string.** The authority model underneath is typed (places, executables, a chain of network modes, verbs); the surface says so.

## Context

- **A policy spelled as strings is parsed at run time.** An exec entry of `'allow'`, `'deny'` or a list is one sum type spelled "string or list", so `'alow'` fails only when the grant is decoded. An exec record whose labels are command names and sigils is an open set no table can declare, so the checker cannot see inside it.
- **A place spelled with a prefix language** (`cwd:`, `~`, `xdg:NAME`, a trailing `/` for a directory) is parsed in a cascade at freeze time.
- **A string key hides its kind.** A directory written without its trailing slash decodes to a grant on a binary at that path, a file that cannot exist: it matches nothing and surfaces later as a bare denial with no hint that the slash was the cause.
- **A subcommand list is ambiguous and an argument filter is not a policy.** An empty list reads as `allow` at the surface and as deny-everything in the lattice; a first-argument filter ignores the remaining arguments and understands neither options nor command semantics.
- **A neutral value must not activate confinement.** `net: true` restricts nothing under meet, yet counting it as restrictive switches on resource limits, process braking and loader scrubbing.
- **An optional field is a variant's job, not a record's** ([[invariants/absence-is-a-variant|absence-is-a-variant]]). A record of verb booleans makes `false` a sticky veto under extension and an omitted field a default `false`.

## Decision

```ral
grant [
    exec: [
        allow: [`name git, `name rg, `absolute /bin/sh, `cwd tools/build, `dir `system],
        deny:  [`name bash, `dir `absolute /opt/homebrew],
    ],
    fs:   [read: [`cwd ., `xdg-data ., `absolute /usr/share], write: [`cwd build, `tempdir .], deny: [`cwd .git]],
    net:  `offline,
    editor: [`read],
    shell:  [`chdir],
] { … }
```

Omitted axes inherit; written axes restrict. The six axes are the fields of `Grant`.

- **Every place is tagged, and every anchor tag takes a subpath.** Lists are homogeneous and a tag has one payload type, so ``[`cwd, '/tmp']`` and ``[`cwd, `cwd build]`` cannot typecheck. That, not taste, forces `.` for the anchor itself and a tag on every path. A tag's payload is greedy, so `dir`'s payload is a tagged value written as is: `` `dir `cwd tools ``.
- **A `WrittenPath` is an anchor and a payload.** The anchors are `absolute`, `cwd`, `home`, `tempdir`, `scratch`, `gitdir` and one `xdg-*` per XDG base directory, so a misspelled kind is a type error.
- **A `Selector` is `Path | Toolchain(Toolchain)`** and lives only under `dir`: its expansion has no containment guard, so a write grant on one would plant programs where the user's own shell looks. Splitting the types also makes ``allow: [`path]`` a static error, where a shared type would accept a value the decoder always refuses ([[design/grant|grant]] §Selectors).
- **An exec target is `name`, a place, or `dir`.** Directory scope is spelled, never inferred from a trailing slash or a stat. A place is one executable; a directory place is refused with a hint to write `dir`.
- **Allow or deny, regardless of arguments.** `exec: [allow: []]` admits no executable; omitting `exec` inherits.
- **`fs` is three lists of places**: `read`, `write`, `deny`. `name`, `dir` and selectors are refused there.
- **Lists are sets, repeats are idempotent.** A target in both `allow` and `deny` is denied; a place may be both read and written. A rule refusing repeats would have to tell a written list from a computed one, which the decoder cannot.
- **Nested tables are records, as a profile is.** A map, `[:]` included, is refused statically; `[allow: []]` is the empty table.
- **`net` has one value, `` `offline ``, and `gpu` one, `` `withheld ``.** A grant only narrows, so `net: true` is not a spelling. A bare tag carries `()`, so `` `offline () `` is `` `offline ``.
- **`editor` and `shell` are verb lists** (`read | write | tui`, `chdir | detach`). A verb is permitted only where every layer that supplies the axis lists it; extension joins by union, so a base cannot withhold a verb against an extension ([[design/authority-tables|authority-tables]]).
- **No spelling widens.** Values restrict or are neutral.
- **The checker holds each written value to the vocabulary** and names the tags on offer; `Grant::decode` still judges the shape of every grant received as data, and the freeze every spelling, so one codec and one freeze serve the inline form, a profile, a wire grant and the `Grant` a host writes itself ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- **A key no table declares is an unknown key**, offered the nearest declared key, whatever it once meant.
- **Payload rules** are in SPEC §12.2: an `absolute` payload is classified on the raw string, a subpath is lexical, and `~` and `xdg:NAME` are refused under every tag ([[design/capability-freeze|capability-freeze]]). Each error names the right spelling.

## Rejected

- **A trailing slash or a stat as directory scope.** A string key that is a directory silently matches nothing. An explicit `dir:` sigil would spell the kind but keep the string prefix language; the typed `dir` target spells it with nothing to parse.
- **Subcommand lists and argument filters.** An empty list is ambiguous and a first-argument filter is not a command policy. A future argument policy needs its own design over the argument vector, with meet, extension and refusal messages defined first, and could govern direct ral launches only, since the OS enforcers cannot impose argv predicates on execs inside admitted children ([[invariants/exec-argv-is-words|exec-argv-is-words]]).
- **Bare strings as paths, and one type for selectors and places.**
- **Advice for a retired spelling** (a per-command policy, a `detach` key, a manifest's `capabilities`): each would keep a second surface alive in the checker and the parser.
- **Refusing repeats in a list.**
- **A verb record of optional booleans, and a verb veto that survives extension.**
- **Contextual record inference for nested tables, a second grant schema or profile checker, unifying a nested table against a record type** ([[design/records-and-maps|records-and-maps]]).
- **A hidden activation marker to keep neutral layers hardened**: activation reads what a layer denotes.
- **Reading the `absolute` payload after host folding**, which misclassifies `C:/../x`.

## Consequences

- A neutral policy launches with ambient behaviour: a layer that restricts nothing activates no resource limits, process braking or loader scrubbing, and inside a restrictive stack cannot turn them off.

## Where

- `core/src/authority/grant/freeze.rs`: `WrittenPath`, `PathBase`, `Selector`, `GrantResolver::walked`.
- `core/src/authority/grant/value.rs`: `Grant`, the typed grant value, with its `Datum`.
- `core/src/authority/grant/resolve.rs`: `Grant::resolve`, the one freeze.
- `core/src/shell/grant/decode.rs`: `read_grant`, `decode_capability_map`; `Shell::resolve_grant_with_env` in `core/src/shell/grant.rs`.
- `core/src/authority/policy/lattice.rs`: `Net`, `Gpu`, `EditorVerb`, `ShellVerb`.
- `core/src/typecheck/table/grant.rs`: the checker's `GRANT` table, its vocabularies minted from the Rust types the decoder reads.
- SPEC §12.1 to §12.8; [[design/grant|grant]], [[design/capability-freeze|capability-freeze]].
