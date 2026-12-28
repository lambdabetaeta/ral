# No guest process learns the idle mark

**No unprivileged guest process ever sees the idle share or its mark, and no log or error contains the mark, since a process that learned it could forge a vacated withdrawal.**

## Why

On macOS a withdrawn slot is proved idle by staging it and finding the boot's random mark file. A process that knew the mark could plant it in a writable folder and make a still-shared folder look withdrawn.

## Where

- `IdleMark` has a private field and a `Debug` that prints no mark (`guest-abi/src/mounts.rs`); the host's idle-share errors name the directory, never the mark (`vm-manager/src/lifecycle.rs`).
- A share is staged only at `/run/ral/stage`, under the root-only `/run/ral`, and moved onto `/work/<name>`, so the idle share is never visible to an unprivileged process (`ral-guest/src/folders.rs`, `mount.rs`); the `ral-mounts` listener accepts host peers only (`ral-guest/src/init/mounts.rs`).
- Pinned by `the_stage_and_the_alias_are_root_only_and_work_is_not` (`ral-guest/src/mount.rs`).

## See also

[[decisions/261125_hot-shared-folders|hot-shared-folders]], [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]].
