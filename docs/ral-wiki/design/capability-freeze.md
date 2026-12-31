# The freeze boundary

**A grant is resolved once, where it is decoded: allowances to the positions their walks reached, exclusions to the objects their walks held; at enforcement only the access is walked.** Decoding is a read then a freeze: `Grant::decode` reads an authored *grant value* as the written `Grant`, judging shapes and walking nothing, and the freeze resolves it into a `Layer`, so nothing unresolved reaches the stack.

## A grant value is not a layer

- **The grant value** is the authored record: per-axis policies over spellings (`` `cwd src ``, `` `name git ``, `` `dir `system ``). It means nothing until a host resolves it, so it is what an author writes and what crosses between hosts ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- **The written grant** (`Grant`) is the grant value's typed form. A host writes one for itself; a value that crosses is decoded into one where it lands. One freeze resolves both, so every refusal below holds for every author.
- **The resolved grant** (`Layer`) is what is in force: its tables, every subject filled in, with every path a `{written, real}` pair. `written` is kept for display; `real` is a position for an allowance and the held objects for an exclusion ([[invariants/grants-judge-objects|grants-judge-objects]]).
- A resolved grant prints back as the written grant that resolves to it ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).
- Layers compose by stacking, met at each access ([[design/authority-tables|authority-tables]]); only the ceiling joins a base with an extension, once.

## One grant type, frozen at decode

- Every site that composes grants already holds the freeze environment (the live shell, a session profile, exarch's invocation), so freezing each grant as it loads costs nothing.
- With no unresolved form, nothing unresolved can cross the protocol, and every decoded grant meets every refusal below, not only the survivor of a composition.
- Rejected: a typestate distinguishing raw from resolved grants. It carries a marker type and a serialisation bound for no guarantee the single resolved type lacks.

## What the freeze does

The freeze walks every spelling against one anchor (the shell's environment overlay then the host's, its logical cwd and its session scratch) and never reads the anchor again.

- Places are `absolute`, `cwd`, `home`, `tempdir`, `scratch`, `gitdir` and one `xdg-*` per base directory, the last through [[invariants/an-xdg-directory-has-one-resolver|the one XDG resolver]].
- `home`, `tempdir` and the XDG places read that environment, so a `within [env: …]` moves them for a grant written inside it, which can still only narrow. A session profile is frozen at entry. **What the host says is read over the machine's variables**, and no link in the folder leads it (`GrantResolver::for_host`): the profile that a spawn names, which the host states and core alone resolves, and what a ceiling denies at a place ([[design/places|places]]).
- `gitdir` is the git directory of the repository the cwd is in, else the cwd. In a linked worktree that is the one all its worktrees share, which holds the worktree's own, so one place says both and a denial of `` `gitdir hooks `` names the hooks that git runs. An exarchate's scratch is nobody's working tree: from within it, only a git directory that itself lies within it counts.
- A selector expands to directories the host chooses ([[design/grant|grant]] §Selectors).
- An `absolute` payload is classified on the raw string, before any folding: live if absolute under the host's rules, a *dead grant* if absolute only under the other platform's, refused if under neither, so one profile loads on both. The root, the raw `/`, is tested first and is the root on every host.
- A subpath is judged lexically, so a profile fails alike everywhere: `.` is the anchor, `..` folds and may leave it.

### What the freeze refuses

Each refusal names the spelling and why.

- **A selector or `PATH` entry that names the world**: a filesystem root, the home or an ancestor of the home, judged at the walk's position. Running reads, so it would read everything, `~/.ssh` included.
- **A path-shaped `` `name ``**: a name is a bare command name and a path is a place. Shape is judged under Windows rules on every host, so a profile refuses alike everywhere.
- **A file key that names a directory**, the root included: it names a binary that cannot exist. The hint is `` `dir ``.
- **An exclusion of the root, or of a link to it**: it would exclude every path.
- **An `xdg-*` place that lands outside the home**: an attacker-set `XDG_DATA_HOME=/etc`, or a `..` subpath, would widen the grant. It is asked of the position the walk reached, so `XDG_DATA_HOME=~/link` with `link → /etc` is refused, and of every frozen grant, whether or not a later meet would intersect it away.
- **A `gitdir` whose `.git` file or link is not claimed back**: either lies in the working tree, which a confined body may write. It is followed only to a git directory that names this tree back (a linked worktree's `gitdir` file, or `core.worktree`), by a path that no link is on. `git worktree add` and `move` write that path resolved, and a submodule's `core.worktree` is relative; whoever may write any folder on the way could put a link on it, which need not lie in this tree. A tree whose folder was moved and left a link behind is refused until `git worktree repair`. How the shell came to the tree has no part in this. Both ends are read through the read region of the grants in force (`GrantResolver::reading`), and only from regular files under 64 MiB; an end that may not be read refuses a denial of the place, saying nothing of where it leads, and drops an allowance of it (below). Only a `.git` that is a real directory stands by itself.
- **A linked worktree's git directory that is not `worktrees/NAME` in a repository's**: the shared directory is found by where this one lies, no link between them. Its `commondir` file says the same, but whoever may write the directory writes that too, so it is not read. The shared directory must hold `HEAD`, `objects` and `refs` and no `.git`, since people also keep working trees in a folder called `worktrees`.
- **An anchored place that freezes relative or has no anchor**: a relative `HOME` or `TMPDIR` (`TMP` or `TEMP` on Windows), `home` or `xdg-*` with no `HOME`, `scratch` where the host made none.
- **A `~` or `xdg:NAME` payload under any tag**: those prefixes abbreviate written words, never a grant's string, which would name a relative path.
- **A spelling whose walk fails** other than at an absent tail or, in `allow`, at a folder closed to the user.
- **A `` `dir `path `` over a `PATH` with no absolute entry.**
- **A path that was reached by way of what the grant lets be written**, where the rest of the grant does not say as much (below).

Three spellings are dropped rather than refused: an `absolute` path dead on this platform; a bare name that finds neither a file on the decoding `PATH` nor a bundled tool (it keeps its veto); and an allowed `gitdir` that the grants around this one do not let ral look up. So a helper starts by any profile's name under any other, and no place that its parent lacks refuses it. It may have less than the meet, never more, as where its parent reads the git directory and not the `.git` file: for such a `gitdir` the order of nesting counts. A path the host chooses is never dead: it is refused, because an exclusion that named nothing would fail open. For the same reason a directory that a selector chooses is kept in `deny` though it is not there.

## What a grant's programs may rewrite decides nothing

The same written grant is read again at the next launch, after programs of the last one have run. So what it lets be written may not choose what it allows or denies (SPEC §12.2 states the rule).

- **A resolved path keeps its route**: the links its walk passed, and for a denied `gitdir` each `.git` that led to it from outside, or that could. An allowed `gitdir` follows the repository that is found: a `.git` file or link still leads only to a directory that claims the tree, but one repository inside another gives way to the outer one when its own `.git` goes. To count the route there would refuse every start in a repository's subfolder; an outer repository is kept safe by a denial of its path.
- **The judgement is one, over the resolved grant.** A base and its extension are resolved as one, so an extension can say what a led path of its base leads to. Two led paths never excuse each other. What is read, run or denied to run may lead to where programs write: they could put a copy there. A denial of reading or writing may not, for a secret there is lost with it.
- **Who may move a link, and who may excuse one, are two questions** (`Rewritable`). A link may be moved by the grant's own programs, by those of every grant around it, and by an earlier exarchate's (`by_any`). A path that such a link led to is excused only where the grant's own programs can really write, the grants around it allowing (`by_own`): else a grant that writes one folder of the project could reach the rest of it by a link.
- **A restriction is judged by what stands above it too** (`GrantResolver::under`), and by its peers (`GrantResolver::peers`): it may say nothing of writing, and so let be written what the ceiling does.
- **Whoever asks a shell for a resolver has all of this** (`Shell::grant_resolver`): a nested `grant`, a spawn's restriction and a spawn's profile. A grant between two others takes nothing back, since programs have run above it. The folder that an earlier exarchate may have written is fixed when a session starts (`Shell::set_written_before`) and goes to its children with its terms: a shell that moves away does not come to trust the links there, and does not lose the programs and links of where it goes. A helper's profile counts the helper's own folder too. The denial of what a session printed goes by where the scratch lay when the session began, so a link on the way to it refuses no grant, and moving that link hides nothing from the denial.
- **An allowed name is not refused; it is looked for elsewhere.** The search passes over what programs may rewrite, a link outside that leads there included, for they could take the file away and so move the search. What a nested grant passes over is all that the grants around it could plant: `` `name jq `` inside a session that writes the project never means the project's own `jq`, and a grant that wants that names its path. A denied name passes over nothing: it denies every file found, by whatever link, since a denial may cover too much and never too little. The first found, if led, refuses the grant; a later one is denied without that.
- **Nothing is asked again when a command runs**: allowances are positions already.

Rejected: following no link, which breaks linked dotfiles and package managers' folders; resolving through no folder that is written, which refuses a project's own linked tools; trusting a link by its owner; remembering positions between launches, which goes stale; and leaving a led folder out while going on, which would silently run the next program of that name.

## What decode pins, and what the access resolves

- **An allowance is a position, never resolved again.** A symlink put in its place later redirects nothing, and every backend refuses a launch whose allowance meets a link. These are path grants, not inode pins: `rm -rf dir && mkdir dir` keeps working.
- **An exclusion is the objects its spelling reached**, the link and its target where it was a link; it holds under any new name the object gets ([[decisions/261021_one-path|one-path]]).
- **A bare program name is resolved at decode** on the decoding environment's absolute `PATH` entries.
- **The access is walked before matching.** Under a grant reading `` `home sandbox ``, a `sandbox/leak → /etc/passwd` link planted later lands outside the region, and the open goes through the handle the walk holds.
- **A guest's grant is resolved inside the guest**, against the engine's own anchor. Spellings cross hosts; a position or an identity never does ([[design/engine-protocol|engine-protocol]], [[invariants/a-remote-path-is-spelled-by-its-machine|a-remote-path-is-spelled-by-its-machine]]).

## The anchor is the launch cwd

**An agent's authority freezes at the cwd it was started at, and a `cd` never re-freezes it.** `cd` moves where relative paths resolve, not the anchor grants were frozen against.

- Re-freezing on `cd` would re-anchor authority nobody re-granted: an agent that wanders gains nothing outside its ceiling and keeps what it was given when it wanders back.
- A launch cwd that cannot be read refuses the launch rather than freeze against a fabricated "here".
- A spawned child's restriction crosses unfrozen and is frozen against the child's cwd, which is the parent's at the instant of the spawn: a `cwd` place names the cwd of the shell the grant governs.

## See also

[[design/grant|grant]], [[design/two-enforcers|two-enforcers]], [[internals/path-judgment|path-judgment]], [[map/core/authority|map: authority]].
