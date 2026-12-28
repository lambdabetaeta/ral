# exarch

A coding agent whose only tool is a shell.

```ral careful.ral
return [deny: [
    write: [`cwd tests],
    net:   [`any],
]]
```

```ral
exarch --restrict careful.ral
```

So started, its commands cannot write in `tests` or reach the network.

The shell is [ral](../index.html), and it is the agent's only tool: to read, search and edit files, its programs call commands that exarch adds to the shell, such as `view-text` and `edit-replace`. For each program it gets back the value of its last expression and what its commands wrote.

## Each step is a program

Each program that the model sends is type-checked whole before its first line runs, so a slip comes back as an error before anything has happened. It then runs under a grant that exarch installs and the model cannot widen. What was said and what was run are written to one file, `record.jsonl`, on your disk.

A name that the model binds in one program is still bound in the next, so it can bind a large output once and then read it in pieces.

## Profiles

A profile is a ral file whose value is the options of a `grant`. Six are built in, and `reasonable`, for everyday work, is the default; `read-only` cannot write the project, and `confined` has no network. [The profiles](profiles.html) say what each admits, and what it does not protect.

`--restrict` narrows the profile by a file of your own, such as `careful.ral` above. ral takes the same file with `--capabilities`, so you can try it without an agent.

```console
$ ral --capabilities careful.ral -c 'rm tests/plan.txt'
rm: cannot remove 'tests/plan.txt': Read-only file system
error: rm: exited with status 1
$ cat tests/plan.txt
the plan
```

## Agents and exarchates

The agent that you talk to can start others. Each has a shell of its own, which begins with its parent's bindings, working directory and environment, and a grant no wider than the one that exarch was started with. It replies with a ral value, for its parent to compute with. The agents together form an exarchate, which goes on running when no window is open on it; one with no window and nothing to do ends after seven days.

```ral
exarch                       # a window on a new exarchate
exarch --base read-only      # with another profile
exarch --prompt 'summarise'  # answer once, and leave
exarch --detach              # begin, with no window
exarch list                  # those that are alive
exarch attach                # come back to one
exarch --resume              # go on with one that has ended
exarch --at box              # with its shell on another machine
exarch dissolve NAME         # end it
```

With `--at` the agents' shells run in a container, or on another Linux machine reached by a command such as `ssh`. The record and your keys stay on this computer.

The model may come from Anthropic, OpenAI, Gemini, DeepSeek, xAI, Qwen, Meta, OpenRouter or OpenCode with an API key, from ChatGPT, Codex or Grok by signing in, or from an endpoint that you declare.

## Limits

The sandbox has known gaps, and [its limits](../wiki/design/sandbox-limits.html) are listed in one place. exarch's own process is not confined, since it must reach the model.

`reasonable` reads your configuration, data and state directories, apart from a few known places that hold credentials. Anything else kept there can be read by the agent, and so sent to the model's provider; start from `minimal` if it must not be.

A grant bounds the commands that run under it. A file that they leave in the project, such as a git hook or a `Makefile`, runs with your full authority when you later run it, so read the diff.

## The name

An exarch was a Byzantine viceroy, who governed a province on behalf of a distant emperor. Here the emperor is the model, and the province is the grant.

[Install exarch](../install.html#exarch), or read [the manual](https://github.com/lambdabetaeta/ral/blob/main/exarch/README.md).
