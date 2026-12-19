# Name resolution

**A bare command head resolves to its lexical binding, else its handler, else a PATH program; `^name` and a path head (`./tool`, `/usr/bin/tool`) always reach the external.** The rule and where it is enforced are [[invariants/a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program|a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program]].

## The three tiers

- **A binding** is anything in lexical scope: a user `let`, a prelude function, a core builtin that takes arguments (`$upper` is a first-class value). A binding shadows a command of the same name at every scope, and the choice reads no host state ([[decisions/260930_a-binding-shadows-a-command|a-binding-shadows-a-command]]).
- **A handler** is a name-keyed arm on the handler stack, or an argv builtin under it. A matched frame is lifted off for its body's extent, so a handler never reaches itself ([[internals/handler-dispatch|handler-dispatch]], [[design/effects-handlers|effects-handlers]]). A handler intercepts only a head no binding holds.
- **A program** is a bundled tool, re-exec'd as a child of ral's own image, or an executable found on `PATH` ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]). Its output becomes a value only at a binding ([[design/capture|capture]]).

`^name` and a path head skip the first two tiers and land on the third, whatever else installs under that spelling ([[design/exec|exec]]).

Control operators and `use` are not a layer of head names: they are grammar, recognised before resolution ([[design/control-operators|control-operators]]).

## Which tier a capability belongs in

**The tier follows from what the capability returns:** an effect that returns nothing structured is a program (`cp`, `rm`), a query answering with structure or touching shell state is a builtin, and anything expressible over values and thunks is a prelude binding. The argument is [[design/builtins|builtins]]. The crossing between bytes and values is not a tier: the `from-X` and `to-X` codecs name it ([[design/codecs|codecs]]).

See also [[design/exec|exec]], [[map/core/builtins|map: builtins]]; `docs/SPEC.md` §6.8, §14.
