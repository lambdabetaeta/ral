# The exec argv is words

**Only words cross into `execve(2)`: the shapes that are not words are declared once, and both the checker and the spawn read that one declaration.**

A program takes the heads of the kind `scalar`, as interpolation and redirects do: `()`, a list, a map or record, a tagged value, a block or native, a handle and bytes are refused. Inside the shell every value but `()` renders, so `echo`, a handler arm over it and the trail take every shape (`echo [a: 1]` prints a map). Checker and machine both read the argv row's `ArgvAdmits` rule: a guest's `apt` takes words.

## Why

A second statement of the refused set would drift until a user met one refusal and not the other. One wildcard-free match makes a new shape earn a verdict for both sides at once, and the static error and the pre-spawn error give the same remedy. The checker refuses only a resolved type of a refused shape (T0057), never a type variable or a spread; what the type does not say, the spawn refuses at run time.

## Where

- `RefusedArg::of_head` (`core/src/ty/exec_arg.rs`), a wildcard-free match on a `Head`, is the declaration; `a_word_is_a_scalar` holds it to the kind.
- A base command is judged by `check_base_argv` from its row's `ArgvAdmits` rule, which the machine calls before the call's redirects open, for the builtin and an arm over it alike.
- The spawn reads it in `check_argv` (`core/src/shell/exec/command.rs`) through `Value::heads`; the checker in `check_gates_and_errors` (`core/src/typecheck/generate.rs`) through `inspect_ty_head`.
- Pinned by `handled_external_keeps_its_gate_and_hint_after_scope_exit` (`core/src/typecheck/generate/call.rs`): a handled external keeps its gate, and the hint names the handler.

## See also

[[design/exec|exec]], [[decisions/260812_exec-boundary-gated-statically|exec-boundary-gated-statically]], [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]]
