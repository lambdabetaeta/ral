# The envelope binary is pinned at boot

**Every bwrap on the starting PATH is pinned at boot; a launch execs, by descriptor and never by name, one that its grant's programs cannot write.**

- Only the absolute entries of the `PATH` ral started with are searched, as directories, before any shell exists.
- Those the starting folder did not choose (neither found in it nor reached through it) rank first, then `PATH` order. A launch takes the first whose position, and every position its walk passed, lie in no write prefix of its grant. A grant that writes everywhere confines nothing by paths and takes the first. Where every one is passed over the launch is refused, naming them (`UnavailableFailure::WritableBwrap`).
- A launch judges by its own grant's writes alone: one found in the starting folder, under a grant that does not write there, is taken when none ranks before it.
- Each pin is probed when a launch first takes it, and its answer is kept.
- The pin is a close-on-exec descriptor on the boot inode; a `PATH` override or a replace-by-rename at the pinned path cannot reach it.
- Inside every envelope each pinned bwrap, chosen or not, is read-only at the name it holds now and at every other name the envelope shows that object, so that a grant's spelling does not matter: a write meets `EROFS`, a hard link `EXDEV`, a rename or unlink `EBUSY`. ral's own writes to any of them are refused by the guard ([[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]]).
- A host with no bwrap refuses every launch that needs one (`UnavailableFailure::MissingBootPin`).

## Why

bwrap runs before any confinement, and at spawn the only environment in scope is the payload's: exec by name would let a `within [env: [:, PATH: …]]`, or a binary planted earlier on `PATH`, run in its place. bwrap is the stated exception of [[invariants/ral-is-one-executable|ral-is-one-executable]]. A writer of the pinned inode by other means (another same-uid process, a later session, a hard link that the user made inside a write path) is a declared limit ([[design/sandbox-limits|sandbox-limits]]).

## Where

- `pin_bwrap` (`core/src/authority/sandbox/linux.rs`), called from `sandbox::pin` at boot, keeps each as a `reexec::Pinned`; `bwrap_for` chooses one for a launch, `bwraps` are all guarded.
- `chosen_in` (same file) judges a pin's walk against a folder, for the ranking and the choice alike.
- `Pinned::command` (`core/src/authority/sandbox/reexec.rs`) execs `/proc/self/fd/<N>`.
- `Binds::open` (`linux/mount_plan.rs`, `pinned`) lends every bwrap's pin and ral's as `Layer::Over` read-only binds at each name `Binds::names` gives for `Pinned::names`, after the projection's binds and before the masks. An unlinked pin has no name and gets no bind.
- Tests (`linux/tests/render.rs`): `the_launcher_is_the_pinned_bwrap`, `every_bind_is_a_handle_by_slot_in_layer_order`; `linux/tests/trampoline.rs`: `a_pinned_binary_inside_a_writable_prefix_is_locked`, `a_pin_is_locked_at_every_name_that_shows_it`; `ral/tests/integration/assurance/capabilities.rs`: `a_bwrap_the_grant_can_write_is_not_run`.

## See also

[[internals/linux-envelope|linux-envelope]], [[internals/confined-launch|confined-launch]], [[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]].
