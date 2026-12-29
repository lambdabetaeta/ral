---
status: active
verified_at_commit: 6c80b6314
verified_at_date: 2026-12-29
anchors: [Grant, Side, Item, Grant::filled, Grant::resolve, WrittenPath, PathBase, Selector, GrantResolver::walked, read_grant, decode_capability_map, EditorVerb, ShellVerb]
---

# The grant surface is typed data

**A grant is a pair of records of tagged values, what it allows and what it denies over the same subjects, so a misspelling is a type error before the program runs and the decoder parses nothing out of a string.** The authority model underneath is typed (places, programs, verbs) and two-sided; the surface says so.

## Context

- **A policy spelled as strings is parsed at run time.** An exec entry of `'allow'`, `'deny'` or a list is one sum type spelled "string or list", so `'alow'` fails only when the grant is decoded. An exec record whose labels are command names and sigils is an open set no table can declare, so the checker cannot see inside it.
- **A place spelled with a prefix language** (`cwd:`, `~`, `xdg:NAME`, a trailing `/` for a directory) is parsed in a cascade at freeze time.
- **A string key hides its kind.** A directory written without its trailing slash decodes to a grant on a binary at that path, a file that cannot exist: it matches nothing and is reported later as a bare denial with no hint that the slash was the cause.
- **A subcommand list is ambiguous and an argument filter is not a policy.** An empty list reads as `allow` at the surface and as deny-everything in the lattice; a first-argument filter ignores the remaining arguments and understands neither options nor command semantics.
- **A neutral value must not activate confinement.** `net: true` restricts nothing under meet, yet counting it as restrictive switches on resource limits, process braking and loader scrubbing.
- **One list of denials for the files cannot say "read, but not written".** Where one grant reads home and writes the project, and another writes the project and reads its tests, a file under both lines has the same evidence from lists of allowances alone, and they want opposite answers. A "no" to writing must be said.
- **A subject with only denials is ambiguous** where each has a table of its own: `[deny: [x]]` alone allows nothing at all, while the same words in an extension mean "all but x".
- **An optional field is a variant's job, not a record's** ([[invariants/absence-is-a-variant|absence-is-a-variant]]). A record of verb booleans makes `false` a sticky veto under extension and an omitted field a default `false`.

## Decision

```ral
grant [
    allow: [
        read:   [`cwd ., `xdg-data ., `absolute /usr/share],
        write:  [`cwd build, `tempdir .],
        run:    [`name git, `name rg, `absolute /bin/sh, `cwd tools/build, `dir `system],
        editor: [`read],
        shell:  [`chdir],
    ],
    deny: [
        read:  [`cwd .env],
        write: [`cwd .git],
        run:   [`name bash, `dir `absolute /opt/homebrew],
        net:   [`any],
    ],
] { … }
```

- **`allow` is complete about each subject that it names and silent about the others; `deny` only ever takes away, and wins.** A subject that `allow` leaves out is `` `any ``. So a grant that only denies means what it says, and an extension differs in one way: a subject that it leaves out gains nothing.
- **Both sides have the same keys**, those of `Side`: `read`, `write`, `run`, `net`, `gpu`, `editor`, `shell`, `env`. `read` and `write` are one subject, the files. A key that is present names its subject, with an empty list too.
- **`run` is a verb beside `read` and `write`**, and like writing it reads.
- **`` `any `` is every subject of a list and names no place.** It is refused in `deny` for files and programs, as the root is.
- **Every place is tagged, and every anchor tag takes a subpath.** Lists are homogeneous and a tag has one payload type, so ``[`cwd, '/tmp']`` and ``[`cwd, `cwd build]`` cannot typecheck. That, not taste, forces `.` for the anchor itself and a tag on every path. A tag's payload is greedy, so `dir`'s payload is a tagged value written as is: `` `dir `cwd tools ``.
- **A `WrittenPath` is an anchor and a payload.** The anchors are `absolute`, `cwd`, `home`, `tempdir`, `scratch`, `gitdir` and one `xdg-*` per XDG base directory, so a misspelled kind is a type error.
- **A `Selector` is `Path | Toolchain(Toolchain)`** and lives only under `dir`: its expansion has no containment guard, so a write grant on one would plant programs where the user's own shell looks. Splitting the types also makes ``run: [`path]`` a static error, where a shared type would accept a value the decoder always refuses ([[design/grant|grant]] §Selectors).
- **A `run` target is `name`, a place, or `dir`.** Directory scope is spelled, never inferred from a trailing slash or a stat. A place is one executable; a directory place is refused with a hint to write `dir`.
- **Allow or deny, regardless of arguments.** `allow: [run: []]` admits no program; leaving `run` out inherits.
- **`read` and `write` are lists of places.** `name`, `dir` and selectors are refused there.
- **Lists are sets, repeats are idempotent.** A target in both `allow` and `deny` is denied; a place may be both read and written. A rule refusing repeats would have to tell a written list from a computed one, which the decoder cannot.
- **Nested tables are records, as a profile is.** A map, `[:]` included, is refused statically, and so is `allow: []`, which could be misread as allowing nothing.
- **`net` and `gpu` are lists whose one entry is `` `any ``.** The two sides keep one shape. `net: true` is not a spelling. A bare tag carries `()`, so `` `any () `` is `` `any ``.
- **`editor` and `shell` are verb lists** (`read | write | tui`, `chdir | detach`). A verb is permitted only where every layer allows it and none denies it; extension joins both sides by union, so a base that denies a verb withholds it for good ([[design/authority-tables|authority-tables]]).
- **`env` lists names as plain strings**, being all of one kind, so there is nothing for a tag to tell apart. `` `any `` cannot be written there; silence means it.
- **No spelling widens.** Values restrict or are neutral.
- **The checker holds each written value to the vocabulary** and names the tags on offer; `Grant::decode` still judges the shape of every grant received as data, and the freeze every spelling, so one codec and one freeze serve the inline form, a profile, a grant received over the protocol and the `Grant` a host writes itself ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- **A key no table declares is an unknown key**, offered the nearest declared key, whatever it once meant.
- **Payload rules** are in SPEC §12.2: an `absolute` payload is classified on the raw string, a subpath is lexical, and `~` and `xdg:NAME` are refused under every tag ([[design/capability-freeze|capability-freeze]]). Each error names the right spelling.

## Rejected

- **A trailing slash or a stat as directory scope.** A string key that is a directory silently matches nothing. An explicit `dir:` sigil would spell the kind but keep the string prefix language; the typed `dir` target spells it with nothing to parse.
- **Subcommand lists and argument filters.** An empty list is ambiguous and a first-argument filter is not a command policy. A future argument policy needs its own design over the argument vector, with meet, extension and refusal messages defined first, and could govern direct ral launches only, since the OS enforcers cannot impose argv predicates on execs inside admitted children ([[invariants/exec-argv-is-words|exec-argv-is-words]]).
- **Bare strings as paths, and one type for selectors and places.**
- **A list of what is only read, in place of a denied write**: no pointwise meet on the lists tells the two cases above apart.
- **`write` as a subject of its own**: `allow: [read: …]` would leave writing everywhere, and so reading.
- **`net` and `gpu` beside the pair**: two keys that belong to no side.
- **Advice for a retired spelling** (a table for files and one for programs, a per-command policy, a `detach` key, a manifest's `capabilities`): each would keep a second surface alive in the checker and the parser.
- **Refusing repeats in a list.**
- **A verb record of optional booleans.**
- **Contextual record inference for nested tables, a second grant schema or profile checker, unifying a nested table against a record type** ([[design/records-and-maps|records-and-maps]]).
- **A hidden activation marker to keep neutral layers hardened**: activation reads what a layer denotes.
- **Reading the `absolute` payload after host folding**, which misclassifies `C:/../x`.

## Consequences

- A neutral policy launches with ambient behaviour: a layer that restricts nothing activates no resource limits, process braking or loader scrubbing, and inside a restrictive stack cannot turn them off.

## Where

- `core/src/authority/grant/freeze.rs`: `WrittenPath`, `PathBase`, `Selector`, `GrantResolver::walked`.
- `core/src/authority/grant/value.rs`: `Grant`, `Side` and `Item`, the typed grant value, with its `Datum`; `Grant::filled`.
- `core/src/authority/grant/resolve.rs`: `Grant::resolve`, the one freeze.
- `core/src/shell/grant/decode.rs`: `read_grant`, `decode_capability_map`; `Shell::resolve_grant` in `core/src/shell/grant.rs`.
- `core/src/authority/policy/lattice.rs`: `Privileges`, `EditorVerb`, `ShellVerb`.
- `core/src/typecheck/table/grant.rs`: the checker's `GRANT` table, its vocabularies minted from the Rust types the decoder reads.
- SPEC §12.1 to §12.6; [[design/grant|grant]], [[design/capability-freeze|capability-freeze]].
