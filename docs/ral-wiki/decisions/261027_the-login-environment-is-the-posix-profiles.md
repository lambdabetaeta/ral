---
status: active
verified_at_commit: 8d3278948
verified_at_date: 2026-12-24
anchors: [adopt_posix_profile, adopts_login_env, Role::EnvReport, changes, ChildLimits]
---

# The login environment is the POSIX profiles

**A Unix interactive login adopts the environment `/bin/sh -l` builds from `/etc/profile` and `~/.profile`, then sources the rc; ral has no profile of its own.**

## Context

- A login shell must inherit the environment the user's other programs see, and that environment is written in the POSIX profiles.
- ral-specific configuration already has a home: `$XDG_CONFIG_HOME/ral/rc` or `~/.ralrc`.

## Decision

- **Adoption runs a helper and diffs the result.** New and changed variables are set, removed ones unset; `SHLVL`, `PWD`, `OLDPWD` and `_` stay ral's own.
- **A failing helper never leaves the user without a shell**: a broken, exiting or missing profile warns and keeps the environment ral started with.
- The helper is `/bin/sh -l` exec'ing this binary, by its canonical path (bypassing a `ral-sh` link), in the role `--ral-env-report`. The report goes to an unnamed file on fd 3, read after the helper exits, so a background job inheriting the descriptor cannot hold ral waiting for end of file. ral ignores SIGINT and SIGQUIT from then until the REPL takes its signals over, so a second Ctrl-C does not end the login; the helper resets both. Adoption precedes every thread.
- It runs only for an interactive login with the rc enabled: `--norc` or `--noprofile` skips adoption and the rc, and batch runs and Windows adopt nothing.
- **Only the environment crosses.** A `umask` or resource limit set in `~/.profile` dies with the helper; the rc's `umask:` and `limits:` set them for ral (`limits:` governs children only, and a grant's limits still win). The rc's `env:` sets environment entries only, with lexical values under `bindings:`.

## Rejected

- **`/etc/ral/profile` and `~/.ral_profile`:** split environment setup between ral and the POSIX file every other program already reads.
- **Reading `~/.zprofile` or `~/.bashrc`:** those belong to other shells.
- **Replacing ral with the helper:** a broken profile would leave no shell.

## Where

- `adopt_posix_profile` (`ral/src/login.rs`) applies `changes`; `InteractiveOpts::adopts_login_env` (`ral/src/cli.rs`) decides when it runs.
- `changes`, the diff, and the helper's report, a list of names and values as a `Datum`: `core/src/host/login_env.rs`; the helper's role is `Role::EnvReport` (`core/src/role.rs`).
- `ChildLimits` (`core/src/process/limits.rs`) is what the rc's `limits:` sets.
