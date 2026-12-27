# Modules

**`use` links a module as a closed unit at check time: the source is re-read at every check, checked and run under the prelude alone, and cycles and excessive depth are refused before anything runs.**

A module is an ordinary ral file whose public bindings (those not starting with `_`) form a record. `let math = use 'lib/math.ral'` binds that record; `$math[mean]` is typed from the module's checked schemes. The spelling is in SPEC §14.2 and §14.3.

## Linking is static

- **`use` is syntax, not a function.** It takes one written path, a constant word or a quoted string with no interpolation, so the file it names is known while the importer is checked ([[design/control-operators|control-operators]]).
- **The importer's check reads, checks and links the module.** A module that is missing, unreadable, ill-typed, cyclic or too deep refuses the importer before any of its commands run, and no `try` can catch the refusal, even in code that never executes.
- **A linked module is part of the checked unit.** A `use` inside a function is linked when the function's unit is checked; the module body then runs on every call. Bind the record once when repeated evaluation is unwanted.
- **There is no cache between checks.** Each check reads and compiles its modules afresh, a file that several of them import once, so a REPL submission sees an edit made since the last one, while a thunk already checked keeps the IR it linked ([[decisions/260606_cacheless-module-loader|cacheless-module-loader]]).

## A module is a closed unit

**A module sees the prelude and the host's natives, and nothing else** ([[invariants/a-module-is-a-closed-unit|a-module-is-a-closed-unit]]).

- It sees neither the session's bindings, the rc's helpers, nor the importer's `let`s. Shared helpers belong in another module.
- It is checked and run against the same Σ, so a session binding that shadows a prelude function is invisible to it.
- Its public exports have decided types. A definition whose type still holds a weak variable, data included, is refused at the module, naming the boundary call that left it undecided, because the importer would otherwise instantiate an undecided shape differently at each use.
- It is closed over names, not over authority: at run time it uses the caller's dynamic environment, handlers, working directory and grants, so a lexical `grant` governs what the module does when it runs.

## What the check reads

- **One path, no search.** A bare `~` or `xdg:` head expands, a quoted one being text, an absolute path stays as written, and a relative path anchors at the containing file, or at the session's working directory at check time when the unit has no file. There is no search list and no implied extension.
- **Resolution and the read are judged at check time** by the session's environment, working directory and file grant. A surrounding `within` or `grant`, or an earlier `cd` in the same unit, cannot change which file is read or authorise the read. A refused read stays in the dispatch's trail at the responsible `use`, even when the check fails ([[design/audit|audit]]).
- **The chain is an argument, not state.** The check carries the files being loaded; a file already on the chain is a cycle, and a chain of 100 files is too deep. Both are compile errors that print the chain.

## Hosts link closed units too

Host-authored sources go through the same closed check and run:

- profiles, exarch's provider config and the REPL theme are checked and run under Σ alone and yield a value;
- the REPL's rc is checked and run against the live session, and its `let`s are staged: they join the session only when the rc is applied;
- exarch's agent library is checked and run against the session, and its `let`s join it at once;
- a plugin is a module exporting `plugin`, its manifest or a function from options to it; `plugins.ral`, a host file read after the rc and checked against the session like it, links it by `use` under the rules above and lists the manifests. There is no plugin loader and no plugin directory ([[map/repl/plugins|plugins]]).

The entry points are named in [[decisions/260606_cacheless-module-loader|cacheless-module-loader]]. See also [[internals/compilation-ladder|compilation-ladder]].
