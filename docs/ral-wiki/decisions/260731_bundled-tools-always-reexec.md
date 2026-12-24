---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [serve_bundled_tool, Role::BundledTool, uutils::serve, seed_host_env]
---

# Bundled tools always run as re-exec'd children

**A bundled tool always runs as a re-exec'd child of ral's own image; the parent never runs a tool's entry point in process.** Every bundled coreutils, diffutils and ripgrep invocation is `ral --ral-bundled-tool <tool>` through the same build, confine, spawn and wait path as a host executable.

## Context

- **A bundled tool is a child process like any external**, so one launch path gives it the pipes, failures, audit and confinement of any external. The tools are linked into the one binary ([[invariants/ral-is-one-executable|ral-is-one-executable]]), and the child is that binary under a role.
- **The tools read and write process-global state**: the libc handles, the environment, the working directory and uucore's exit-code cell. ral keeps cwd and environment on the shell, not the process, so installing them in the parent to call a tool is sound only inside an isolated child.
- **An in-process placement for the clean-terminal case needed a gate** over exactly that state: terminal stdio, no redirects, no environment overrides, no divergence of the logical and process cwd, no sandbox projection. The environment conjunct could never hold in a booted shell: boot seeds the overrides with values that disagree with the process environment by construction (`SHLVL` is incremented, the `OS_*` facts are compile-time) ([[decisions/261005_ambient-reads-are-builtins|ambient-reads-are-builtins]]). A loosened gate would need a semantic exemption list, for a path only tests could reach.

## Decision

- **Every bundled invocation is a child**: it is vetted, built, confined and spawned under the canonical group placement, reaped, and its end classified, exactly as a host file is. Only the image differs.
- **The entry is a role of ral's own binary.** The role's flag is the first argument and the tool's name the second; the tool runs in a process of its own, which is where uucore's process-global exit-code cell is read.
- **The process that runs a tool has the tool's name as `argv[0]`**, which uucore takes for the name in diagnostics and usage lines. The parent gives it to the direct child and, under a grant, to the trampoline (bwrap's `--argv0` on Linux), since there the tool runs with no `execve` of its own.
- **The parent never runs third-party tool code**, so its descriptors, environment, cwd and panic state are never exposed to a tool.

## Rejected

- **An inline placement beside the child path**, admitted by the gate above. The gate could not hold in a booted shell, and the mutex, panic isolation and cwd save-and-restore it required guarded only unreachable code.
- **Loosening the gate to an agreement check** between the overrides and the process environment: `SHLVL` and `OS_*` disagree by construction.
- **A worker pool or daemon** to spare Windows its process creation: it needs handle passing for stdio, per-job cwd, environment and confinement, Job Object cancellation and a reset of uucore's globals, more protocol than the cost it saves.

## Consequences

- One placement serves every standalone command and pipeline stage; there is no second path whose confinement needs separate argument.
- The process-creation cost the inline path would have avoided on Windows is paid on every invocation.

## Where

`core/src/invocation.rs` (`serve_bundled_tool`), `core/src/role.rs` (`Role::BundledTool`, flag `--ral-bundled-tool`), `core/src/uutils.rs` (`serve`), `core/src/shell/boot.rs` (`seed_host_env`).
