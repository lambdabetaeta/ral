---
status: active
verified_at_commit: 9d8a10b1e
verified_at_date: 2026-12-19
anchors: [carriers, trusted_real, system_only, mutable_by, accessat, live_support, KernelRules::with_support, interpreter_hint]
---

# Carriers are support

**A carrier is what `execve` forwards to before a program's code runs; it is
admitted only on bytes the payload's uid cannot author, as support that every
exclusion beats.**

## Context

`execve` of a `#!` script first executes the script's interpreter, and of a
dynamic binary first reads its linker. Both kernels check the interpreter,
so a script the in-process guard admits dies in the kernel unless
the kernel's table also admits what it forwards to. The guard never consults
carriers: it judges the head the author named.

## Decision

- **A carrier is a file `execve` forwards to**: a script's interpreter, up to
  four hops, and on macOS the system's root-owned shims (`/bin/sh` to the
  shell `/private/var/select/sh` names; a `/usr/bin` stub to its tool in the
  developer directory read from the root-owned `xcode_select_link`, never from
  `DEVELOPER_DIR`). On Linux the dynamic linkers are support of the same kind.
- **A carrier is vetted for the uid that runs the payload.** The walk vets
  every held object, both for the program naming a hop and for the hop itself.
  A symlink must have a different owner. Linux uses a conservative mode-bit
  bound on the held object, on host and guest alike. On Linux a missing
  descriptor or a failed probe withholds support. macOS checks access by
  name with an identity check, because Darwin's ACLs are not bounded by mode
  bits.
- **A carrier is support, not an allowance the author wrote.** The kernel's
  table is the grant's table joined with the live support, as evidence at every
  subject, and support is computed after exclusions: a file that an exec
  exclusion or an fs exclusion covers is never support, because a file that
  cannot be both run and read serves no launch
  ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]).
  Support grants running and reading, never writing. The algebra is
  [[design/authority-tables|authority-tables]].
- **The shebang grammar is the kernels', narrowed.** The `#!` line must end
  within the first 256 bytes (Linux) or 512 (macOS); macOS also ends it at a
  `#`, and Linux where the file ends. Leading blanks are skipped, the interpreter runs to the next blank, and
  it must be absolute. Only the interpreter is kept; any other shape carries
  nothing.
- **A refused interpreter is worded by the parent.** The parent reads the
  `#!` line of the launched file through its judged handle and, when an
  exclusion covers the interpreter, says which one; the confined child holds no
  policy and opens nothing.
- **The platform asks nothing further of exec.** macOS needs no `process-exec`
  on its loader or on Rosetta's runtime, which is only read; Linux needs
  `Execute` on the ELF linker of every dynamic binary, which is why linkers are
  support.

## Rejected

- **Ranking a carrier between a directory rule and an exact rule.** It lets a
  carrier reopen an excluded directory. Support yields to every exclusion
  instead ([[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]]).
- **Following `env`.** `#!/usr/bin/env X` carries `env`; `X` needs its own
  allowance. Following it would read `PATH`, which the confined code controls.
- **Following what a program chooses to exec** (`cc` to `cc1`, `clang` to
  `ld`, git's helpers). No header names these, so they are not forwarding;
  toolchains are grant data, carried by the `system` selector.
- **Trusting any interpreter an admitted script names.** The script's author
  could name any binary.

## Consequences

- The layer gates which paths may be `execve`d, never which code runs: an
  allowed interpreter runs any script it can read, and on Linux the admitted
  linker runs any readable binary handed to it.
- Landlock subtracts an exclusion inside an allowed directory only over the
  tree at launch, so a program added there afterwards is refused until the
  next launch ([[decisions/260906_landlock-exec-layer|landlock-exec-layer]]).
- The kernel cannot see argv, so a program's allowance admits all its
  arguments there. Windows has no kernel exec layer.

## Where

- `core/src/authority/sandbox/carriers.rs`: `carriers`, `trusted_real`,
  `system_only`, `linkers`; Linux uses `mutable_by` (`core/src/path/handle/linux.rs`)
  for ral's own euid, which in a guest is the commands' too; macOS uses `accessat`.
- `core/src/authority/sandbox/projection.rs`: `live_support` computes the
  support less every exclusion; the projection joins it with
  `KernelRules::with_support` (`core/src/authority/policy/exec.rs`) and into
  the read region.
- `core/src/path/shebang.rs`: the `#!` grammar.
- `interpreter_of` (`core/src/authority/sandbox/launch.rs`), `interpreter_hint`
  (`core/src/authority/sandbox/diag.rs`).
