# Shared folders are disjoint

**No two folders shared at the same time may be equal or nested, under any spelling of their paths.**

## Why

A hypervisor opens a share by path. If a new root lay inside a shared one, the guest could write a component of the new root's path, such as a symlink, and redirect the share. Disjointness leaves no component of a new root's path writable by the guest when it is opened.

## Where

- `Folder::clear_of` refuses a root equal to, inside or around any live one, and `Folder::meets` answers the same question; both compare with `RealPath::contains_folded`, which folds every spelling some filesystem takes for one name (`exarch/src/vm.rs`, `core/src/path/identity.rs`).
- Callers: `exarch::vm::opening_folders` for the opening folders (`exarch/src/vm.rs`) and `Shares::judge` for a hot-added one (`desktop/src/assistant/ground.rs`).
- Pinned by `a_root_equal_to_inside_or_around_a_shared_one_is_refused` (`exarch/src/vm.rs`).

## See also

[[decisions/261125_hot-shared-folders|hot-shared-folders]], [[internals/a-folder-change|a-folder-change]], [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]].
