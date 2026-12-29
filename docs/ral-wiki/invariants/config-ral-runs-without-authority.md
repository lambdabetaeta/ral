# config.ral runs without authority

**exarch evaluates each `config.ral`, global or a project's, in a throwaway shell under a grant that allows nothing, with what it prints thrown away, so it can compute a value but perform no effect.**

## Why

An agent may have written a project's file, and a declaration decides where the agent's requests and key go. The file holds only once trusted ([[design/exarch-config-dir|exarch-config-dir]]) and is still evaluated as if hostile: it reaches nothing but the system's own files, sees the common variables alone, puts nothing on the terminal, and its bindings stay out of the agent's scope.

## Where

- `evaluate_trusted` in `exarch/src/config.rs` makes a shell for the purpose in the file's folder, discards its output (`discard_output`, `core/src/shell/load.rs`) and runs the source under the default `Layer`. The network policy file shares it (`exarch/src/net_policy.rs`).
- A failure of it quotes none of the file, since a key may be written there by mistake: `LoadError::unquoted` (`core/src/shell/load.rs`), pinned by `a_broken_config_is_placed_and_never_quoted`.
- Pinned by `a_config_runs_no_program` in `exarch/src/config.rs`.

## See also

[[design/providers|providers]], [[design/grant|grant]], [[design/two-enforcers|two-enforcers]].
