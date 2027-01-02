---
name: exarch-window
description: The window's slash commands, keys, pickers and status line. Use when the user asks how to do something there, such as stop or switch agents, scroll, copy, export, rewind, edit a prompt, send a picture, or answer a question of yours.
---

This is the terminal window. The desktop app has buttons instead.

## How to

| Task | What to do |
| --- | --- |
| Stop the agent | Esc, Ctrl-C or `/stop`. Queued messages go back into the prompt box, or into its history if you show another agent by then. Neither one quits. Helpers and background commands go on, and booked wakeups stay. `/status` lists scheduled prompts; to cancel one, ask the agent (`` exarch-schedules `remove ``). An open panel or search takes the key first, and a popup takes Esc. Ctrl-C with text selected in the prompt box copies it. |
| Keep an agent from starting again | `/dismiss`: its shell and background jobs end, its helpers are dismissed with it, and nothing starts it by itself. `/focus NAME` shows its tab; write there to wake it, with a fresh shell and its whole conversation. Only you can wake what you dismissed. |
| Take back messages | `/rewind`, then choose a prompt: it and all after it leave the conversation. Files, the shell and helpers stay as they are. |
| Start a new line | Shift-Enter or Ctrl-J. Use Ctrl-J if Shift-Enter sends. |
| Add a picture | Ctrl-V, or Alt-V in Windows Terminal, adds the one on the clipboard to the prompt. Backspace at the very start of the prompt removes the last. More under Pictures below. |
| Queue a message while the agent works | Type it and press Enter. |
| Take queued messages back | Up, with the prompt box empty. |
| See the other agents | With two or more, Tab moves into their list. Up/Down choose, Enter shows that agent, Tab or Esc leaves. Or `/focus NAME`. |
| Answer a proposed change to a config file | Ctrl-O. `y` accepts, once the last line has been shown. `n` refuses. Esc or `d` closes and leaves the question open. Arrows, PgUp/PgDn and Home/End scroll. |
| Copy part of the transcript | Drag over it with the mouse; releasing copies. With Shift held, exarch leaves the drag to the terminal. |
| Copy the last reply | `/copy`, when the transcript ends with it. |
| Copy from the prompt box | Select with the mouse, then Ctrl-C, Ctrl-Shift-C, Cmd-C, Ctrl-Insert or right-click. |
| Scroll | Mouse wheel, PgUp, PgDn. |
| Show more or less of a block | Click it, if it lights up under the pointer. `/thinking` does this for all thinking at once. |
| Edit the prompt in an editor | Ctrl-G or Ctrl-X Ctrl-E. Uses `$VISUAL`, else `$EDITOR`, else `vi` (`notepad` on Windows). Saving does not send. |
| Reuse an earlier prompt | Up in an empty prompt box. For an older one, Ctrl-A and Up again; for a newer one, Down at the end. |
| Undo, redo in the prompt box | Ctrl-Z, Ctrl-Shift-Z. |
| Search earlier prompts | Ctrl-R, then type. Ctrl-R or Up goes older, Ctrl-S or Down newer, Enter takes, Esc cancels. |
| Complete a slash command | Type `/`. Up/Down or Tab choose, Enter takes. |
| Leave and let the work go on | `/detach`. The person types `exarch attach` to come back. |
| End | `/quit` or `/exit`. `skill exarch-running` says more. |

## Slash commands

- `/help`: List the available commands.
- `/legend`: Decode the rail, bars, grain, and inks.
- `/thinking`: Collapse or expand thinking, on screen and to come.
- `/stop`: Stop the work in hand, as Esc does.
- `/clear`: Begin afresh: the conversation, the shell and this agent's helpers go.
- `/copy`: Copy the reply that the transcript ends with.
- `/export <path>`: Write this tab's transcript to a new text file.
- `/model`: Switch the model or provider.
- `/login`: Sign in to a plan: ChatGPT, Codex or Grok.
- `/providers`: Manage providers: API keys, custom endpoints, plan sign-ins.
- `/limits`: Show what is left of each subscription's ration.
- `/board [#theme|id]`: Read the agents' message board, private posts too.
- `/new [name]`: Start another agent, which knows nothing; Tab reaches it.
- `/branch [name]`: Start another agent with this one's conversation and a fresh shell.
- `/dismiss`: End the shell and background jobs of this agent and its helpers. Each keeps its conversation, and writing to it wakes it. The first agent stays.
- `/focus <name>`: Show the tab of a live agent, a dismissed one too.
- `/context`: Survey the model context without changing it.
- `/rewind`: Pick a prompt to go back to; descendants and the shell are untouched.
- `/status`: Show chat size, background tasks, scheduled prompts, memory and disk usage.
- `/resume`: Take up an earlier exarchate of this folder; `d` quits one that lives.
- `/detach`: Leave the exarchate to go on; `exarch attach` comes back to it.
- `/quit (/exit)`: Quit the exarchate; `--resume` restores it.

- Before a model is chosen, only `/help`, `/legend`, `/model`, `/login`, `/providers`, `/limits`, `/resume` and `/quit` work. A message sent then comes back into the prompt box once a model is chosen.
- A message that begins with an unknown `/word` is refused. One that begins with a path, such as `/tmp/notes.txt`, is sent.
- Several windows may be open on one exarchate (one exarch process with its agents). `/model`, `/limits` and `/board` work in each; `/login` and `/providers` only on the computer where it runs, `/resume` in none that `exarch attach` opened.
- A command that takes no argument, followed by words, is not a command: `/copy the file` is sent to the agent as a message.

## Pictures

A person can send pictures with a message, or alone. You see them, but get no file.

- Each is made to fit 3000 pixels a side and 1 MiB. At most four may wait for an agent. (For a file that you look at yourself: `explain exarch-look`.)
- A model that cannot see refuses them: choose another with `/model`, or send the message without them.
- The terminal window refuses a copied file: open it and copy the picture.
- In a window over ssh the clipboard is out of reach. Open the window on the person's own computer, with `exarch attach NAME --at PLACE` (`skill exarch-places`).
- In the desktop app, paste into the message box: a picture, or PNG and JPEG files, each of at most 64 MiB and 40 million pixels. This does not work on Linux yet.

## Keys in the pickers

Esc, Ctrl-C and Ctrl-D cancel or go back.

| Picker | Keys |
| --- | --- |
| `/model` | Type to filter. Tab and Shift-Tab move between the model list, via, effort, temp and top-p. Arrows choose or change. Enter applies. `via` (which upstream serves the model) is for OpenRouter only. |
| `/providers` | Up/Down move. Enter or `k` sets a key, and Enter on a plan signs in again; `x` clears it, `a` adds an endpoint, `d` removes or signs out (`y` confirms), `l` signs in. In the endpoint form, Tab moves, Left/Right change the protocol, Ctrl-S saves. The table says where each key comes from; the line under it gives the address of the chosen row, and what to do about a missing key. |
| `/login` | Up/Down choose the account, Left/Right the method, Enter signs in. `y` copies the address or code. |
| `/resume` | Up/Down, PgUp/PgDn, Home/End. Enter opens, `d` ends one that is still running, without asking. |
| `/rewind` | The same list keys. Enter rewinds. |
| `/board` | Up/Down and the wheel go from post to post, PgUp/PgDn by a screen, Home to the newest. Enter opens the thread, `#` the post's theme, `@` its author's posts. Esc goes back, and from the first view closes. A new post never moves what one reads; the title counts it. |

## What is on the screen

The status line, under the transcript, shows from left to right: how long the current step has taken, nothing once the agent has quiesced (finished or stopped); what the agent is doing (while the model answers, how many characters have arrived); the account, model and effort; how full the context is; how far you have scrolled; token usage and price. Where the window is narrow, the account goes first, then the bars, the token counts and the middle of the model's name. `shell silent` means that nothing comes from a shell in a container or on another machine, or that its link has ended; the agent then gets a fresh one when it next works.

`/legend` explains the marks and colours in the transcript.

## Vi keys

The person starts with `exarch --vi` to edit the prompt with a subset of vi keys, beginning in insert mode. While the agent works, Esc stops it and does not leave insert mode. `exarch attach --vi` has them too.

## What the window cannot do

It cannot search the transcript, jump to its start or end with one key, or select it with the keyboard. Keys cannot be rebound, and there is no theme setting.
