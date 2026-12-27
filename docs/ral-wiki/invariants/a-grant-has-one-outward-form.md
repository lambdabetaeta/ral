# A grant has one outward form

**Every displayed grant is its layer's grant value printed by ral's one value printer, and decoding that value on its host yields the layer back.**

## Why

A grant shown in another notation is one the agent cannot paste back into `grant`, and a refusal that names a rule differently from the prompt sends the reader hunting. The value prints resolved (an anchored place as the `absolute` spelling it froze to), since `` `cwd src `` would predict the wrong denial after a `cd`. The prompt, `Probe::Grants` and an exec refusal all print through it.

## Where

- `Layer::written` (`core/src/authority/policy/lattice.rs`) returns a `Grant`, whose resolution recovers the layer, but for the route by which a denied `gitdir` was found, since the printed place no longer goes that way. A subject left at `` `any `` is left out, and an empty list is printed. An extended base needs no notation of its own: what it became is again one grant. `Display for Grant` prints it, and `a_layer_resolves_back_from_its_written_form` pins the written `Grant` codec (`core/src/authority/grant/value.rs`).
- `GrantSpelling::slashed` (`core/src/path/forms.rs`) supplies the spelling of `WrittenPath` (`core/src/authority/grant/freeze.rs`) and of the fs exclusion in a refusal (`core/src/authority/policy/lattice.rs`). `Display for ExecDeny` (`core/src/authority/policy/exec.rs`) prints the exec exclusion.
- Pinned by `a_layer_resolves_back_from_its_written_form` (`core/src/authority/grant/value.rs`), over decoded layers, extended ones among them.
- exarch shows each layer under the legend `exarch/data/grant-legend.md`.

## See also

[[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]], [[invariants/paths-are-shown-with-slash|paths-are-shown-with-slash]], [[design/grant|grant]].
