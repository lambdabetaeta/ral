# A function has fixed arity

**Every name with a first-class `$name` form takes a fixed number of value arguments: no variadic application and no defaulted parameter.**

## Why

- Under [[design/cbpv|call-by-push-value]] a function consumes a fixed sequence of values, so arity is part of its type; a variable count would leave a reified name's type undefined.
- Argv is for commands: an external or an argv builtin such as `echo` takes the words the call writes, is typed `[String] → Command`, and has no `$name` form. So `$name` exists exactly where an arity does ([[design/builtins|builtins]]). A handler arm receives its argv as one list ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- Fewer arguments than the arity is a partial application, refused wherever a producer is wanted, as when it is discarded ([[invariants/a-discarded-value-is-ready|a-discarded-value-is-ready]]). Arguments past the arity go to the block returned ([[design/types|types]]). Where the function is known to return none, the surplus is inferred but meets nothing, so one slip earns one diagnostic.
- Optionality is never a hole in an argument list: the caller supplies every argument, and the value may be a variant ([[invariants/absence-is-a-variant|absence-is-a-variant]]).

## Where

- `Decl::fixed_arity` (`core/src/typecheck/builtins.rs`) reads a builtin's arity off its scheme's curry spine, the one place any arity comes from. A call with a wrong number of arguments is `ArgumentCount` (T0011) for every head, builtin or not; the parameters' names are read off the arrows of its type, a builtin's from the usage line of its doc (`Decl::synopsis`).
- Pinned by `tests/reject/an-over-applied-builtin-gathers-into-its-last-list.ral` and `tests/reject/bare-cd-is-an-arity-error.ral`.

## See also

[[invariants/a-spread-fills-only-an-argv|a-spread-fills-only-an-argv]], [[design/builtins|builtins]], [[design/types|types]].
