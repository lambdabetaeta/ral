# What a layer lets write it lets read

**What a grant layer lets write, it lets read, in the guard and in both host kernels.**

## Why

A program can read back what it writes, so withholding the read confines nothing. If one enforcer withheld it, guard and kernel would disagree about one layer, and a child could read a folder ral refuses to read.

## Where

- Guard: `FsLayer::allows` yields a prefix for every operation at or below the one granted (`core/src/authority/policy/fs.rs`).
- Linux: `MountPlan::of` binds the read and write lists together (`core/src/authority/sandbox/linux/mount_plan.rs`). macOS: `emit_fs_restricted` allows `file-read*` over the read and write prefixes (`core/src/authority/sandbox/macos.rs`).
- Pinned by `a_stack_reads_what_it_runs_and_what_it_writes` (`core/src/authority/policy/lattice_tests.rs`), `a_reading_layer_does_not_write_and_a_writing_layer_reads` (`core/src/authority/policy/fs.rs`) and `mac_profile_reads_a_written_prefix_once` (`core/src/authority/sandbox/macos.rs`).

## See also

[[design/authority-tables|authority-tables]], [[internals/seatbelt-profile|seatbelt-profile]], [[internals/linux-envelope|linux-envelope]].
