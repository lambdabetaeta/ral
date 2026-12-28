# A withdrawal never says more than it proves

**The user is told a folder is revoked only when that is proved — the device removed, the new grant stack reading neither it nor anything in it, or the machine confirmed stopped; every weaker proof is reported with its limit.**

## Why

On macOS the hypervisor gives no evidence about handles the guest kernel obtained before the share was withdrawn, and on the host a profile may still grant a folder the user stopped sharing. Saying "revoked" in those cases would be false comfort, so the weaker proofs have their own wording.

## Where

- A withdrawn folder that is still `Reachable` keeps a chip of its own, marked "still reachable" with the whole `say` as its title (`chips` in `desktop/ui/js/folders.js`); `a withdrawn folder the session can still read keeps a chip until it is shared again` pins it (`ui/tests/folders_test.ts`).
- `Proof::{Gone, Vacated, Readable}` is recorded with each sharing (`exarch/src/record.rs`); `Shares::withdraw` takes it from the machine's `WithdrawalProof::{Removed, Vacated}`, or from the rebound stack, by `ReadRegion::reaches` (`exarch/src/folders.rs`, `core/src/authority/policy/fs.rs`). The agent's brief calls a `Readable` folder still readable, not gone (`exarch/src/folders/brief.rs`). `Withdrawal::of` is exhaustive over `(Proof, stopped)` and yields `Revoked`, `Vacated` (no program holds it, macOS gives no confirmation) or `Reachable` (the stack still reads it) (`desktop/src/page/messages.rs`).
- Pinned by `a_withdrawal_never_says_more_than_it_proves` and `an_ending_says_whether_the_machine_was_seen_to_stop` (`page/messages.rs`), and `a_withdrawn_folder_is_unread_only_where_the_new_stack_says_so`, `what_can_still_be_read_is_not_called_gone` (`exarch/src/folders/brief.rs`) and `a_folder_is_taken_back_only_on_the_machines_word` (`exarch/src/folders.rs`).

## See also

[[decisions/261125_hot-shared-folders|hot-shared-folders]], [[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]], [[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]].
