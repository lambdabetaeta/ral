# config.ral runs without authority

**exarch evaluates `config.ral` in a throwaway shell under a deny-all grant, so it can compute a value but perform no effect.**

## Why

A provider declaration decides where the agent's requests and key go, so a redirected endpoint is an exfiltration channel. The file is trusted by location ([[design/exarch-config-dir|exarch-config-dir]]) and still evaluated as if hostile: under a grant with every axis at its least it can reach nothing, and a throwaway shell keeps its bindings out of the agent's scope.

## Where

- `evaluate_trusted` in `exarch/src/config.rs` makes a shell for the purpose, freezes `Grant::deny_all()` (every axis at its least) and runs the source under that layer. The network policy file shares it (`exarch/src/net_policy.rs`).
- A failure of it quotes none of the file, since a key may be written there by mistake: `LoadError::unquoted` (`core/src/shell/load.rs`), pinned by `a_broken_config_is_placed_and_never_quoted`.
- Pinned by `a_config_runs_no_program` in `exarch/src/config.rs`.

## See also

[[design/providers|providers]], [[design/grant|grant]], [[design/two-enforcers|two-enforcers]].
