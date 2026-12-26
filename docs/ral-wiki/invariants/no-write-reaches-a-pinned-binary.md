# No write reaches a pinned binary

**ral refuses every write onto a pinned launcher binary, judged by inode, before any grant is consulted.**

## Why

ral's own image and, on Linux, every bwrap on `PATH` are pinned at boot; a session that rewrites either poisons every later launch. A confined child is stopped by a read-only bind, ral itself by this check. It precedes the stack because a stack with no `fs` opinion admits everything, exactly the case to catch. It is by inode, so a hard link is caught too; a rename over the name is a write to the directory, which the grant judges.

## Where

- `GrantStack::refusal_fs` returns `Refused::Guarded` for a write whose leaf `Baseline::protected` holds, before folding the stack (`core/src/authority/policy/fs.rs`); the pinned set is `protected_images` (`core/src/authority/sandbox.rs`).
- Pinned by `a_write_onto_a_pinned_binary_is_guarded_before_any_grant_is_consulted` (`core/src/authority/guard/enforce/tests.rs`).

## See also

[[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]], [[internals/linux-envelope|linux-envelope]].
