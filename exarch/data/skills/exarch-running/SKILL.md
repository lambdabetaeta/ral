---
name: exarch-running
description: Starting exarch, asking it from a script, leaving it at work, coming back, resuming, ending it, exporting its record. Use when the user asks about `--prompt`, `--detach`, `--resume`, `attach`, idle times or exit codes.
---

# Starting, leaving and resuming

The person types these; you cannot run `exarch`.

| task | command |
|------|---------|
| begin in this folder | `exarch` |
| one question from a script | `exarch --prompt 'Why is CI red?'` |
| a long job in the background | `exarch --detach --file task.md` |
| see what is running | `exarch list` |
| come back to a running one | `exarch attach`, or `exarch attach NAME` |
| take up an ended one | `exarch --resume`, or `exarch --resume PATH`; in a window, `/resume` |
| let interrupted agents carry on | `exarch --resume --continue` |
| end one | `/quit` in its window, or `exarch quit NAME` |
| export a transcript | `/export FILE` in the window, or `exarch export PATH --out FILE` |

An exarchate is one exarch process with its agents and their record. `PATH` is its record folder or the `record.jsonl` in it. Export never overwrites a file.

## Leaving and coming back

- `/detach`, or closing the terminal, leaves it running. `/quit` ends it, and so does a reboot; `--resume` takes it up again.
- One that a window began, and to which nothing was said, ends with that window.
- Without a socket, as when `XDG_STATE_HOME` is a very long path, `--detach` and `/detach` are refused.
- `--detach` prints the folder's name and the exarchate's own, and on stderr what its start had to tell, such as an `AGENTS.md` that it skipped. A new one needs `--model` if no model is saved for the folder.
- `NAME` is the folder's name or path, or the beginning of the exarchate's own name. `attach` needs none when only one is running; `quit` always needs one.

## Resuming

- It keeps its conversation, model, account, effort, output limit and folders, its `--base` and what its `--extend` and `--restrict` files said.
- The agent's shell is a new one: its variables, directory and background commands are gone, and nothing is run again.
- It must be given the same `--at`, `--vm` or `--chat` that it was begun with.
- Give these again: `--role`, `--role-provider`, `--role-via`, `--system`, `--edit`, `--agent-idle`, `--exarchate-idle`.
- To change the effort or account, pass `--model` too. `--base` changes the permissions and drops the old `--extend` and `--restrict`, which are taken only beside it.
- It takes the `config.ral` files as they now are.
- Programs that a crash left running on this computer are not stopped.
- It does nothing until it gets work: a message, `--prompt`, `--file`, `--continue`, a wakeup that it had booked, or an event that an agent listens for.
- `--resume` of one that is still running opens a window on it, and refuses flags that would change it. With `--prompt`, `--headless` or `--detach` it fails: use `exarch attach`.

## In a script

```
exarch --model MODEL --prompt 'List the failing tests' --output-format json
exarch --headless --file task.md
```

- The reply goes to standard output; progress and the record's path go to standard error.
- `--base read-only` lets it write only to scratch space. On Linux every base but `dangerous` needs `bwrap` on the machine.
- Exit status: 0 if the agent replied, whatever it said; 2 if the command line does not parse; 1 on any other failure.
- `--output-format json` prints one object: `type`, `is_error`, `result` (the reply: text, or data if the prompt asked for it), `stop_reason`, `num_turns`, `duration_ms`, `total_cost_usd`, `usage`, and `error` on failure. A failure at startup prints none.

## Idle times

An exarchate with no window and nothing to do ends after 7 days; `--resume` restores it. Work, a waiting message, a booked wakeup, a background command and an agent that listens count as something to do.

A helper (an agent that another agent started) ends after 5 hours quiesced (finished or stopped) or dismissed, unless an agent below it works, listens, has a wakeup booked or a command running. A quiesced one also stays while it has either of the last two itself. `` exarch-agents `list `` shows in which agents a command still runs. Stopping an agent leaves its wakeups, a helper's too: `/status` lists scheduled prompts; to cancel one, ask the agent (`` exarch-schedules `remove ``). One that listens (`skill exarch-mcp`) stays quiesced without limit.

Change them with `--exarchate-idle` and `--agent-idle`, or with `exarchate-idle` and `agent-idle` in `config.ral` (`skill exarch-settings`). A flag wins. A time is a whole number with `s`, `m`, `h` or `d`, such as `'48h'`, or `never`.

Other flags: `skill exarch-flags`. Another machine or a container: `skill exarch-places`.
