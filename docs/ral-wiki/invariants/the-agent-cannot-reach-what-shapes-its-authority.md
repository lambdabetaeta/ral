# The agent cannot reach what shapes its authority

**Wherever a session's filesystem access is restricted, every restrict file and every provider credential file is denied in a layer of its own, and wherever exec is restricted a further layer excludes exarch's own binary.**

## Why

- A restrict file the agent can edit is a grant the agent can rewrite; a credential file under a readable state home is a key one `cat` away; exarch's own binary, run in the sandbox, starts an unconfined agent.
- The host pushes these exclusions after composition, in layers of their own, so no profile can omit them, no `--extend` can widen past them, and a child's layer only narrows beneath them ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).
- The deny names files, not directories, so the config home's `AGENTS.md` and skills stay readable ([[design/exarch-config-dir|exarch-config-dir]]).
- Exceptions follow from leaving an unrestricted axis unconfined: an `--extend` file is not denied, and a restrict file is editable when the stack's fs is unrestricted. Other limits: [[design/sandbox-limits|sandbox-limits]].

## Where

- `secure_host_stack_with` in `exarch/src/policy.rs` pushes `deny_layer(restricts)` and `deny_layer(credentials)` unless the stack's fs is unrestricted, then `self_layer(own)` unless its exec is unrestricted. `provider::credential_files` names the credential files of every product.
- `PolicyFailure::OwnBinaryUnpinned` refuses to compose when exec is restricted and the binary is not pinned at boot.
- Pinned in `exarch/src/policy.rs` by `an_fs_restricting_restrict_file_denies_writes_to_itself`, `the_self_layer_excludes_only_the_supplied_binary` and `an_unpinned_reasonable_session_refuses_to_compose`; in `exarch/tests/integration/policy.rs` by `the_credential_layer_follows_an_fs_restriction`, `no_attenuated_profile_can_read_a_credential_file` and `a_restrict_file_is_refused_by_the_fs_guard_under_either_spelling`.

## See also

[[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]] (the in-process half), [[map/exarch/policy|policy]], [[design/grant|grant]].
