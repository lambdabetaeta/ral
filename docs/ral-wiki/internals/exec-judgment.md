---
verified_at_commit: 019b14962
verified_at_date: 2026-12-25
anchors: [Command::from_name, Command::lookup, Command::admit, holds_program, ExecRules, KernelRules, ExecDenial, GrantStack::admit, check_exec, ExecProjection::meet_read, Walk::whole, deputy_prefixes]
---

# Exec judgment: which program may run

**A command head is judged before it is looked at, and ral runs exactly the object that judgment admitted; arguments play no part.** One table decides direct admission, `ExecRules`; macOS and Linux kernel projections read it too ([[design/authority-tables|authority-tables]]). This page is the exec half of [[internals/capability-enforcement|capability-enforcement]].

## The head is judged before it is looked at

**`Command::from_name` names candidates without I/O; `Command::lookup` walks and judges each before asking its kind.** Resolution freezes the shown spelling and a request: a bundled tool, a path, or a bare name with the effective `PATH` and cwd.

- **A bundled name is its tool**, found with no walk, so the in-binary implementation wins over a host twin. A grant decides whether that tool may run, never which program its name means: a refused tool is refused, not looked for on `PATH`, and `/bin/ls` is asked for by its path. The exec table and what running reads judge it through `GrantStack::admit`, which mints the launcher's `Admitted`.
- **A bare name folds its `PATH` candidates in order**, running the first admitted candidate that holds a program and passing over refusals. `which::search` walks each directory once and each candidate from there, remembers none, and hands the walk, a `Candidate`, to the judgment, so what is judged is what runs. A directory that cannot be walked still puts each of its candidates to the judgment, by the name it would have there.
- **Each candidate's walk supplies what is judged**: the object or absent leaf it reached, or, where it failed, the name at `failure_trace`. `check_exec` judges a `Program`; `check_exec_name` judges a failed walk's name by the same exec and read tests before its error is disclosed.
- **Failing every candidate, the first failure other than absence says why**, in candidate order: a refusal or 126. With only absence, the verdict is 127. No `PATH`, or `~` with no `HOME`, names no candidate and yields 127.
- **A path head's admitted walk decides its diagnostic**: absence is 127; a directory or any other present non-program is 126. For a `PATH` candidate only a regular file lacking `+x` is 126; every other present non-program is absence.
- **A failed walk reads alike at a path head and a `PATH` candidate**: `NotFound` or `NotADirectory` is absence; any other failure is 126, permission denied for a refusal (`EACCES`) and the OS's words otherwise. A `PATH` candidate's failure names the file the walk was reaching, so a `PATH` entry ral may not search reads as that refusal, not as absence.
- **A refused bare name reveals nothing about the candidates' kinds.** The hint that `'{name}' is not in any PATH directory the grant allows`, and that a link there is judged by where it leads, is selected by `search_error` and attached by `Command::admit` only when every candidate was absent or refused for a missing allowance alone. An exclusion's refusal carries the exclusion's hint alone: it is no evidence of absence. Refusal messages and denial records name the shown command, never the resolved target: a refusal grants no authority to read a link's target. Admission and its 127/126 verdict precede argv shape.
- **A path head is walked as written**, anchored at the launch cwd: the kernel walks a `..` after the links before it and honours a trailing `/`, so a lexical fold would judge another file than `execve` reaches. Windows folds `..` itself and is handed an absolute path.
- **Arguments play no part.** An allowed target runs with any arguments, a denied one with none. `Admitted` holds only the judged program; a refusal is its `ExecDenial` alone. The caller owns argv, and no refusal records it.
- **A path key** matches the real path by equality, and a directory key by containment. Specificity decides nothing: an exclusion beats every allowance ([[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).
- **A link under an admitted directory to a file outside it admits nothing**, in the guard and both host kernel projections. Where a distribution links commands from `/usr/bin` to another root, `` `system `` names that root (`authority/grant/toolchains.rs`).
- **`` `any `` is every program, and names none**: `ExecAllow::Any` fills in for a `run` left out, so it makes nothing readable, and it has no negative form ([[design/grant|grant]]).
- **A bare key** means the file the decoding env's `PATH` finds, so a planted `/tmp/evil/rg` does not inherit ``allow: [run: [`name rg]]``. **A bare exclusion** means every file that the `PATH` finds, since a decoy in front would leave the real program to the next lookup, less those that the grant's programs may rewrite, the first apart. It also vetoes the name wherever it resolves: it stops an absolute `/bin/bash`, a symlink to it and a symlink `bash` to anything (`ExecRules::admits_name`); the kernel sees no link's name.
- **`` `bundled ``** is every tool ral bundles, allowed or denied, and no file: beside it `/bin/ls` is judged by the other rules alone.
- **A Windows extension hint is itself judged.** An admitted absent path head offers a suffixed spelling only where its probe is admitted and runnable.

## Running reads

**A program that runs must be readable.** After the exec table, `admit` asks what running reads (`ExecDenial::Read`): `ReadRegion::judge` over the read-region fold for a file, which vouches for the handle, and the image's read for a bundled tool. `admit_name` makes the same exec and read judgments at a failed walk's transcript, without minting a handle.

- **A host file** reads its real path. A grant reads what it, and the grants enclosing it, let run by path, directory or name (its run places, `ExecRules::places`): pairing looks down the stack, so an fs-only restriction nested under a grant that runs `cargo` leaves `cargo` readable, and a nested grant never makes anything readable by naming it in exec. Exclusions do not pair: an fs exclusion of a run place refuses running it, naming the exclusion.
- **A program that runs only through `every`** must be readable under fs.
- **A bundled tool** reads ral's binary, which only an fs exclusion withholds: an fs exclusion of ral's binary refuses every bundled tool; an exec exclusion of it leaves them alone. ral's binary is otherwise an ordinary file ([[invariants/rals-binary-is-an-ordinary-file|rals-binary-is-an-ordinary-file]]).

## ral runs the object it judged

**The launcher execs the judged file's real path, with the user's spelling as `argv[0]`** ([[invariants/a-launch-execs-the-path-it-judged|a-launch-execs-the-path-it-judged]]). A `#!` script reached through a link sees its real path as `$0`: the kernel hands the interpreter the exec path, not `argv[0]`. The window between judgment and `execve` is a declared limit ([[decisions/261013_the-image-is-not-pinned|the-image-is-not-pinned]]).

## The kernel holds the same evidence

**`check_exec` judges the program before the spawn; the kernel then holds the same table against programs the child starts itself, on macOS and Linux, within the declared limits** ([[invariants/the-kernel-admits-no-program-the-guard-refuses|the-kernel-admits-no-program-the-guard-refuses]]). Direct admission reads the live stack on every platform; `Command::prepare` folds it again when building a projection.

- **The rules are `ExecRules::for_kernel` of the stack's table, joined with live support.** Support is what a launch needs beyond the policy: carriers ([[decisions/261004_exec-carriers|exec-carriers]]) and the Linux dynamic linker. It yields to every exclusion on either axis, grants running and reading and never writing, and is computed for every projected launch. Scopes of bundled tools alone are dropped: the kernel's allowance type, `KernelAllow`, has none, and `for_kernel` leaves out a deny of `` `bundled ``.
- **macOS:** the Seatbelt profile renders every positive `process-exec` clause, then every negative one, and its fs section refuses running whatever it does not read. Depth grants no exception, so an exclusion wins as it does in the guard. The kernel sees no argv and no bundled tool's name ([[internals/seatbelt-profile|seatbelt-profile]]).
- **Linux hosts:** Landlock; see the next section.
- **Windows:** the AppContainer has no path-exec filter, so the guard stands alone and the gap between check and exec stays open ([[design/sandbox-limits|sandbox-limits]]).
- **Linux guest engines:** the trampoline enters Landlock below the jail. With no mounts to hold the read region, `ExecProjection::meet_read` combines that region with the exec table in one executable admission judgment ([[internals/the-guest|the-guest]]).

## The exec layer is lowered against the binds

**Landlock rules attach to host objects opened before bwrap starts, and a walk from a file inside the envelope meets only the inodes above it in the envelope.** So the bind plan, with its objects, is computed before the ruleset and passed to `landlock::build`: its roots, onto which a directory admission is lowered, and its planned deny masks, which no admission may reach from above ([[decisions/260906_landlock-exec-layer|landlock-exec-layer]]).

Landlock only allows, so each admitted directory is rendered *less* what the table excludes beneath it, over the tree as it stands at launch.

- **A directory admission `D`** puts a rule on `D` itself where some bind root's object lies at or above `D`, and a rule on every bind root whose object lies inside `D`: an alias (`/alias` bound to `/tools/sub` under `Dir(/tools)`) and a canonical sub-bind (a ceiling that reads only `/tools/sub`). Either way the walk from `/tools/sub/prog` meets `/tools/sub` and the envelope's own directories, never `/tools`, so a nested grant cannot widen reading by running `Dir(/tools)`.
- **An admitted file** is admitted as itself, opened without following a link at launch, so a file swapped in after the ruleset is built is refused.
- **Exclusions are subtracted along their spines** from each root, their positions read through the exclusion as matching reads them ([[invariants/an-exclusion-is-located-in-one-vocabulary|an-exclusion-is-located-in-one-vocabulary]]); an excluded directory is never entered, and what the table allows beneath it is admitted from the top.
- **A name veto walks only where the payload cannot write, now or after its own `chmod`.** Beneath the first directory it can write, a veto is advisory: listing current files there would exclude newly built programs. Where the walk applies, one inode rule admits the subtree whole only after a complete read of its relevant entries finds no vetoed file. A writability probe's I/O error cannot establish that proof.
- **An unsearched library is not walked for names.** `unsearched` (`core/src/authority/policy/exec.rs`) asks whether any layer of the stack holds the folder by a `Dir`. The meet of two exec tables keeps the narrower allowance, so it first makes a `Library` that the other holds by a `Dir` into a `Dir`: a ceiling that `GrantStack::slice_from` met down to one table still has the folder searched. Such a library is one rule, unless the table admits another directory within it: then it is listed, and that directory walked. In a guest the read places that join the table hold the same positions and start no search; a folder that `fs.read` names within a library is walked, which costs time alone.
- **A table admitting every program does not walk name vetoes.** On a host `Any` lowers to `/` under unrestricted fs or to the shown roots under restricted fs. With only name vetoes, the host needs no exec rules; in a guest the read half can still narrow executable admission.
- **Linker candidates are support**, admitted unless excluded, not before the table.
- **The walk asks the table alone about each directory and file**, so identity is the table's and the kernel ruleset agrees with the grant table and with macOS (`a_deny_blocks_each_entry_it_holds_and_no_other`, `core/src/authority/sandbox/linux/landlock/tests.rs`).

Where the layer differs from the guard by construction (a program created during a launch on an excluded path's spine, the envelope's private `/tmp`, hard links) is declared once in [[design/sandbox-limits|sandbox-limits]].

## A refused `execve` of a script says why

**The child holds no policy, and discovery cannot tell either, since it skips a script the user can write.** So once the start has failed the parent reads the `#!` line for diagnosis only, never as evidence, and asks the launch's own projection what withholds the interpreter (`interpreter_hint`): an exclusion on either axis first, then a missing exec allowance, then a missing read. An exclusion reads `its interpreter {c} is excluded by {scope}`, followed by the remedy a guard refusal of that exclusion gives. No dependency resolver is built, and no warrant record carries the interpreter.

## An exclusion is a guardrail, not a wall

**A copy of an excluded binary under another name is a different file.** It carries no trace of the refused name and an allowed directory admits it, in the guard and in the macOS profile alike. A program written into a writable, runnable folder, or a script fed to an admitted interpreter, is the same.

- **What holds is the containing OS boundary, not the name**: on a host the copy inherits the writer's projection; in a guest it inherits the jail and any projected exec layer ([[internals/the-guest|the-guest]]).
- **There is no write freeze.** A broad write that covers a run-admitted directory lets a child author programs there; where that directory is on the user's own `PATH`, the program later runs outside any sandbox. `edit-only` launched from `~` is the shipped case (`~/.local/bin`). On Linux, name vetoes beneath directories the payload can write are advisory to descendants ([[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]]).
- **`deputy_prefixes` reports the overlap** (`authority/policy/deputy.rs`): the live part of the meet of the runnable directories and the write region, each side folded as the guard folds it, so a directory wholly excluded on either side is dropped and each writable island under a runnable directory is named. It reports only where exec does not denote `t` and fs writes something restricted. It is a `deputy` check in an open `audit` trail ([[design/audit|audit]]), recorded by `Shell::audit_deputy_prefixes` at every run start, at grant entry and when a session layer is pushed. It reports rather than denies, and the rail surfaces only denied checks, so it shows only in a trail: `ral --audit --capabilities <profile> -c true` lists a profile's flagged folders.
