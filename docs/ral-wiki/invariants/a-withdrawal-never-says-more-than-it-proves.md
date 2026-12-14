# A withdrawal never says more than it proves

**The user is told a folder is revoked only when that is proved — the device removed, the new grant stack no longer reading it, or the machine confirmed stopped; every weaker proof is reported with its limit.**

## Why

On macOS the hypervisor gives no evidence about handles the guest kernel obtained before the share was withdrawn, and on the host a profile may still grant a folder the user stopped sharing. Saying "revoked" in those cases would be false comfort, so the weaker proofs have their own wording.

## Where

- `Withdrawal::of` is exhaustive over `(Proof, stopped)` and yields `Revoked`, `Vacated` (no program holds it, macOS gives no confirmation) or `Reachable` (the stack still reads it) (`desktop/src/wire.rs`). `Withdrawn::{Removed, Vacated}` is the machine's proof (`vm-manager/src/machine.rs`).
- Pinned by `a_withdrawal_never_says_more_than_it_proves` and `an_ending_says_whether_the_machine_was_seen_to_stop` (`wire.rs`), and `a_withdrawn_folder_is_unread_only_where_the_new_stack_says_so` (`desktop/src/assistant/runtime.rs`).

## See also

[[decisions/261125_hot-shared-folders|hot-shared-folders]], [[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]].
