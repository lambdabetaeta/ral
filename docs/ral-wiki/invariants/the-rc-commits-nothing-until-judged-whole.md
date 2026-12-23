# The rc commits nothing until it is judged whole

**The engine judges every rc key before it commits any of them, so a refused rc commits no setting or binding; `plugins.ral` is judged whole in the same way, so a refused one installs no plugin and costs the rc nothing.**

## Why

An rc applied halfway leaves a session no file describes: a prompt from one key beside the environment of another. Judged first, the rc is all-or-nothing: a refused rc leaves the defaults, and only its own evaluation has run, its `let`s staged but unpublished. The plugins are a file of their own because they come from a checkout and `ral` from an installation: one that does not check must not take `PATH` and the prompt with it, and the unit refused is the unit checked.

## Where

- `apply_rc` (`ral/src/engine/rc/source.rs`): the rc's type refuses a mistyped key before any phrase runs (`stage_session` against `Form::Rc`); then `RcPlan::decode` judges the settings; only then does `RcPlan::apply` set hooks, publish the staged `let`s and commit the settings and command handlers.
- `install` (`ral/src/engine/plugins.rs`): the same against `Form::Plugins`, then `Plan::vet` judges every manifest before any hook or handler is committed. The host is told the hooks in the boot answer and refuses none.
- Pinned by `a_refused_rc_commits_no_let_or_setting` (`ral/src/engine/rc/source.rs`), `a_refused_plugins_file_installs_nothing` (`ral/src/engine/plugins.rs`) and `a_mistyped_manifest_installs_no_plugin_and_keeps_the_rc` (`ral/tests/integration/cli/plugins.rs`).

## See also

`docs/SPEC.md` §15.3 and §15.5, [[map/repl/plugins|plugins]], [[map/repl/loop|loop]].
