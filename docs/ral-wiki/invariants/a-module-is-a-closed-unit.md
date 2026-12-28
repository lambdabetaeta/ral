# A module is a closed unit

**A `use`d module is linked afresh at every check and checked and run under the prelude alone, never seeing session or importer bindings.**

## Why

A module's exported schemes and values must be a function of its own source. A name it picked up from the session or the importer would give one file different meanings at different `use` sites, and a cached link would outlive the source it came from.

## Where

- `load_module` (`core/src/shell/load.rs`) reads the file and checks it against `schemes_over(&Env::new())`, the empty lexical environment over Σ; `run_module` runs it from an empty environment. Nothing is kept between checks: each calls `load_module` again. Within one check, a file already linked is taken as it is (`Check::linked`), so that shared imports cost their number and not the number of paths to them; each `use` is still located and judged, and the chain it makes is still counted. `compile_and_typecheck` asks the check's scope before each file and the checker at each computation, so a wall or a stop ends a long check within a file too (`CompileError::Stopped`). An export's type is still written out at each import, so files that each re-export the next one twice double its size at every step.
- A file already on the load chain is `UseRefusal::Cycle`; a chain of `MAX_SOURCE_DEPTH` (100) files is `UseRefusal::Depth`. Both are compile errors that carry the chain.
- Pinned in `core/tests/integration/api/modules.rs` by `modules_see_neither_session_bindings_nor_the_importers_lets`, `module_evaluation_uses_sigma_not_the_callers_shadow_of_the_prelude`, `separate_checks_reload_modules_but_a_checked_thunk_keeps_its_linked_ir` and `cycles_and_depth_limits_are_compile_errors_with_the_load_chain`.

## See also

[[design/modules|modules]], [[decisions/260606_cacheless-module-loader|cacheless-module-loader]], [[design/control-operators|control-operators]]
