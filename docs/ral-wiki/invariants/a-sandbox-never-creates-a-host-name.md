# A sandbox never creates a host name

**Building an envelope leaves the host filesystem unchanged: a deny of a name that does not exist mounts nothing.**

- An existing directory is masked by an empty `0000` tmpfs, an existing non-directory by a read-only bind of `/dev/null`, a symlink at its resolved target; an absent name by nothing.
- The absent name is then held by ral's in-process guard alone ([[internals/holding-a-deny|holding-a-deny]]).

## Why

bwrap has no negative path rule: a deny is a mount laid over the denied name, and a mount needs a mountpoint, which bwrap creates when the name is absent. The envelope's writable binds are identity binds of real host directories, so that creation lands on the host disk. Under a read-only bind it fails with `EROFS` and kills the envelope before the command runs. Under a writable bind it succeeds, and `deny: ['cwd:/.env']` leaves an `.env` directory in the user's tree, which the user's own tools can then never write: the deny performs the act it forbids.

## Where

- `DenyMask::of(None)` is `LeftAbsent`, which renders nothing; `Bind::pin` binds no absent pinned name (`core/src/authority/sandbox/linux/shown.rs`).
- Tests: `an_absent_deny_is_never_mounted_over` (`linux/tests/render.rs`); `building_an_envelope_never_creates_a_denied_name_on_the_host` (`linux/tests/spawn.rs`, spawning a real envelope).

## See also

[[decisions/260905_an-envelope-does-not-touch-the-host|an-envelope-does-not-touch-the-host]], [[design/sandbox-limits|sandbox-limits]].
