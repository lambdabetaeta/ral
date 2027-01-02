---
name: exarch-settings
description: What a `config.ral` may say and which file to write it in, AGENTS.md, skills of the user's own, environment variables, and where exarch keeps its files. Use when the user wants to set or change how exarch behaves, or a config file is refused.
---

# Settings

```ral
return [
  allow: [read: [`home dotfiles/git]],
  agent-idle: '1h',
]
```

This is a whole `config.ral`: it lets agents read one more folder, and ends a helper (an agent that another started) after an hour quiesced (finished or stopped) or dismissed.

| word | what it says | when both files speak | detail |
|------|--------------|-----------------------|--------|
| `allow` | what agents may do besides the default | both are added | `skill exarch-sandbox`; for MCP servers, `skill exarch-mcp` |
| `deny` | what agents may not do | a `deny` in either beats an `allow` in either | `skill exarch-sandbox` |
| `providers` | endpoints of the person's own | all hold; two different ones of one name, or two that would send one key to two addresses, stop the launch | `skill exarch-models` |
| `places` | machines for `--at` | as for `providers` | `skill exarch-places` |
| `agent-idle` | how long a helper may stay quiesced or dismissed | the shorter holds | `skill exarch-running` |
| `exarchate-idle` | how long an unwatched, idle exarch process lasts | the shorter holds | `skill exarch-running` |

Any other word in the person's own file stops the launch; in a project's, what was approved before holds. A file is ral code that ends in the map: it may compute values, but it runs no program, and what it prints is thrown away.

## The two files

- `~/.config/exarch/config.ral` (or `$XDG_CONFIG_HOME/exarch/config.ral`): for every project of this person. On Windows `~` is `%USERPROFILE%`.
- `.exarch/config.ral` in the folder where exarch is started: for that folder. Parent folders are not searched. With `--vm`, that of each shared folder.

## Making a change

You propose it with `exarch-config`; see `explain exarch-config`. Where that is refused, or the person prefers, they edit the file.

When it holds:

- A yes to your proposal: from your next command. Idle times count from the next start.
- The person's own file, edited by hand: from the next start or resume.
- The project's file, edited by hand (also by you): only after the person says yes to it at a start in a terminal. A start without a terminal and `/resume` ask nothing; what was approved before holds. After a no, `--ask` asks again. A changed comment is not asked about; a removed file is. To take back a yes, propose the file without those words (`return [:]` says nothing), and the person says yes to that.

A resumed session takes the person's file as it then is, and the project's as last approved.

## Instructions and skills

`AGENTS.md` files are read into your prompt in this order: `~/.config/exarch/AGENTS.md`, then each one from the repository root down to the starting folder. Outside a repository, only the starting folder's. You are given them even where you may not read them yourself; one that is a link to a file that you may not read is skipped. A chat reads none. A change counts from the next start or resume. With `--at` they are the other machine's; with `--vm`, the person's own and those of each shared folder.

`--system FILE` replaces your persona; see `skill exarch-flags`.

Skills are folders that hold a `SKILL.md`. They are looked for in this order, and the first of a name wins:

1. `.exarch/skills/` in the project folder
2. `.agents/skills/` there and in each folder up to the repository root
3. `~/.config/exarch/skills/`
4. `~/.agents/skills/`
5. the skills built into exarch

The folder's name is the skill's name: at most 64 lower-case letters, digits and single hyphens, with no hyphen first or last. `SKILL.md` begins with:

```
---
name: release-notes
description: How this project writes release notes. Use when asked for them.
---
One section per change, newest first.
```

The prompt holds only the name and description of each; the text is read when it is opened. `skill-list` and `skill` find a new skill at once, the prompt's list has it from the next start or resume. With `--at` the folders are the other machine's.

## Environment variables

- `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` move exarch's folders, if absolute.
- `VISUAL` or `EDITOR` names the external editor for prompts.
- `EXARCH_DISK_WARN_BYTES`: a number of bytes; you are warned when the session's record folder and scratch together pass it. Nothing is deleted. A value that is not a number stops the launch.
- `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` hold for exarch's own requests.
- `NO_COLOR` turns colours off.
- API keys: `skill exarch-models`.

Your own shell has `EXARCH_SCRATCH`, the session's scratch folder, and `TMPDIR` inside it. Tool caches are moved there too, among them `XDG_CACHE_HOME`, `CARGO_HOME`, `GOPATH`, `GOCACHE`, `npm_config_cache`, `PIP_CACHE_DIR` and `GRADLE_USER_HOME`. So a first build starts with empty caches. `MAVEN_ARGS` is replaced: the person's value is not seen. With `--vm`, only `EXARCH_SCRATCH` is set.

## Files exarch keeps

`STATE` is `$XDG_STATE_HOME/exarch`, by default `~/.local/state/exarch`. `PROJECT` is named after the starting folder (with `--vm`, the first shared one), `SESSION` after the time it began (UTC); `exarch list` shows the names of those that run.

| what | where | deleted |
|------|-------|---------|
| record of a session | `STATE/PROJECT/SESSION/record.jsonl` | never by itself, but at once if nothing was said; the person may delete the folder once it has ended |
| files given by `exarch-give` | `STATE/PROJECT/SESSION/files/` | with the record |
| saved model | `STATE/PROJECT/state.json` | when the folder's only session ends with nothing said in it |
| approved project file | `STATE/PROJECT/config.json` | |
| prompt history | `STATE/prompt-history.json` | keeps the newest entries |
| endpoints added in `/providers`, servers with a token | `STATE/kept.json` | in `/providers`, by `exarch logout` |
| API keys, MCP tokens | the computer's credential manager, else `STATE/credentials/` | by the person |
| sign-ins | `STATE/credentials/` | by `exarch logout` |
| scratch | `$XDG_CACHE_HOME/exarch/scratch/` (`~/.cache/...`) | at a later start |

A resumed session gets an empty scratch folder.

## What cannot be set

- Colours and theme.
- Key bindings. `--vi` is the one choice.
- A default `--base`: `config.ral` has no word for it. Its `allow` and `deny` change what the default permits.
- A default model and reasoning effort for every folder. The model is remembered by folder, the effort only until the end: the person can give both in an alias of their shell, `alias xo='exarch --model MODEL --effort high'`.
