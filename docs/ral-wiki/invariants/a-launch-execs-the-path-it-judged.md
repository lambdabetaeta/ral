# A launch execs the path it judged

**A program is exec'd by the real path the guard judged, never by its spelling, so a link retargeted after judgment cannot run another program.**

## Why

A spelling can change meaning between judgment and `execve`: an earlier pipeline stage retargets the link `./tools/build`. Execing the judged real path makes the judged file and the launched one the same; the spelling survives as `argv[0]`, and a script's `$0` is its real path. No descriptor pins the image, so a file replaced at the real name itself between judgment and `execve` runs: a declared limit, since its writer could have placed it before judgment ([[decisions/261013_the-image-is-not-pinned|the-image-is-not-pinned]]).

## Where

- `GrantStack::admit` judges a `Program::File { arg0, located }` (`core/src/authority/policy/exec.rs`); the launch is `ProgramImage::File { real, arg0 }` (`core/src/authority/sandbox/launch.rs`), built by `Command::prepare` (`core/src/shell/exec/command.rs`).
- Pinned by `a_link_retargeted_after_judgment_runs_the_file_judged` and `a_script_reached_through_a_link_sees_its_real_path` (`core/src/shell/exec/command/tests.rs`), and for a confined macOS launch `a_confined_launch_runs_the_file_judged_not_what_its_link_names_later` (`core/src/authority/sandbox/launch.rs`). The limit is pinned by `a_native_elf_replaced_at_its_name_after_admit_runs_the_replacement` (`core/src/shell/exec/command/tests.rs`).

## See also

[[internals/exec-judgment|exec-judgment]], [[invariants/nothing-launches-unjudged|nothing-launches-unjudged]].
