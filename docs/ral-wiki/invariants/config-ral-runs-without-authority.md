# config.ral runs without authority

**exarch evaluates `config.ral` in a throwaway shell under a deny-all grant, so it can compute a value but perform no effect.**

## Why

A provider declaration decides where the agent's requests and key go, so a redirected endpoint is an exfiltration channel. The file is trusted by location ([[design/exarch-config-dir|exarch-config-dir]]) and still evaluated as if hostile: under a grant with every axis at its least it can reach nothing, and a throwaway shell keeps its bindings out of the agent's scope.

## Where

- `evaluate_no_authority` in `exarch/src/config.rs` decodes `GrantValue::deny_all()` (every axis at its least) and runs the source under that layer in a shell made for the purpose. The network policy file shares it (`exarch/src/net_policy.rs`).
- Pinned by `no_authority_grant_denies_exec` and `no_authority_grant_denies_the_current_executable` in `exarch/src/config.rs`.

## See also

[[design/providers|providers]], [[design/grant|grant]], [[design/two-enforcers|two-enforcers]].
