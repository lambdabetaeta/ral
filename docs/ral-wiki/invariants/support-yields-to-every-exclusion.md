# Support yields to every exclusion

**Carriers and the dynamic linker join the kernel's tables only as allowances no exclusion covers, and grant running and reading, never writing.**

## Why

Support exists only so that what the guard admitted can start. If it outranked an exclusion, an author's exclusion of an interpreter or a linker would be undone by the launch machinery. A file an exec or fs exclusion covers cannot be both run and read, so it serves no launch and is dropped.

## Where

- `live_support` computes the carriers of the launched file and of every allowed file, and on Linux the linkers, less every covered file (`core/src/authority/sandbox/projection.rs`); `KernelRules::with_support` joins them as allowances (`core/src/authority/policy/exec.rs`).
- Pinned by `the_kernel_rules_are_the_table_joined_with_its_support` (`core/src/authority/policy/exec.rs`) and `support_carries_no_interpreter_an_exclusion_covers` (`core/src/authority/sandbox/projection.rs`).

## See also

[[decisions/261004_exec-carriers|exec-carriers]], [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]].
