# Every setting is explained to the agent

**Whatever a person or an agent can set or do stands in a text that an agent can open: `explain` for ral's words and for exarch's builtins, a built-in `exarch-…` skill for the rest.**

## Why

A person asks the agent how exarch is set, and the agent can see neither the README nor `exarch --help`, since its own binary is denied to it. The prompt holds only what every agent always needs and says where the rest is; a skill's description says when to open it. One fact has one home, and other texts name that home. So `explain` of a builtin is its reference, and how to do a job with it is a skill: `exarch-agents` for helpers, `exarch-mcp` for an agent that stays in a chat.

## Where

- `what_can_be_set_is_explained` (`exarch/src/shell_eval/tests.rs`) holds the code's own lists against the texts. `exarch-flags` is what `--help` prints, word for word (`RAL_BLESS=1` writes it), and `exarch-window` has each slash command's own line of help. The rest are named: the words of a config file, services and key variables, protocols, efforts, bases, selectors, and a grant's subjects and places. It also refuses a skill that names an `exarch-…` that is not there.
- Not mechanically enforced: keys, environment variables and files. A change of one changes its skill.

## See also

[[design/exarch-config-dir|exarch-config-dir]], [[design/grant|grant]], [[map/exarch/builtins|builtins]].
