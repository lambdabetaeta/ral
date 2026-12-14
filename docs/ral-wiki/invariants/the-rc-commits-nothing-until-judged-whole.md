# The rc commits nothing until it is judged whole

**The engine judges every rc key and every plugin manifest before it commits any of them, so a refused rc commits no setting, binding or plugin.**

## Why

An rc applied halfway leaves a session no file describes: a prompt from one key beside the environment of another, a plugin's keybindings without its handlers. Judged first, the rc is all-or-nothing: a refused rc leaves the defaults, and only its own evaluation and its plugin modules' top levels have run, their `let`s staged but unpublished.

## Where

- `apply_rc` (`ral/src/repl/config/source.rs`): the rc's type refuses a mistyped key or manifest before any phrase runs (`stage_session` against `Form::Rc`); then `RcPlan::decode` judges the settings and `install::vet` the manifests; only then does `RcPlan::apply` set hooks, publish the staged `let`s, commit the settings and call `install::commit`.
- The one refusal after the first commit is the host's admission of a manifest (`PluginRuntime::admit`, reached from `install::commit`), which re-checks what the engine cannot see; it skips that plugin and the ones after it, and the settings stay.
- Pinned by `a_refused_manifest_refuses_the_rc_before_any_commit` and `rc_stopping_before_its_tail_propagates_without_decoding_or_applying` (`ral/src/repl/config/source.rs`), `vet_refuses_each_judgement_naming_its_plugin` (`ral/src/repl/plugin/install.rs`), `refused_rc_registers_no_prompt` (`ral/src/repl/config.rs`) and `a_mistyped_manifest_refuses_the_rc_before_anything_runs` (`ral/tests/integration/cli/plugins.rs`).

## See also

`docs/SPEC.md` §15.3 and §15.5, [[map/repl/plugins|plugins]], [[map/repl/loop|loop]].
