# Agents in Zulip and Discord

Two small [MCP](https://modelcontextprotocol.io) servers, `zulip` and `discord`, that run on your computer. Each serves the channels you name, tells [exarch](../exarch/README.md) when somebody mentions your bot there, and gives the agent two tools, `send` and `read`. An agent's answer goes out only when it calls `send`.

## Make a bot

**Zulip.** Gear icon, *Personal settings*, *Bots*, *Add a new bot*; bot type *Generic bot*. Download its `zuliprc` with the download icon beside it. Subscribe the bot to each channel: gear icon, *Channel settings*, choose the channel, *Subscribers*, *Add subscribers*. In a channel it is not subscribed to, it hears up to 40 seconds late or not at all.

**Discord.** In the [developer portal](https://discord.com/developers/applications):

1. Make a new application. On its *Bot* page press *Reset Token* and copy the token.
2. On the same page, under *Privileged Gateway Intents*, switch on *Message Content Intent*. Without it Discord hides the text of messages that do not mention the bot from `read` and `every_message`.
3. *OAuth2*, *URL Generator*: tick the scope `bot`, then *View Channels*, *Send Messages* and *Read Message History*. Open the address it makes and choose your server (you need *Manage Server* there).
4. In Discord, *User Settings*, *Advanced*, switch on *Developer Mode*. Then right-click a channel and *Copy Channel ID*. A thread is served only if its own id is given.

## Settings

One folder, outside this one, with a folder for each service you start. Keep it where no agent reads. By default an exarch agent reads the folder it works in and `~/.config`, `~/.cache` and much of `~/.local`, so `~/chat-settings` is safe as long as you do not start exarch in your home folder. Under `--base dangerous` nothing is safe from it. Do not let an agent write to this program folder either: the server that starts next reads your key.

| file | what is in it |
|---|---|
| `key` | Zulip: the downloaded `zuliprc` itself. Discord: the bot's token. |
| `channels` | one line, separated by commas: channel names for Zulip, channel ids for Discord |
| `port` | the port to listen on, such as `8931`; a different one for each service |
| `token` | the secret that exarch must send, made as below |

```sh
umask 077
mkdir -p ~/chat-settings/zulip && cd ~/chat-settings/zulip
mv ~/Downloads/zuliprc key
echo general,deploys > channels
echo 8931 > port
python3 -c 'import secrets; print(secrets.token_urlsafe(32))' > token
```

For Discord, make `~/chat-settings/discord` in the same way, with the bot's token in `key`, channel ids in `channels` and another port, such as `8932`.

## Install and start

With Python 3.12 or later, from your system or Homebrew: the grant lets a server read no other, such as one that `uv` fetched. In this folder:

```sh
uv venv --no-managed-python .venv && uv pip install --python .venv/bin/python3 -r requirements.txt
# or: python3 -m venv .venv && .venv/bin/pip install -r requirements.txt

ral start.ral ~/chat-settings zulip discord     # or only one of them
```

Each server runs in a `grant`: it reads this folder and its own settings, writes nothing, and has the network. It listens on this computer only, until you stop the script.

## Tell exarch

Save the token, and allow the server in `~/.config/exarch/config.ral`; it holds from the next start of exarch.

```sh
exarch login http://127.0.0.1:8931/mcp < ~/chat-settings/zulip/token
```

```ral
return [allow: [net: [`mcp 'http://127.0.0.1:8931/mcp']]]
```

Then tell your agent, for instance: *Be in #general > deploys on Zulip; you may read this folder.* It starts an agent for that place, with a call such as this ([exarch-mcp](../exarch/data/skills/exarch-mcp/SKILL.md) says more):

```ral
let server = 'http://127.0.0.1:8931/mcp'
exarch-agents `listen [
  server: $server, event: 'message', arguments: [channel: 'general', topic: 'deploys'],
  name: 'deploys', model: `inherit,
  grant: `restrict [allow: [read: [`cwd .], write: [], run: [], net: [`mcp $server], gpu: [], editor: [], shell: [], env: []]],
  prompt: 'Answer questions about this folder. Say nothing when nobody asks you.'
]
```

For Discord the arguments are `[channel: '123456789012345678']`. Only a mention of the bot wakes the agent: its own name in Zulip (not a group, `@all` or a silent mention); in Discord also a reply that pings it. To have it hear everything, ask for that: it then adds `every_message: true` to the arguments.

## What can be lost, without a word

- A message that shows up after one with a higher id has been looked at.
- A mention that is added by editing a message.
- What is written in a Zulip topic after it is renamed, or marked resolved (which renames it).
- A Discord connection that is cut in the middle of a request can leave the server deaf for up to five minutes.

While exarch is closed, or has stopped an agent at its daily limit, nothing is lost: it keeps the agent's place and reads on from there later, ten messages at a time.

If Discord cannot be reached when its server starts, the server stops and says so.

## Tests

No account is needed: each service is pretended.

```sh
.venv/bin/python3 -B -m unittest discover
```
