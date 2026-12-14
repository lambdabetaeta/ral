# The envelope binary is pinned at boot

**bwrap is chosen once at boot from the starting PATH and every launch execs it by descriptor, never by name.**

- Only the absolute entries of the `PATH` ral started with are searched, as directories, before any shell exists.
- The pin is a close-on-exec descriptor on the boot inode; a `PATH` override or a replace-by-rename at the pinned path cannot reach it.
- Inside every envelope the pinned inode is read-only at the name it holds now: a write meets `EROFS`, a hard link `EXDEV`, a rename or unlink `EBUSY`. ral's own writes are refused by the guard ([[invariants/no-write-reaches-a-pinned-binary|no-write-reaches-a-pinned-binary]]).
- A host with no bwrap refuses every launch that needs one (`UnavailableFailure::MissingBootPin`).

## Why

bwrap runs before any confinement, and at spawn the only environment in scope is the payload's: exec by name would let a `within [env: [:, PATH: …]]`, or a binary planted earlier on `PATH`, run in its place. bwrap is the stated exception of [[invariants/ral-is-one-executable|ral-is-one-executable]]. A writer of the pinned inode other than a confined child (another same-uid process, a later session) is a declared limit ([[design/sandbox-limits|sandbox-limits]]).

## Where

- `pin_envelope` (`core/src/authority/sandbox/linux.rs`), called from `sandbox::pin` at boot, keeps the result as a `reexec::Pinned`; `envelope()` reports its absence.
- `Pinned::command` (`core/src/authority/sandbox/reexec.rs`) execs `/proc/self/fd/<N>`.
- `Binds::open` (`linux/shown.rs`, `pinned`) lends bwrap's and ral's pins as `Layer::Over` read-only binds at `Pinned::names`, after the projection's binds and before the masks. An unlinked pin has no name and gets no bind.
- Tests (`linux/tests/render.rs`): `the_launcher_is_the_pinned_envelope_and_never_a_name`, `the_envelope_binary_is_read_only_inside_every_envelope`; `linux/tests/trampoline.rs`: `a_pinned_binary_inside_a_writable_prefix_is_locked`.

## See also

[[internals/linux-envelope|linux-envelope]], [[internals/confined-launch|confined-launch]], [[decisions/261006_the-envelope-mounts-by-handle|the-envelope-mounts-by-handle]].
