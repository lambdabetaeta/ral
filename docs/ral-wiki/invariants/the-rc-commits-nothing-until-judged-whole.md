# The rc commits nothing until it is judged whole

**The engine judges every rc key and every plugin manifest before it commits any of them, so a refused rc commits no setting, binding or plugin.**

## Why

An rc applied halfway leaves a session no file describes: a prompt from one key beside the environment of another, a plugin's keybindings without its handlers. Judged first, the rc is all-or-nothing: a refused rc leaves the defaults, and only its own evaluation and its plugin modules' top levels have run, their `let`s staged but unpublished.

## Where

- `apply_rc` (`ral/src/engine/rc/source.rs`): the rc's type refuses a mistyped key or manifest before any phrase runs (`stage_session` against `Form::Rc`); then `RcPlan::decode` judges the settings and `RcPlan::add_plugins` (`ral/src/engine/install.rs`) the manifests; only then does `RcPlan::apply` set hooks, publish the staged `let`s and commit the settings and command handlers.
- The host is told the plugins' hooks in the boot answer and refuses none.
- Pinned by `a_refused_rc_commits_no_let_setting_or_plugin` (`ral/src/engine/rc/source.rs`), `a_refused_manifest_names_its_plugin` (`ral/src/engine/install.rs`) and `a_mistyped_manifest_refuses_the_rc_before_anything_runs` (`ral/tests/integration/cli/plugins.rs`).

## See also

`docs/SPEC.md` §15.3 and §15.5, [[map/repl/plugins|plugins]], [[map/repl/loop|loop]].
