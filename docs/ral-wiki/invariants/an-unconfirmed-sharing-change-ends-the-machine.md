# An unconfirmed sharing change ends the machine

**A share is exposed on the host before the guest mounts it and withdrawn only after the guest certifies a non-lazy unmount; a sharing change that cannot be confirmed ends the machine, and every later call on it is refused.**

## Why

A withdrawal is a claim that nothing in the machine holds the folder. Only the guest's kernel knows: a non-lazy unmount succeeds only if nothing in its one mount namespace references the mount. A change that may or may not have happened leaves the claim unprovable, so the machine ends rather than guess.

## Where

- `Shares::mount` exposes, then asks the guest to mount; `Shares::unmount` asks the guest, and only on `Done` withdraws on the host. An unknown outcome, deadline, malformed reply or failed host withdrawal calls `end`, which latches `MachineEnd` for every later call (`vm-manager/src/shares.rs`; `MountError::Ended`, `UnmountError::Ended` in `machine.rs`).
- An app's change that ends so is a `FolderOutcome::Ended`, and the root that made it ends (`Agent::change_folders`, `exarch/src/agent/folder_host.rs`).
- The guest unmounts with empty flags, never `MNT_DETACH`, and answers `InDoubt` to anything unexpected (`ral-guest/src/folders.rs`).
- Pinned by `openvmm_exposes_before_mounting_and_unmounts_before_withdrawing`, `in_doubt_ends_the_machine_and_every_later_call_refuses_untouched` and `a_guest_that_hangs_up_ends_the_machine` (`shares.rs`).

## See also

[[decisions/261125_hot-shared-folders|hot-shared-folders]], [[internals/a-folder-change|a-folder-change]], [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]].
