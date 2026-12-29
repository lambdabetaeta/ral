# exarch

A tiny coding agent in the spirit of swe-bench's mini-agent. It loops a
chosen LLM provider against a single tool — `ral` — that evaluates a
ral source string in process against a persistent `Shell`.

Each command the model emits is evaluated under a profile's
`Capabilities` pushed onto ral's capability stack, so ral's in-language
capability mechanism scopes file and exec access.  Six profiles ship
in the binary (`dangerous`, `reasonable`, `edit-only`, `read-only`,
`minimal`, `confined`); see [`PROFILES.md`](PROFILES.md) for what each admits and
when to use it.  `reasonable` is the default.

The name is the role: in Byzantine usage, an *exarch* was a viceroy
who acted on behalf of a distant sovereign within a bounded province.
Here the sovereign is the LLM and the province is the `grant`.

## Install

On macOS or Linux:

```sh
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh -s exarch
```

On Windows, in PowerShell:

```powershell
irm https://lambdabetaeta.github.io/ral/scripts/exarch-install.ps1 | iex
```

Both installers select the latest release. To select a tag on macOS or Linux,
replace `sh -s exarch` with `sh -s exarch v0.10.0`.

For a manual install, download the matching archive from the
[latest release](https://github.com/lambdabetaeta/ral/releases/latest) and extract
it into a dedicated directory. For example, on Linux x86_64:

```sh
tar -xzf exarch-linux-x86_64.tar.gz
./exarch-linux-x86_64
```

On Windows:

```powershell
Expand-Archive exarch-windows.zip -DestinationPath exarch-windows
.\exarch-windows\exarch-windows.exe
```

Unix executables likewise keep their platform names. If installing on `PATH`,
rename the executable to `exarch` (`exarch.exe` on Windows). Retain `NOTICE`,
`LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-EDTUI`, and `THIRDPARTY-EXARCH` with
your installation; the archive includes all five. `LICENSE-EDTUI` is the
vendored editor's verbatim MIT licence, not a replacement for the Apache-only
portions described in `NOTICE`; `THIRDPARTY-EXARCH` holds the licences of the
third-party crates compiled in.

## Run

```
ANTHROPIC_API_KEY=…  cargo run -p exarch
```

A window on a new exarchate opens, with a prompt (`▸`). Each line is a new
message to the focused agent. All agents of an exarchate share one `record.jsonl` under
`$XDG_STATE_HOME/exarch/<project>/<exarchate>/`; exarch prints its path at the end.
`/export <path>` writes the focused agent's transcript to a new file, once the record of it
is safe on the disk. `/quit` dissolves the exarchate; `/detach`, or closing the
terminal, leaves it to go on, and `exarch attach` comes back to it.

`exarch export <exarchate> [--agent <ID|NAME>] [--out <PATH>]` reads an
exarchate's record, at work or not, up to its last whole line. It accepts the
exarchate's folder or its `record.jsonl`. The one agent that answers to you is
the default. Use `--agent` to select another, including a closed one; `--agent id:3`
selects ID 3 even if an agent is named `3`. With no `--out`, export writes to
stdout; it never overwrites an existing file.

Answer one prompt without a window with `--prompt`; it implies `--headless`,
writes the final reply to standard output, and exits. A file can give a window
its opening prompt, or work without one when combined with `--headless`:

```
cargo run -p exarch -- --prompt "list the rust files"
cargo run -p exarch -- --file task.md
cargo run -p exarch -- --headless --file task.md
```

Type `/resume` for the other exarchates of the folder, the last used first: Enter
attaches to one that is alive, and goes on with one that has ended; `d` dissolves one
that is alive. The one you leave goes on too, unless nothing was said to it.

Use `--resume [<exarchate>]` to come back to an exarchate of this computer. With
no path, exarch takes the one used here last, and attaches to it if it is alive; a living one keeps what it was
started with, so other flags are refused. Reopening does not replay commands or
restart interrupted work. Use `--continue` to explicitly continue interrupted work, or `--prompt` or `--file` to give a new task. Headless resume requires one
of these and waits for the staged task's certified reply. Programs left
running by a crash are not stopped by resume; a process that reopens the
scratch path may write into the fresh scratch directory. A resumed exarchate keeps
its own model unless `--model` names another, and works in its own folder with
the permissions that it had, unless `--base` names others; what the two
[config files](#config-files) say is taken as it now is.

One that had a virtual machine is resumed with `--vm` again, in a new machine with
the folders that it last shared, unless `--folder` names others. What was installed or
saved outside them is gone, and you are told of a folder that could not be shared
again. A chat is resumed with `--chat`. `/resume` offers those that match the flags of
the window.

## Config files

`~/.config/exarch/config.ral` and a project's `.exarch/config.ral` are written in
the same words, and an exarchate is under both. Neither is nearer than the other.
[`examples/config.ral`](examples/config.ral) shows them all.

| word | what it says | when both files speak |
|------|--------------|-----------------------|
| `allow`, `deny` | added to what the agents may do ([profiles](PROFILES.md)) | a `deny` in either beats an `allow` in either |
| `providers`, `places` | your own endpoints; machines for `--at` | all hold; two different things of one name stop the launch |
| `agent-idle`, `exarchate-idle` | how long to wait before ending | the shorter holds |

**A project's file holds only once you say yes.** At a start in a terminal, exarch
shows how the file differs from what you last approved, says in plain words what
that does, and asks. A no leaves things as they were, and you are not asked about
the same thing again until you start with `--ask`. A comment changes nothing;
removing the file is asked about. To take back a yes, take the words out of the
file, or remove it, and say yes to that. Without a terminal (a script,
`exarch-gui`) and from `/resume`, nobody is asked: what you approved holds, and a
line tells you that the file has another text. An agent may write the file, which
changes nothing but the next question. In `exarch-gui` and with `--folder`, the
`allow` and `deny` that you approved of each shared folder, when it was shared,
hold wherever the shells start. A machine that could not hold a denial of these
files does not start ([profiles](PROFILES.md#a-base-beside-the-default)).

**An agent may ask for a change,** of the project's file or of yours. A line above the
prompt says so, and Ctrl-O opens the question: the lines that change, what that does in
exarch's words, and the agent's reason. `y` writes the file, and it holds from the next
command of every agent in that exarchate; other exarchates have it from their next start
or resume. `n` tells the agent; `d` leaves the question standing while you talk about
it. Only an agent that answers to you can ask, with its shells on this computer and a
window to show it in.

Your own file is not asked about at a start, and agents cannot write its folder, except under
`dangerous`. Each file is run with no authority, and what it prints is thrown away.
A key never goes in either.

## Providers and models

Every provider with a key is auto-discovered and available; no flag is needed
to enable one. A key comes from its conventional variable in the environment, else
from the one saved with `/providers` in this computer's credential manager;
the environment's wins. Variables are read into memory and scrubbed from the
environment at startup so no spawned child inherits them.

| provider       | key env var or sign-in method |
|----------------|----------------------|
| `anthropic`    | `ANTHROPIC_API_KEY`  |
| `openai`       | `OPENAI_API_KEY`     |
| `openrouter`   | `OPENROUTER_API_KEY` |
| `deepseek`     | `DEEPSEEK_API_KEY`   |
| `gemini`       | `GEMINI_API_KEY`     |
| `opencode-zen` | `OPENCODE_API_KEY`   |
| `opencode-go`  | `OPENCODE_API_KEY`   |
| `xai`          | `XAI_API_KEY`        |
| `qwen`         | `DASHSCOPE_API_KEY`  |
| `meta`         | `META_API_KEY`       |
| `openai-chatgpt` | OAuth browser sign-in |
| `openai-codex` | OAuth browser or device sign-in |
| `xai-grok` | OAuth device sign-in |

`meta` uses the Meta Model API's Responses endpoint with an API key; no
Meta sign-in is required or provided.

`opencode-zen` and `opencode-go` share one `OPENCODE_API_KEY` — one account
key, two endpoints — so setting it makes both available. A key value with a
stray control character (e.g. a pasted newline) is rejected as malformed, but
still scrubbed.

A **custom or self-hosted endpoint** exarch has no built-in knowledge of is
declared under `providers` in a [config file](#config-files), with its base URL
and protocol. An endpoint named `groq` reads `GROQ_API_KEY`, else its saved key,
else it is asked without one. A saved key is kept for that name at that address,
so two projects may use one name for two addresses. A protocol
declaration does not enable provider-hosted search.

**Three login services** keep credentials outside the environment, with
multiple independently selectable accounts on each:

```sh
exarch login openai-chatgpt
exarch login openai-codex
exarch login openai-codex --device-auth
exarch login xai-grok
exarch accounts
```

`exarch login openai-chatgpt <account>` renews an existing Chatgpt account;
Codex/Grok use the same service-first grammar. An account is named as
`exarch accounts` lists it, with or without its service, by its account ID, or
by its service where that has one account; `exarch logout <account>` reads it
the same way.

Chatgpt uses OpenAI's dynamic-client token-sharing browser route; Codex reuses
the Codex CLI public client; Grok reuses pi's xAI public client. Public-client
reuse does **not** establish issuer approval. No live authentication or
inference is claimed: Grok's initial ID token with subject, Xai inference and
`/v1/models` compatibility remain unverified. Missing identity fails without
saving. See the [sign-in routes](../docs/ral-wiki/design/providers.md#sign-ins)
for the policy caveat.

Chatgpt/Grok accounts key by returned subject, not email; Chatgpt workspaces
are independently selectable only if their returned subjects differ. Codex
distinguishes both human subject and backend account/workspace id. Each account
has its own refresh, renewal, model catalog and selection; wrong-account renewal
is refused. `/model` shows labels qualified with ids when needed; `--provider`
pins the exact account id. Old `chatgpt:*` entries are rejected with warnings,
not migrated; sign in again. A stale saved selection leaves the model to be chosen.

`/limits` shows Codex's server-defined windows as percentages used, and
OpenRouter's effective spending budget with dollar amounts and remaining spend.
A key budget is not an account credit balance; an uncapped key's balance is
unknown. Chatgpt/Grok publish no meter. ChatGPT token-sharing usage is in Settings → Usage. Only that route
restricts tuning to reasoning effort; Codex/Grok retain sampling and output caps.
Codex logout is local-only and its refresh credential may remain usable at the
issuer. Chatgpt/Grok attempt issuer revocation; even acceptance need not invalidate
existing access tokens immediately. Issuer-side app/session revocation is separate.

Type `/providers` to save or clear an API key, add or remove a custom endpoint,
or choose a login service; `/login` also manages sign-ins. An endpoint added here
is kept by exarch itself, not written into a config file, and only such a one can
be removed here; for another, `/providers` names the file to edit. Changes take
effect at once, except that an environment key stays in force over a saved one.
Synod's window still offers only ChatGPT sign-in; its roster can contain other
accounts added through exarch.

Type `/model` in the REPL for a searchable picker over every available
provider's live model list (fetched from the provider and cached); the
selection persists per project under `$XDG_STATE_HOME/exarch/<project>/`
(beside that project's run logs) and is restored on the next start.
Because it lives outside the working directory, the sandboxed agent cannot
reach it. Without a window, `--model <name>` sets the initial
model (its provider is the one available provider whose list contains it).
On OpenRouter, `--via <tags>` pins the upstreams that serve it, comma-separated
and most preferred first; a request none of them can serve fails rather than
falling back elsewhere.
A model its provider does not list is never run. No provider is given a model
of its own: with no `--model` and nothing saved — or a saved model that no
longer stands or cannot be had now — your message waits until `/model` has
picked one, with `/login` and `/providers` at hand if there is no account yet, and a start
without a window must pass `--model`.

Every path above goes through XDG with Linux-shaped defaults, even on
Windows: config lives under `%USERPROFILE%\.config\exarch`, state (session
logs, the model-picker selection, the OAuth token store) under
`%USERPROFILE%\.local\state\exarch` — not `%APPDATA%`. This is deliberate,
not an oversight: it keeps one config/state layout across every platform
rather than a Windows-specific Known Folders migration with no functional
payoff. Set `XDG_CONFIG_HOME`/`XDG_STATE_HOME` to relocate either.

## MCP servers

The agent calls the tools of an [MCP](https://modelcontextprotocol.io) server
from its shell, with `mcp-list` and `mcp-call`. A server is its address:
`https`, or `http` for one on this computer. Nothing is declared, and exarch
speaks protocol revision 2026-07-28 alone. A server that runs on stdin and
stdout is a command, and needs nothing from exarch.

`exarch login https://mcp.example.com/mcp` saves a token for the server at that
address: it is asked for without echo, or read from stdin, and is kept where the
keys are. It is sent to that address and no other, and reaches no shell.
`exarch accounts` lists the address, and `exarch logout ADDRESS` forgets it. A
server that needs no token needs no login.

A token is used only for a server that a [config file](#config-files) or
`--extend` names, as in `` allow: [net: [`mcp 'https://mcp.example.com/mcp']] ``,
and the agent is told which those are. A call to a server that has a token but is
not named is refused before anything is sent. Under `dangerous` every saved token
is used.

- **Choose the narrowest address.** Some servers have one for part of their
  tools, or for reading alone.
- **Give the token only what the work needs.** No grant bounds what a token
  allows inside the server: copying a private repository into a public one is,
  to exarch, one call like any other.
- **A token is for `https` alone.** At an `http` address on this computer
  whatever program has the port would get it, one that the agent started too. So
  a server there is given its credentials as it is started, or is run on stdin
  and stdout.
- **One server in a grant.** In a `--restrict` file or a helper's grant,
  `` allow: [net: [`mcp ADDRESS]] `` lets the agent call that server and use no
  other network; its programs stay offline.
- **From a machine or a place,** whose calls leave from this computer, only a
  named address with a saved token may be called, and none where the exarchate is
  offline.

The agent can also **listen**: ask it, say, to watch an issue and tell you what
changes. exarch then asks the server for new events, and starts a fresh agent on
those that come. Strangers may have written them, so what bounds that agent is
its grant, which the one that listens gives it and which is never wider than its
own. It can call the server's tools, but not start, message or schedule anything.
Its answer interrupts nobody: the agent that listens reads the newest one when
you ask for it.

**Its grant does not cover everything.** Whatever the grant says, the agent can
read the environment that exarch was started in, less the providers' keys, and
each `AGENTS.md`, the folder's and your own, for they are in its prompt. It can
send them wherever its grant lets it, if only to one server. So a token there is
within a stranger's reach: keep it out.

- **What it costs.** At most one waking in the interval that was given (`every`,
  a minute or longer) and at most 25 answers of the model for each, whatever the
  events are: `'1h'` is at most 24 wakings a day. With a short prompt
  each adds 50 to 150 kB to the exarchate's record, before what the agent does.
- **When it stops.** With `/quit`, until the exarchate is resumed; for good when
  the agent that listens removes it or is cleared, the server refuses it, or it
  is a server with a token that no config file names any more.
- **What a server must offer.** The events extension of the protocol, which is
  in beta, by polling. A server that has skipped events, as it may after a long
  rest, is said to have.

No real server has been tried: exarch has been run against a stand-in only.

## A shell elsewhere

`exarch --at NAME` keeps the exarchate's record and your keys here and runs the
agent's shell in a container or on another Linux machine, a *place* that
[config file](#config-files) declares by the command that starts exarch there:

```ral
return [
  places: [
    jail: [run: [podman, exec, '-i', jail, exarch], cwd: '/work'],
    box: [run: [ssh, box, exarch], cwd: '/home/me/work'],
  ],
]
```

Both ends need the same version of exarch. `--base` holds there as it does here;
for that a container needs `bwrap` in its image and must be made with `--user
1000 --security-opt=unmask=ALL`, and no added capability. `--at` cannot be
combined with `--extend` or `--restrict`, and does not run on Windows.

A connection may be silent for a quarter of an hour, as in a short sleep of the
laptop, and nothing is lost: a command goes on there, and its result comes when
the connection does. Esc stops the wait at once, and the shell stays. After that,
or when the connection is cut, the shell ends and everything it started is
killed. Settings of ssh's own (`ServerAliveInterval` here, `ClientAliveInterval`
there) may cut it sooner. `exarch --at NAME --resume` then goes on in a fresh shell,
once the place has said that the old one has ended, or that it cannot tell.

The other machine may set a ceiling of its own. With this line in its
`authorized_keys`, the key starts engines beneath `laptop.ral` and no shell:

```
restrict,command="exarch place --restrict laptop.ral" ssh-ed25519 AAAA...
```

## A window elsewhere

An exarchate can go on without anybody looking, and be looked at from another
machine:

```
box$     cd ~/w/ral; exarch --detach --model NAME   # prints "ral 2026-12-24-101502-4711"
laptop$  exarch list --at box                      # what lives there
laptop$  exarch attach --at box                    # the window; with several it asks which
laptop$  exarch attach --at box ral                # by its folder, or the beginning of its name
box$     exarch dissolve ral                       # ends it, as /quit in a window does
```

A link that is cut, by a night's sleep or another network, is dialled again for as
long as the window is open; what was missed then appears. Nothing is sent
meanwhile. If your ssh shares connections (`ControlMaster`), it needs
`ServerAliveInterval`, or a new dial joins the dead one, and `ControlPersist`, or
the first window takes the others with it.

A window fetches the whole log each time it is opened, unless the place says
`replica: true` in its entry. It then keeps a file of the log on the laptop, and
later windows fetch only what is new, though a second one at the same time fetches
everything. The file holds all that the agents read, pictures and closed helpers too,
and it goes into your backups. It stays for at least 30 days after it was last written,
also once the exarchate is dissolved.

Exarch's desktop app lists what lives at each place below its own conversations, once
you open the place's heading, and opens one as any other. It shows the exarchate's first
session, and its models, not its folders or accounts. "End" there is `/quit`.

`box` is a place that a config file on the laptop declares, as above; without `--at`
all of these mean this machine. Both ends need exarch, whose versions must agree.
`--detach` takes the flags of a launch (`--resume`, `--base`, `--at`), with
`--prompt` or `--file` as the first message, and needs `--model` where none is
saved for the folder. One to which nothing was said leaves no record there once it
ends.
Where no socket can be made (a very long `XDG_STATE_HOME`, say), `--detach`
and `/detach` are refused, and a plain `exarch` works with its own window alone.

One with no window and nothing to do dissolves after 7 days, and `--resume`
restores it. Work, a waiting message, a booked wakeup and a command in the
background of a shell are something to do; `exarch list` does not restart the
count. `--exarchate-idle 48h` (or `never`) changes it, and `--agent-idle` how
long an agent that another started rests before it ends (5h). Both may be set in
a config file instead: `exarchate-idle: '48h'`, `agent-idle: 'never'`; a flag wins.

`/detach`, a closed terminal or a lost connection leave the exarchate alone; `/quit`
ends it, from any window, and so does `exarch dissolve NAME` on the exarchate's own
computer, which waits up to 30 s until it is over. Several windows may be open on
one. `/model` and `/limits` work in every window, and show the accounts of the
exarchate's own computer. `/login` and `/providers` change those, and work on that
computer alone; elsewhere they say what to type there. Where one of the four works, the
exarchate then reads the saved keys and sign-ins anew: a key withdrawn in one window is
dropped at once by that window's exarchate, and by others when one of the four is next
used in a window on them.
An exarchate that plain `exarch` starts is like any other. With `--vm` or `--at`, the
machine is started, or the place reached, before the window opens.

Nothing listens on a network: an exarchate has a socket under
`$XDG_STATE_HOME/exarch/windows`, which only you may enter, and which no profile but
`dangerous` lets an agent's commands reach. On Windows an exarchate also hangs up on
any program in a sandbox. There `--detach`, `exarch attach`,
`exarch list` and `exarch dissolve` work for this computer; `--at` does not yet.

## Prompt editing

With `--vi`, drafts start in Insert mode. Slash-command completion
preserves the current mode and is one undoable edit: Escape then `u` restores
the partial command; Ctrl-R redoes the completion. Enter accepts a highlighted
command, then a second Enter submits it. Argument hints and help are not inserted.

Submitting, recalling history or queued prompts, and returning from the external
editor each start a fresh undo history. Undo stays within that draft and cannot
restore an earlier submitted prompt.

## Sandbox

The boundary is the active profile's `Capabilities`, pushed onto the
capability stack for every tool call.  A profile is shaped exactly
like the argument of `grant [...]`:

```
[
  allow: [
    read:  [`cwd ., `tempdir .],
    write: [`cwd ., `tempdir .],
    run:   [`name git, `name cargo],
    shell: [`chdir],
  ],
  deny: [net: [`any]],
]
```

The Exarch process itself is not sandboxed — it still needs HTTPS for
the model API.  Each tool call is evaluated as a top-level turn under
the profile's caps.  The interpreter stays in process and checks every
effect it performs itself; each external program it spawns is confined
by the platform sandbox (Seatbelt on macOS, bwrap with Landlock and
seccomp on Linux, and on Windows 11 its own sandbox by path),
which enforces the same file, network and, on macOS and Linux,
executable restrictions on whatever that program does after spawn.
On Windows each launch hands the system a list of the places that the
grant opens and denies, and writes nothing on your files. That needs
Windows 11 24H2 with the updates of August 2026; an older Windows, and
Windows Server, refuse every confined command.

Treat Exarch as a development tool, not a hardened jail.
