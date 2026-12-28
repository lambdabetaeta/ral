# Authority is a table of scoped rules

**The authority over files and the authority to run programs are one structure, a table of scoped rules denoting Belnap evidence, where an exclusion beats every allowance and the meet is pointwise.** A layer is a table, a stack is the meet of its layers' tables, and the meet is *defined* by `ev(a ∧ b, s) = ev(a, s) ∧ ev(b, s)`. The fs region and the exec rules are two instances, differing in scope and subject. Authority is a policy in a small fragment of Bruns and Huth's PBel ([[related/access-control-algebra|access-control-algebra]]); the decision and its rejected alternatives are [[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]].

## The structure

- **Evidence.** For a fixed request, `Evidence { positive, negative }` is a point of Belnap's FOUR: `(0,0)` Neither, `(1,0)` Allow, `(0,1)` Deny, `(1,1)` Both. Neither is not a deny. Both is not malformed: allowing a directory and excluding a subtree produces Both inside the subtree. `∧` ands the positive bits and ors the negative; `⊕` ors both.
- **The decision** is PBel's `↓`: permit exactly when `positive ∧ ¬negative`, applied once, at the boundary that enforces. Nothing below it closes a gap or a conflict.
- **Requests, not strings.** An fs request is a resolved path with an operation; running a host file is that file and a read of it; running a bundled tool is its name plus a read of ral's binary. A bare name is resolved before its meaning meets another layer's directories.
- **Subjects and scopes.** A table is two sets, `allows` of positive scopes and `denies` of negative ones, each of one polarity by its type. A scope holds a *subject*: for fs an access, a position or everywhere; for exec a program, a directory's inside, a bundled tool, every bundled tool, or any. Evidence is computed from the sets, never stored, so a subject can be Both, a key cannot, and no table holds Neither.
- **The fs has two sets of exclusions**, one per operation an fs table serves: what is denied outright is excluded from reading and writing, what is denied for writing from writing alone. A layer's table for an operation takes the exclusions that deny it, so both are one kind of scope under one set of laws, and nothing a layer allows reaches past either. A grant spells them `deny: [read: …]` and `deny: [write: …]`.
- **Polarity picks the reading.** An allowance holds a subject by position, names as stored. An exclusion holds it by position under every spelling some filesystem gives the name, or by the object its walk held. Positive containment must be transitive and identity is not, so an allowance cannot hold by identity ([[invariants/grants-judge-objects|grants-judge-objects]], [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]], [[invariants/an-exclusion-is-located-in-one-vocabulary|an-exclusion-is-located-in-one-vocabulary]]).

```
supports(s) = ∃ k ∈ allows(T). k contains s
excludes(s) = ∃ k ∈ denies(T).  k matches s
ev(T, s)    = (supports(s), excludes(s))
```

- **There is no specificity.** A rule's depth, kind and spelling decide nothing, only whether it speaks. A refusal cites the exclusion matching the least way (name, then folded name, then identity), in stable key order, else a missing allowance ([[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]]). The guard asks this one question and the projection renders what it admits.

## The meet: exclusions join, allowances meet

```
a ∧ b = { (k, Deny)  : k ∈ denies(a) ∪ denies(b) }
      ∪ { (k, Allow) : k ∈ allows(a) ∪ allows(b), a.supports(k̂) ∧ b.supports(k̂) }
```

where `k̂` is the subject an allowance is itself judged at: a prefix's position, a directory's inside, a file, a tool's name.

- **No default is written as an exclusion.** A representation storing both sides' evidence at every key would write Deny at a key one side never mentioned; under folding, a manufactured deny at `/a/b` holds `/a/B`, which both layers allow, and Seatbelt, matching caselessly, would refuse a child what the guard admits.
- **The law holds of any scope set meeting three obligations**: every allowance holds its own subject; two allowances with a common subject are nested; if `a` holds `k̂` and `k` holds `s`, then `a` holds `s`. Prefixes, run places, tools and `Any` satisfy them; a name is negative only. A positive scope that does not nest needs an explicit intersection first.
- *Proof sketch.* The meet keeps every exclusion, so its negative bit is `n_a ∨ n_b`. If a positive scope of the meet holds `s`, both sides support its `k̂`, so each supports `s` by the third obligation. If `j` of `a` and `j′` of `b` both hold `s`, they are nested by the second, say `j` inside `j′`; then `b` supports `j`'s subject and so does `a`, so `j` survives and holds `s`.
- Commutativity, associativity and idempotence of denotations follow; property tests check them on both instances over a real tree of links, case pairs and an NFC/NFD pair.
- **Containment is on the real path on both sides**, so a symlinked grant cannot escape a shallower ceiling: `{allow /a}` met with `{allow /a/link}`, `link → /x`, keeps nothing.

## The ten laws

They hold of denotations; representations may hold redundant scopes. Laws 1 to 6 are of evidence and tables, never of stacks.

1. `⊕` and `∧` are associative, commutative and idempotent on evidence, with identities ⊥ and `t`.
2. `↓(P ∧ Q) = ↓P ∧ ↓Q`.
3. A negative bit, once present, survives `⊕` and `∧`: [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]].
4. **Extension** never removes authority; only an exclusion does: [[invariants/an-extension-never-removes-authority|an-extension-never-removes-authority]]. It is a law of policies, not of a kernel table, since support depends on the launch.
5. A table's evidence is the pointwise operation of its operands', Neither and Both included; agreement only after `↓` is too weak.
6. Evaluation never stores ⊥ as negative evidence, so an empty fragment cannot block a later allowance: [[invariants/a-missing-allowance-is-never-an-exclusion|a-missing-allowance-is-never-an-exclusion]].
7. **Running reads.** `↓run(s) = ↓exec(s) ∧ ↓read(s)` for a host file, ral's binary included ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]); for a bundled tool `t`, `↓run(t) = ↓exec(t) ∧ ¬read.negative(ral)`.
8. **Writing reads.** `↓write(s)` implies `↓read(s)`: [[invariants/what-a-layer-lets-write-it-lets-read|what-a-layer-lets-write-it-lets-read]].
9. Redundant scopes denote nothing extra, but a layer's denotation includes its run places: `every` and `every ⊕ (t if run s)` run the same programs and read differently.
10. **Restriction attenuates.** `↓(S ∧ R)(s)` implies `↓S(s)` for every stack `S`, layer `R` and request `s`: [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]].

Laws 4, 7, 8 and 10 are why roles-as-types, writing reads, verb union and looking-down pairing exist.

## Why FOUR, and the powers without places

- **FOUR is kept** although no composition followed by `↓` tells Both from Deny, because PBel's other operators do (`¬⊤ = ⊤` but `¬f = t`), and adding one must not change the representation. So `[⊤ ↦ f]` is never applied below enforcement.
- **The network, the GPU and the verbs are a table too** (`Privileges`), whose scopes are held by equality, save that the whole network contains every MCP server. So every subject has the one meet and the one join, and a base can deny a verb, `detach` say, against any extension.

## Extension: roles as types

A subject that `allow` leaves out denotes the identity of its role: `t` in a *policy* (a base, a restriction, the ceiling, the stack), `⊥` in an *extension*. Filling in is that difference and the only one: `Grant::filled` puts `` `any `` for each such subject before a policy is resolved, and an extension is resolved as it is. The roles are types: a `Layer` is a policy, an `Extension` is not, and only `Layer::extend` consumes one, so reading an omission in the wrong role is a type error.

`B ◁ F` is then `⊕` on every table, `B` filled in and `F` not: what either allows, less what either denies. So a base that leaves a subject to `` `any `` keeps it less `F`'s denials, whatever `F` allows there. Every enforced policy has the shape `↓(E₀ ∧ E₁ ∧ … ∧ Eₙ)`: `E₀` elaborates the ceiling `B ◁ F`, each `Eᵢ` is a restriction, every `⊕` precedes every `∧`.

- **An extension after a restriction could undo it**: `(B ∧ R) ⊕ E` permits what `R` withholds. Pushing is `∧`, a pushed layer is immutable, and `◁` runs once, before the first push. Several extension files would fold by `⊕` first.
- **Sockets are no table.** Whether a stack opens any is read off it from the outside in ([[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]); what follows is of files and programs.
- **Order matters where layers nest, never among peers or across independent chains**: within one chain (`grant { ... }` nesting), a layer reads the run places of the exec meet over itself and the layers beneath it in that chain. A layer that reads nothing and is silent on programs, beneath one that runs `File(s)` and is silent on files, refuses `s`; the other way round permits it. Across independent chains, as when a launch ceiling meets an agent's recorded narrowings, each chain computes its own read region over its own exec scan alone and the regions meet pointwise, so the meet of stacks is commutative, associative and idempotent.
- **Restrictions given together are peers.** The files of `--restrict` and of `ral --capabilities` do not nest, so none stands beneath another: over what lies beneath them, `C`, they mean `⋀ᵢ [C, Rᵢ]`, each as if alone. So a permutation or a repetition changes no verdict, a further file only narrows, and an fs-only file reads the programs `C` runs but none that only a peer names. A later layer `L` nests in each peer apart, `⋀ᵢ [C, Rᵢ, L]`. Pairing a peer's fs, or `L`'s, with the exec meet of all the peers would also forget the order, but would grant: where `C` and `R₁` are silent on programs, nothing names `p`, and adding an `R₂` that runs `p` would make it readable to an fs table that refused it. Where `C` supplies exec the two readings of `L` agree.
- **Activation is denotational.** A layer restricts exactly where some subject does not denote `t`: the programs unless they are `` `any `` with no exclusion, the files unless they are written everywhere with no exclusion, and a power where it is not allowed or is denied. The projection, launch hardening and exarch's credential and self layers all read it.

## Reading what runs and what is written

- **Writing reads**: a layer's read evidence joins its read and write prefixes.
- **Running reads, looking down the lexical chain.** The run places of an exec table are its file and directory allowances read as prefixes; within one lexical chain, a layer `L` that supplies fs reads the run places of the exec meet over `L` and every layer beneath it in that chain, its peers not among them. A nested grant never makes something readable by naming it, and an fs-only restriction under a grant that runs `cargo` leaves `cargo` readable unless it excludes it.
- **Exclusions do not pair**: refusing to run something does not refuse reading it.
- **A recorded chain keeps the running reads of its birth.** An agent's narrowings are recorded cut from the launch ceiling beneath them, to be met with whatever ceiling a later engine boots under. The recorded chain that continued the ceiling's starts with one exec-only layer, the exec meet of its layers beneath the cut (one such peer for each peer there), so its fs layers pair with the same running reads on replay as at birth: an fs-only narrowing under a ceiling that runs `cargo` still reads `cargo`, and a later ceiling that withdraws `cargo` withdraws the read through the meet. The seed also bounds what a replacement may run by what its birth ceiling let it run; no fs of the ceiling is recorded. The ceiling itself is not recorded: a recorded one would hold an old launch's positions and identities against the current launch, refusing a resumed run its fresh scratch.
- **The read region** of a chain `C` is `region(C) = ⋀_{L ∈ C} (read_L ∪ write_L ∪ P≤L)` over its fs-supplying layers, and the stack's read region meets its independent chains before joining the floor: `(⋀_C region(C)) ∪ floor`, where a layer above peers counts once over each of them, and an exclusion still refuses a floor path. Neither chain's exec allowances pair with an fs-only layer in another chain. The guard, the running-reads check, the bundled-tool check of ral's binary and the projection ask this one table, so they return one verdict and witness. The write region meets only the write tables of the layers that supply fs, without an exec scan or a floor.

## Two instances

- **fs**: allowances are `Any`, prefixes and run places; exclusions are two sets per layer, one taken by both per-operation tables, one by the write table alone.
- **exec**: allowances are `Any`, a directory, a file, a bundled tool, every bundled tool; exclusions are a name, every bundled tool, a directory, a file. A file allowance holds by mutual containment, a tool by name, `Any` everything; a directory exclusion holds within it, a file exclusion exactly, a name veto under the name key.
- Both are **resolved where the layer is decoded** ([[design/capability-freeze|capability-freeze]]); the projection carries the table itself, as the kernel holds it.
- **An exclusion beats every allowance in both.** An fs exclusion protects *content* (credentials under a readable `` `xdg-config ``, the agent's profile under a writable cwd); an exec exclusion names a *program*. It is the one rule every backend can hold: a bwrap mask hides the whole tree, an ACE inherits down it, Seatbelt emits negative clauses after positive ones.

**Exec has two languages.** As written, `run` on either side is a list of targets without polarity; a key in both supplies Both. As resolved, a bare name becomes the bundled tool of that name, the file the decoding `PATH` finds (for negative evidence every file that it finds) and, for negative evidence alone, a name veto; a path key becomes a file and a `dir` key a directory. The veto carries only the negative bit, since a positive one would assert support for every executable sharing a basename, and it folds, so `` deny: [run: [`name bash]] `` stops `/bin/bash`, a link to it, a link named `bash` and `BASH`. A name found nowhere makes no allowance and keeps its veto. `` `bundled `` stays one symbolic scope of either polarity, and holds no file: spelled out as tools it would be written back as `` `name `` targets, which resolve to host files too, and as vetoes it would refuse `/bin/ls`. A scoped `PATH` cannot redirect an allowance.

**What the kernel is handed** is the stack's exec table less the tool scopes (the kernel sees no tools and no argv), joined with the live support. Seatbelt renders every positive clause and then every negative one; Landlock renders allowances only, subtracting exclusions along their spines ([[decisions/260906_landlock-exec-layer|landlock-exec-layer]]). Either way an exclusion holds in the kernel as in the guard. An allowance beneath an exclusion is Both and never reaches a backend, since a Windows ACL orders explicit allows before inherited denies and passing it would invert the rule.

## Support

**Support is what a launch needs beyond the policy to start a program: carriers and the dynamic linker. It joins the kernel's tables only as allowances no exclusion covers, and grants running and reading, never writing** ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]).

- A *carrier* is a file `execve` forwards to before a program's code runs: a `#!` interpreter, and on macOS the root-owned shims. Both kernels check a script's interpreter, so without carriers an admitted script dies in the kernel. On Linux the dynamic linkers are support of the same kind. It is admitted only on bytes the payload's uid cannot author, or a script's author could name any binary; `#!/usr/bin/env X` carries `env` alone, since following it would read a `PATH` the confined code controls.
- With `S` the candidate support, the live support is `S′ = { s ∈ S | ¬exec.negative(s) ∧ ¬read.negative(s) }`, and on each axis the kernel's evidence at `s` is `(policy.positive(s) ∨ s ∈ S′, policy.negative(s))`. A file that cannot be both run and read serves no launch.
- Support is a function of the launch, so it is not a law of policies: an allowance for a script can admit its interpreter, and excluding a linker or a carrier refuses programs the policy says nothing about. The guard consults none; the refusal names the exclusion.
- Support has no rank: a carrier ranked between a directory rule and an exact rule would reopen an exclusion. ral's binary is not support.

## Names across filesystems

How each filesystem folds names, Windows path identity, firmlinks and the root, and why one key covers them: [[internals/name-identity|name-identity]]. Where guard and kernel can differ: [[design/sandbox-limits|sandbox-limits]].

## Worked cases

On a case-sensitive volume, where `Tools` and `tools` are distinct. *Folded* marks a refusal by an exclusion that holds the subject only under another spelling.

| Grant | Subject | Decision | Why |
|---|---|---|---|
| allow dir `/x/Tools`, exclude dir `/x/tools/evil` | `/x/Tools/evil/t` | refused, folded | the exclusion holds `/x/Tools/evil` under the collision key; `/x/Tools/good/t` is allowed |
| exclude dir `/x/B`, allow file `/x/b/tool` | `/x/b/tool` | refused, folded | an exact file does not reopen an exclusion |
| allow dir `/w`, exclude dir `/w/private` | `/w/private/k` | refused | Both inside the subtree; `/w/other` is allowed |
| stack `a = {allow /a/B}`, `b = {allow /a/B, allow /a/b}` | `/a/B/x` | allowed | `/a/b` is not written as an exclusion |
| two layers, one allowing `/a/B`, the other `/a/b` | `/a/B/x` | refused | each allows only its spelling and the meet keeps neither |
| stack `a = {allow /a, exclude /a/b}`, `b = {allow /a/b/c}` | `/a/b/c/x` | refused | a deeper allowance in one layer cannot lift an exclusion another places above it |
| allow dir `/x`, veto `sh` | `/x/SH`, `/x/ſh` | refused | a veto's key folds; `/x/shx` is allowed |

Pinned by the property tests `the_exec_meet_and_join_are_pointwise_on_evidence` and `the_fs_meet_and_join_are_pointwise_on_evidence`.

## See also

[[design/grant|grant]], [[design/two-enforcers|two-enforcers]], [[map/core/authority|map: authority]].
