# exarch is a coding agent whose only tool is a shell.

```ral careful.ral
return [deny: [
    write: [`cwd tests],
    net:   [`any],
]]
```

```ral
exarch --restrict careful.ral
```

This one cannot change your tests, or reach the network.

The shell is [ral](../index.html). There is no tool to read a file, none to edit one, none to search. The agent writes a ral program, and gets back what it returned and what it printed.

## Everything it does is a program

A program can be checked, bounded and recorded, and ral does all three.

- **Checked.** Each program that the model sends is typed whole before its first line runs. A slip comes back as an error, and nothing has happened yet.
- **Bounded.** It runs beneath a grant, which the host puts there and the model cannot widen.
- **Recorded.** What was said and what was run goes into one file, `record.jsonl`, on your disk.

What the model binds with `let` in one call is there in the next, so it reads a large output once and then looks at small pieces of it.

## The boundary is a value that you can read

A profile is a ral file that returns a grant. Six come with exarch: `reasonable`, for everyday work, is the default; `read-only` cannot change the project; `confined` has no network. [The profiles](profiles.html) say what each allows, and what it does not protect.

To take more away, write a file of your own, such as `careful.ral` above. You need no agent to see what it does, since ral takes the same file.

```console
$ ral --capabilities careful.ral -c 'rm tests/plan.txt'
rm: cannot remove 'tests/plan.txt': Read-only file system
error: rm: exited with status 1
$ cat tests/plan.txt
the plan
```

## An exarchate goes on without you

The agent that you talk to can start others. Each has a shell of its own, begun as a copy of its parent's, and answers with a value and not with prose to be guessed at. Together they are an exarchate, and it does not need a window.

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

With `--at` the shell runs in a container, or on a machine that you reach by ssh. The conversation and your keys stay here.

The model is yours to choose: Anthropic, OpenAI, Gemini, DeepSeek, xAI, Qwen, OpenRouter and others, by an API key; ChatGPT, Codex and Grok by signing in; or an endpoint of your own.

## What it does not promise

- exarch is a development tool, not a hardened jail. [The sandbox's limits](../wiki/design/sandbox-limits.html) are written down in one place.
- `reasonable` reads much of your configuration. It is a boundary for work, not for secrets.
- What the agent leaves in your project, such as a git hook or a `Makefile`, runs with your authority when you run it. Read the diff.

## The name

In Byzantium an exarch was a viceroy, who acted for a distant sovereign inside a bounded province. Here the sovereign is the model, and the province is the grant.

[Install exarch](../install.html#exarch), or read [the manual](https://github.com/lambdabetaeta/ral/blob/main/exarch/README.md).
