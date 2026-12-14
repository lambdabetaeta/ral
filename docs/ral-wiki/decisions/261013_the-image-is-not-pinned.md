---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [Program, Command::prepare, ProgramLaunch::Contained, Binds, build, admit_exec, KernelRules::allowed_files]
---

# The image is not pinned

**The launcher execs the real path the guard judged and pins no descriptor on the image; the window between judgment and `execve` is a declared limit, subsumed by pre-placement: any writer who could swap the file could have placed it before judgment.** The kernel layer (Landlock or Seatbelt) judges the object at `execve`; that a launch execs the judged real path, never the spelling, is [[invariants/a-launch-execs-the-path-it-judged|a-launch-execs-the-path-it-judged]].

## Context

An image pin opens the image `O_PATH` before judgment and execs `/proc/self/fd/N`, the trampoline re-opening it on the envelope's mount. The kernel's `#!` protocol hands the interpreter the exec path, not `argv[0]`, as the script's name, so:

- `$0` is a `/proc/self/fd/N` path, and `dirname "$0"` yields `/proc/self/fd`;
- a script that finds its data beside `$0` finds none (`jq -s` with no files then reads the terminal forever);
- the script inherits a descriptor on itself.

What a pin guarantees is "the object run is the object judged" against a writer who changes what the judged real path `R` resolves to between judgment and `execve`. That writer must be able to write `R` or a directory on its path.

## Decision

**Pre-placement reproduces every swap.** A writer who can change `R`'s resolution after judgment can build a plain file at `R` before it. The frozen allowance is a real path, so the guard admits the file on the same terms, and it can carry any `#!`, copy any readable binary, or be a wrapper `#!/bin/sh\nexec R'`. The one shape needing the wrapper, a swap to a symlink aimed at an `R'` the writer cannot reproduce, is covered per launch mode:

- **No exec opinion** (the plain shell, every fs-only grant): every object at every path is admitted, so no swap changes a verdict.
- **Confined, exec restricted.** Landlock judges the inode `execve` meets: a symlink swap to a refused `R'` is `EACCES`; a plain-file swap is pre-placement; a copy of a refused binary under `R`'s name is the declared limit that a copy escapes a veto. Before the envelope exists `Binds::open` opens `R` without following links, so a swap in that window refuses the launch. `admit_exec` opens every `KernelRules::allowed_files` entry and every lowered directory by handle, so a file swapped in after the ruleset is built is refused.
- **Landlock needs no image admission.** Every shape that admits the launched file in the guard reaches the kernel through `KernelRules`: an absolute key and a bare name are files, a directory key is lowered onto the bind roots, `Any` is every bind root, carriers join as files. `build` takes no image.
- **Guest jail, exec restricted.** There is no kernel exec layer and an admitted program's children are unchecked, so a pre-placed wrapper runs anything and the swap adds nothing ([[internals/the-guest|the-guest]]).
- **No Landlock**: a restricting exec grant is refused, so no case is left.

The model already declares "writing meets running" ([[design/sandbox-limits|sandbox-limits]]): a writer on `R`'s path controls `R`. What a pin adds is atomicity, a diagnostic nicety, not a security property.

**What stays:**

- **Exec the judged real path, never the spelling.** Pre-placement cannot reproduce this: `./tools/build`, a link to an admitted file, retargeted after judgment by a writer of `tools/`. Exec by spelling would follow the new target; placing a file at the link's location beforehand fails, because that location is not admitted.
- **The user's spelling as `argv[0]`** for native images; a script's `$0` is its real path.
- **The boot pins on ral's own binary and on bwrap** guard the enforcers against a swapped build mid-session, a different property ([[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]]).
- **The envelope mounts by handle** ([[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]]); the image keeps its bind, opened without following links.

## Rejected

- **A descriptor pin on the image.** It breaks every lexical `$0` idiom, leaks a descriptor into the program, and closes a window whose contents pre-placement already gives away.

## Consequences

- Every `#!` script sees its real path as `$0`, so `dirname "$0"`, `${0:a:h}` and `BASH_SOURCE` work; no program inherits a descriptor on its own image.
- A masked image is refused by the kernel (an unopenable device node, `EACCES`, 126) and a hidden one is absent (`ENOENT`, 127).
- Carrier support is computed from the shebang at judgment, so a file rewritten before `execve` to need another interpreter is refused by Landlock with the "not admitted" hint. Pre-placement gives the same support, so no authority is involved.
- A `dir` allowance over `/usr/bin` admits none of the coreutils where uutils makes `/usr/bin/<tool>` a link to a multi-call image: ral judges the real path and Landlock the inode. Admit such tools by `` `name `` or real path.

## Where

- `core/src/authority/policy/exec.rs`: `Program`, `KernelRules::allowed_files`.
- `core/src/shell/exec/command.rs`: `Command::prepare`.
- `core/src/authority/sandbox/launch.rs`: `ProgramLaunch::Contained`, which carries the image the Windows token must load.
- `core/src/authority/sandbox/linux/shown.rs`: `Binds::open`.
- `core/src/authority/sandbox/linux/landlock.rs`: `build`, `admit_exec`.
- Tests: `core/src/shell/exec/command/tests.rs`, `ral/tests/integration/assurance/script_name.rs`.
