# A grant has one outward form

**Every displayed grant is its layer's grant value printed by ral's one value printer, and decoding that value on its host yields the layer back.**

## Why

A grant shown in another notation is one the agent cannot paste back into `grant`, and a refusal that names a rule differently from the prompt sends the reader hunting. The value prints resolved (an anchored place as the `absolute` spelling it froze to), since `` `cwd src `` would predict the wrong denial after a `cd`. The prompt, `Probe::Grants` and an exec refusal all print through it.

## Where

- `Grant<Resolved>::value` (`core/src/authority/policy/lattice.rs`) builds a `LayerValue` through `Datum::encode`; `Display for LayerValue` (`core/src/authority/grant/value.rs`) and `Display for ExecDeny` (`core/src/authority/policy/exec.rs`) print it.
- `Grant` (as written) is the grant's syntax both ways: `Grant<Resolved>::thaw` reads a layer out, `Grant::freeze` makes a written grant a layer. `decode ∘ encode = id` is pinned by the property test `decode_inverts_encode` (`core/src/authority/grant/value.rs`).
- Pinned by `a_layers_value_decodes_back_to_it` (`core/src/authority/grant/value.rs`), over decoded layers and their extensions.
- exarch shows each layer under the legend `exarch/data/grant-legend.md`.

## See also

[[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]], [[invariants/paths-are-shown-with-slash|paths-are-shown-with-slash]], [[design/grant|grant]].
