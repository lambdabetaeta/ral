# ral's binary is an ordinary file

**ral's own binary gets no exemption from a grant: it runs exactly where the exec table admits it, in the guard and the kernel alike, and a confined descendant cannot reach it as `/proc/self/exe`.**

## Why

An exemption would let any admitted shell start a nested ral that boots with no stack, shedding every rule only the guard enforces. A byte-identical copy is a different file, admitted only by its own name. A bundled tool runs ral's image, so it needs only that the image is readable: an fs exclusion of ral's binary refuses every bundled tool, an exec exclusion leaves them alone. exarch relies on it to exclude its own binary ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).

## Where

- `GrantStack::admit` judges ral's binary as any file; only a bundled tool is judged by `tool_read` (`core/src/authority/policy/exec.rs`). The kernel renders it as any file (Landlock's allowed files, Seatbelt `process-exec` literals).
- Pinned on Linux by `ral_runs_only_where_the_table_admits_it` and `a_descendant_cannot_start_ral` (`core/src/authority/sandbox/linux/tests/exec.rs`); on macOS by `mac_profile_admits_ral_only_where_the_policy_names_it` (`core/src/authority/sandbox/macos.rs`).
- Declared limit: the Linux launcher pins under an unrestricted exec ([[design/sandbox-limits|sandbox-limits]]).

## See also

[[design/authority-tables|authority-tables]], [[invariants/ral-is-one-executable|ral-is-one-executable]].
