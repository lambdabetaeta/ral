# Name resolution

**A bare head tries bindings, handlers and programs in order; a `^` head, which a path head is short for, goes straight to program lookup.** The rule and where it is enforced are [[invariants/a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program|a-bare-head-resolves-to-a-binding-then-a-handler-then-a-program]].

## The three tiers

- **A binding** is anything in lexical scope: a user `let`, a prelude function, a core builtin that takes arguments (`$upper` is a first-class value). A binding shadows a command of the same name at every scope, and the choice reads no host state ([[decisions/260930_a-binding-shadows-a-command|a-binding-shadows-a-command]]).
- **A handler** comes from the nearest visible frame with a named arm or an eligible catch-all. Within a frame the named arm wins; catch-alls skip names declared as argv builtins. If no frame matches, use the argv builtin if there is one. See [[design/effects-handlers|effects-handlers]] for which frames an arm can see.
- **A program** is a bundled tool, re-exec'd as a child of ral's own image, or an executable found on `PATH` ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]). Its output becomes a value only at a binding ([[design/capture|capture]]).

A `^` head skips the first two tiers and lands on the third with the text it names, whatever else installs under that spelling ([[design/exec|exec]]).

Control operators and `use` are not a layer of head names: they are grammar, recognised before resolution ([[design/control-operators|control-operators]]).

## Which tier a capability belongs in

**The tier follows from what the capability returns:** an effect that returns nothing structured is a program (`cp`, `rm`), a query answering with structure or touching shell state is a builtin, and anything expressible over values and thunks is a prelude binding. The argument is [[design/builtins|builtins]]. The crossing between bytes and values is not a tier: the `from-X` and `to-X` codecs name it ([[design/codecs|codecs]]).

See also [[design/exec|exec]], [[map/core/builtins|map: builtins]]; `docs/SPEC.md` §§6.2–6.3, §10.5.
