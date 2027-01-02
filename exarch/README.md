# exarch

A tiny coding agent in the spirit of swe-bench's mini-agent. It loops a
chosen LLM provider against a single tool — `ral` — that evaluates a
ral source string in process against a persistent `Shell`.

Each command the model emits is evaluated under a grant, made from a
profile, so ral's own `grant` mechanism scopes file and exec access.  Six profiles ship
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

On Windows (on ARM64, the names end in `-windows-arm64`):

```powershell
Expand-Archive exarch-windows.zip -DestinationPath exarch-windows
.\exarch-windows\exarch-windows.exe
```

On Linux the sandbox needs `bwrap`, from the package `bubblewrap`.

Unix executables likewise keep their platform names. If installing on `PATH`,
rename the executable to `exarch` (`exarch.exe` on Windows). Retain `NOTICE`,
`LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-EDTUI`, and `THIRDPARTY-EXARCH` with
your installation; the archive includes all five. `LICENSE-EDTUI` is the
vendored editor's verbatim MIT licence, not a replacement for the Apache-only
portions described in `NOTICE`; `THIRDPARTY-EXARCH` holds the licences of the
third-party crates compiled in.

## Run

Each linked page below is a skill: the agent opens the same text when you ask it.

```sh
ANTHROPIC_API_KEY=…  exarch                      # a window on a new exarchate
exarch --model MODEL --prompt 'list the rust files'
exarch --detach --model MODEL --file task.md     # goes on with no window
exarch attach                                    # come back to it
exarch --resume                                  # take up the one used here last
```

With no key set, type `/login` to sign in to a plan or `/providers` to enter a
key, and then `/model`.

An *exarchate* is one exarch process with its agents and their record. It can be
left at work, come back to, resumed after it ends, and exported as a transcript:
see [exarch-running](data/skills/exarch-running/SKILL.md). The window's slash
commands and keys are in [exarch-window](data/skills/exarch-window/SKILL.md),
and every flag is in `exarch --help`. `/resume` lists the folder's other
exarchates, and says why one cannot be taken up here.

## Several agents

An agent starts others for parts of its work, each with a shell and a
conversation of its own, and hears of their answers. Esc or `/stop` ends what an agent does now; its
timers and background jobs can start it again. `/dismiss` ends its shell and
background jobs, dismisses its helpers with it, and it never starts by itself.
`/focus NAME` shows it, and writing to it wakes it with a fresh shell and its
whole conversation; only you can wake what you dismissed. All agents of an exarchate
share one message board: a post tags agents with `@name` and themes with
`#word`, and is public or private. `/board` opens it for you, private posts too,
newest first; `/board #theme` one theme, `/board 17` one thread. It is kept beside the
transcript, in `board.sqlite`, and a resume takes it up again. See
[exarch-agents](data/skills/exarch-agents/SKILL.md).

## Config files

`~/.config/exarch/config.ral` is yours, for every project; `.exarch/config.ral`
is a project's. Both say what agents may and may not do, which endpoints and
machines there are, and how long idle agents last, as in
[`examples/config.ral`](examples/config.ral). A project's file holds only once
you say yes to it at a start in a terminal, and an agent can ask you to change
either file. On Windows too they lie under your profile folder, in `.config` and
`.local\state`, unless `XDG_CONFIG_HOME` or `XDG_STATE_HOME` says otherwise.
See [exarch-settings](data/skills/exarch-settings/SKILL.md).

## Providers and models

exarch uses API keys for Anthropic, OpenAI, OpenRouter, DeepSeek, Gemini,
OpenCode, xAI, Qwen and Meta, sign-ins to ChatGPT, Codex and Grok plans, and
endpoints of your own. A key comes from the environment, or is saved with
`/providers` in the computer's credential manager, or in a file where there is
none. See [exarch-models](data/skills/exarch-models/SKILL.md).

About the sign-ins: ChatGPT uses OpenAI's dynamic-client token-sharing browser
route, Codex reuses the Codex CLI public client, and Grok reuses pi's xAI public
client. Public-client reuse does **not** establish issuer approval. No live
authentication or inference is claimed: Grok's initial ID token with subject,
xAI inference and `/v1/models` compatibility remain unverified. See the
[sign-in routes](../docs/ral-wiki/design/providers.md#sign-ins) for the policy
caveat. Signing out need not end access at once: revoke it with the issuer too.

## MCP servers

The agent calls the tools of an [MCP](https://modelcontextprotocol.io) server
from its shell. `exarch login https://mcp.example.com/mcp` saves a token, and a
[config file](#config-files) must allow the server before the token is used. No
grant bounds what a token does inside its server, so give it narrow rights. See
[exarch-mcp](data/skills/exarch-mcp/SKILL.md).

The agent can also start an agent that **listens**, say to be in a chat or to
watch an issue. That agent stays and remembers: what the server tells of is its
mail, and it answers only with the server's own tools. Its tab shows what it
hears, and you may type to it there. [Two chat servers](../chat-servers/README.md),
for Zulip and Discord, come with exarch's source.

Strangers may write what it reads, so what bounds it is its grant, written out
when it starts and never wider than that of the agent that starts it. It can
call tools and set timers of its own, but it starts no agent, no agent hears
from it or writes to it, and it cannot be `/branch`ed. What one person talks it
into stays for those who write after, until you `/clear` it.

**Its grant does not cover everything.** Whatever the grant says, each
`AGENTS.md`, the folder's and your own, is in the agent's prompt. It can send them
wherever its grant lets it, if only to one server: keep secrets out of them.

- **What it costs.** After 50,000 answers of the model in a day, counted from the
  first of them, it stops until you write to it or `/clear` it. Nothing else
  bounds what it spends.
- **When it stops listening.** With `/quit`, until the exarchate is resumed;
  once dismissed, until you write to it; for good when the agent that started
  it ends or is cleared, when the server refuses it, or when no config file lets
  it call the server any more.
- **What a server must offer.** The events extension of the protocol, which is
  in beta, by polling. A server that has skipped events, as it may after a long
  rest, is said to have.

No real account has been tried: exarch and the chat servers have been run
against stand-ins only.

## A shell elsewhere

`exarch --at NAME` keeps the record and your keys here and runs the agent's
shell in a container or on another Linux machine, declared in a
[config file](#config-files):

```ral
return [
  places: [
    box: [run: [ssh, box, exarch], cwd: '/home/me/work'],
  ],
]
```

`exarch --vm` runs it in a virtual machine instead, on a Mac with Apple silicon
or on Windows. See [exarch-places](data/skills/exarch-places/SKILL.md).

## A window elsewhere

An exarchate can go on on one machine and be looked at from another, declared
under `places` here:

```
box$     exarch --detach --model MODEL     # prints its folder and name
laptop$  exarch list --at box
laptop$  exarch attach --at box NAME       # NAME is needed when several live there
```

Nothing listens on a network: the window reaches the other machine by the
command that the place declares. The desktop app also lists what lives at each
place; it shows an exarchate's first session and its models, not its folders or
accounts. See [exarch-places](data/skills/exarch-places/SKILL.md).

## Prompt editing

The prompt box completes slash commands, keeps a history, takes a picture from
the clipboard, and opens in your editor. With `exarch --vi` it takes a subset of
vi keys. See [exarch-window](data/skills/exarch-window/SKILL.md).

## Sandbox

The boundary is the grant in force for every command. The exarch process itself
is not sandboxed, since it needs HTTPS for the model. The interpreter checks
every effect it performs itself, and each program it spawns is confined by the
platform's sandbox: Seatbelt on macOS, bwrap with Landlock and seccomp on Linux,
and a sandbox by path on Windows 11. See [profiles](PROFILES.md) and
[exarch-sandbox](data/skills/exarch-sandbox/SKILL.md). Treat exarch as a
development tool, not a hardened jail.
