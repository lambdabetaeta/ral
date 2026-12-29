# A deny's ancestors cannot move

**Every proper ancestor of a deny that lies within a write prefix, the prefix's root included, is frozen in its parent on every platform.**

- Only the ancestor's name in its parent is frozen. On Linux and macOS its entries can still be created, written and removed; on Windows too, where an open handle does the freezing, against every process and in readable places as well ([[invariants/held-folders-outlive-the-job|held-folders-outlive-the-job]]).
- A grant that writes a repo and denies `.git/config` therefore refuses `mv .git .git.bak`.

## Why

A deny names a path. A confined `mv` or `rm` of an ancestor carries the denied object to a name no deny covers. Within one envelope a mask follows its dentry, but the next launch and ral's own reads walk the old name, find nothing and mask nothing. Freezing the ancestors keeps the object at the name the deny holds.

## Where

- `pinned_dirs` (`core/src/path/render.rs`) is the set: every ancestor within a write prefix of every position a deny holds (its name's and its link target's), under each spelling. `FsProjection::rendered` (`core/src/authority/sandbox/projection.rs`) derives it for the Unix sandbox backends.
- macOS: `build_profile` (`core/src/authority/sandbox/macos.rs`) emits `(deny file-write-unlink (literal "<dir>"))` for each, after every allow; `literal`, never `subpath`, so entries stay mutable.
- Linux: `Layer::Spine` (`core/src/authority/sandbox/linux/mount_plan.rs`) binds each existing pinned directory, writable, onto its own name; a mountpoint refuses `rename` and `rmdir` with `EBUSY`. An absent pinned name gets no bind; one that resolves through a link refuses the launch.
- Windows: `hold` (`core/src/authority/sandbox/windows/hold.rs`) holds the folder of each denied place, and a denied folder, without sharing deletion; the folders above stay open with them.
- Tests: `a_denys_spine_cannot_be_moved_and_its_entries_stay_writable`, `rals_own_mv_and_rm_cannot_move_a_denys_spine` (`linux/tests/pin.rs`), `a_denys_spine_is_bound_onto_itself_between_the_binds_and_the_masks` (`linux/tests/render.rs`); `a_denys_ancestors_cannot_be_renamed_and_their_entries_stay_mutable` (`ral/tests/integration/assurance/capabilities.rs`, Linux and macOS); `no_folder_above_a_denied_file_can_be_renamed`, `no_folder_above_a_denied_file_can_be_deleted`, `what_is_denied_in_a_readable_place_stays_where_it_is` (`windows/tests.rs`).

## See also

[[internals/holding-a-deny|holding-a-deny]], [[internals/seatbelt-profile|seatbelt-profile]], [[internals/linux-envelope|linux-envelope]], [[decisions/261021_one-path|one-path]].
