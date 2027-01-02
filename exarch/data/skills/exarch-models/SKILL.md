---
name: exarch-models
description: Models, API keys, sign-ins, custom endpoints, reasoning effort, roles for helpers, usage limits and the provider's web search. Use when the user asks which model runs, wants another, or a provider, key or account is missing or refused.
---

# Models and accounts

## Change the model

- In the window: `/model`, a searchable list of every account's models. It changes the model of the agent whose tab is open, and can set effort, temperature and top-p.
- At a start: `exarch --model MODEL`, written as the provider lists it. Add `--provider NAME` when several accounts list it.

The model and its account are remembered for the folder, and the next start there uses them.

## Give a key

The person types `/providers` and enters the key, or sets the variable before starting exarch:

| Service | Variable |
|---|---|
| `anthropic` | `ANTHROPIC_API_KEY` |
| `openai` | `OPENAI_API_KEY` |
| `openrouter` | `OPENROUTER_API_KEY` |
| `deepseek` | `DEEPSEEK_API_KEY` |
| `gemini` | `GEMINI_API_KEY` |
| `opencode-zen`, `opencode-go` | `OPENCODE_API_KEY` |
| `xai` | `XAI_API_KEY` |
| `qwen` | `DASHSCOPE_API_KEY` |
| `meta` | `META_API_KEY` |

The variable wins over a saved key. It is read once, at start, and removed from the environment, so your commands do not see it. `/providers` also clears a saved key.

## Sign in to a plan

The person types one of these, or `/login` in a window on the computer where exarch runs:

```sh
exarch login openai-chatgpt
exarch login openai-codex                  # browser
exarch login openai-codex --device-auth    # a code, for a machine without a browser
exarch login xai-grok                      # always a code
```

- Each sign-in as another user adds an account. Choose among them with `/model` or `--provider`.
- `exarch login SERVICE ACCOUNT` signs an existing account in again.
- `exarch accounts` lists the signed-in accounts and MCP servers with a token, not API keys.
- `exarch logout ACCOUNT` signs one out; `exarch logout --all` signs out of every plan. A Codex sign-out is local only: the person revokes access in their OpenAI account. The others also ask the service to revoke it.

## An endpoint of one's own

In a `config.ral` (which one, and how to change it: `skill exarch-settings`):

```ral
return [
  providers: [
    work: [endpoint: 'https://llm.example.com/v1/', protocol: 'completions'],
    ollama: [endpoint: 'http://localhost:11434/v1/', protocol: 'completions'],
  ],
]
```

- `protocol` is `completions` (OpenAI chat completions), `responses` (OpenAI Responses) or `anthropic`.
- The address is `http` or `https`, with no user name or password.
- The key is read, at the start, from `NAME_API_KEY` (here `WORK_API_KEY`): the name in capitals, with `_` for anything but a letter or digit. Else it is the key saved by `/providers`. With neither, requests go without a key.
- A variable belongs to one address: a name that would read a built-in service's (`Anthropic`, `opencode`), or that of another endpoint, is refused.

`/providers` can add such an endpoint too, for every folder, and remove the ones it added.

## Effort

The rungs are `auto`, `zero`, `low`, `med`, `high`, `xhigh` and `max`, set in `/model` or by `--effort`. The default is `med`.

- `auto` leaves effort unsaid.
- `zero` asks for no reasoning. A Claude model that always thinks gets `low` instead.

A new start does not remember effort. A resumed exarchate keeps its own.

## Models for helpers

`exarch --role NAME=MODEL` binds a name that agents can start others on, with `` model: `role 'NAME' ``: see `explain exarch-agents`. `--role-provider NAME=ACCOUNT` picks its account, or the endpoint by its name. A role runs at the start's `--effort` and `--max-tokens`. Roles are not saved and cannot be added to a running exarchate: give them at each start and resume. A helper takes a role only if you choose it, else your own model.

## Usage limits

`/limits` shows the usage windows of `openai-codex` and the spending budget of an `openrouter` key. Other services publish none. The budget of a key is not the balance of its account.

When a provider refuses until a given time, an agent that answers to the person in a window books a wakeup and goes on by itself then. A helper does not.

## Web search

The provider searches the web for you with `anthropic`, `gemini`, `openai` (Responses models), `openai-chatgpt` and `openai-codex`. It is off when your permissions withhold the network, as `confined` or `` deny: [net: [`any]] `` does (`skill exarch-sandbox`), or when the machine's `/etc/exarch/net-policy.ral` says `search: false`.

## When it goes wrong

- "listed by more than one available account": add `--provider`.
- "not listed by any available account": check the spelling in `/model`, and that the account has a key or sign-in.
- No model chosen: a window waits for `/model`; a start without a window needs `--model`.
- A resumed exarchate refuses `--effort`, `--provider` or `--max-tokens` alone: give `--model` too.
- A saved key "was not saved for" an address: the endpoint has moved. Enter the key again in `/providers`.

## Rarely needed

- `--max-tokens N` caps each reply's output. `openai-chatgpt` ignores it.
- `--via TAGS`, with `--model`, pins the upstreams that serve an OpenRouter model, most preferred first. If none can serve, the request fails.
- `EXARCH_CODEX_CLIENT_VERSION` sets the client version stated to Codex, which decides the models it lists.
- Model lists are kept for six hours.
- A quiesced agent (finished or stopped) may make up to ten requests to shorten its context before the provider's cache of it lapses.
