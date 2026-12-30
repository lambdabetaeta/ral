---
name: exarch-flags
description: Every flag and subcommand of the `exarch` command, as `--help` prints them. Use for the exact name or meaning of one; you cannot run `exarch` yourself.
---

# The `exarch` command

```
A coding agent whose only tool is the ral shell.

Plain `exarch` begins an exarchate in this folder and opens a window on it. An exarchate is an
exarch process with its agents and the record of their work. Once you have said something to it, it
outlives its window: `exarch attach` comes back to it while it lives, and `--resume` after it has
ended. `/quit` ends it.

Usage: exarch [OPTIONS]
       exarch <COMMAND>

Commands:
  login     Sign in to a plan (openai-chatgpt, openai-codex, xai-grok), or save an MCP server's
            token
  logout    Sign out of a plan, or forget an MCP server's token
  accounts  List the accounts signed in, of every service, and the MCP servers with a saved token
  export    Write out one agent's transcript from an exarchate's record
  attach    Open a window on an exarchate that lives
  list      List the exarchates that live: name, folder, model, and whether each is at work
  dissolve  End an exarchate that lives, as `/quit` in a window on it does
  help      Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version

Model:
      --model <MODEL>
          The model to start on; by default, this folder's last.
          
          It is saved for this folder's next start. With nothing saved, a window waits for `/model`,
          and a start without a window is refused. A resumed exarchate keeps its own unless you name
          one.

      --provider <PROVIDER>
          The provider or signed-in account to use.
          
          A service such as `anthropic`, an account ID, or an account as `exarch accounts` lists it.
          Without `--model`, this folder's last model is taken if it ran there, and otherwise a
          window waits for `/model`.

      --effort <RUNG>
          Reasoning effort: auto, zero, low, med (the default), high, xhigh or max

      --max-tokens <N>
          Limit each request's output tokens; by default, the model's own limit holds.
          
          Not sent to a service that you pay by a plan.

      --via <TAGS>
          The upstreams that may serve `--model` on a routing service.
          
          Endpoint tags as `OpenRouter` lists them, such as `deepinfra/fp8`, comma-separated and
          most preferred first. A request that none can serve fails rather than go elsewhere. The
          tags are saved with the model.

      --role <NAME=MODEL>
          A model that agents may start others on: NAME=MODEL.
          
          Repeat it for more roles. An agent started on `role 'NAME'` runs on MODEL, with this
          launch's `--effort` and `--max-tokens`; others run on the model of the agent that started
          them. Roles are not saved: a resumed exarchate needs them again.

      --role-provider <NAME=ACCOUNT>
          A role's account, as for `--provider`: NAME=ACCOUNT

      --role-via <NAME=TAGS>
          A role's upstreams: NAME=TAGS, with TAGS as for `--via`

What the agent may do:
      --base <NAME>
          The permissions to start from; by default `reasonable`.
          
          `reasonable` suits everyday work, `edit-only` allows edits, but no git and no toolchains,
          `read-only` writes only to scratch space, `minimal` allows system tools, the working
          folder and the network, and `confined` is an offline build jail. The last four withhold
          the GPU, except on Windows. `dangerous` restricts nothing: use it only where something
          else, such as a container, is the boundary. Where files are restricted the agent cannot
          reach exarch's credentials or the `--extend` and `--restrict` files, and where commands
          are it cannot run exarch. A resumed exarchate keeps its own unless you name one.
          
          The default is `reasonable` with what your `config.ral` and the project's approved
          `.exarch/config.ral` allow and deny. Another base stands beside that, and only what both
          allow is allowed. Under `dangerous` neither file's grant holds, and with `--vm` only what
          they deny.

      --extend <FILE>
          Add a ral file's allowances and exclusions to the base permissions.
          
          It is applied before any `--restrict`, and never found by itself. An allowance only adds,
          and an exclusion always wins.

      --restrict <FILE>
          Narrow the permissions with a ral file; repeat it for more.
          
          The agent may do only what every file allows, each read as if alone on the base. A program
          that a file names under `run` becomes readable for that file alone.

      --ask
          Ask again about the project's `config.ral`, if you said no to what it says

Where the agent works:
      --vm
          Run the agent's shell in an isolated Linux virtual machine.
          
          Each `--folder`, or else this folder, is shared into it, and there the agent holds its
          `--base` permissions. A resumed exarchate gets a new machine, with only what the shared
          folders hold. It needs a Mac with Apple silicon, or Windows with its Hypervisor Platform.
          Not with `--extend` or `--restrict`.

      --folder <PATH[:ro]>
          Share a folder into the virtual machine, read-only with `:ro` after it.
          
          Repeat it for more; none may hold another. Write a folder whose name ends in `:ro` with a
          `/` after it.

      --at <NAME>
          Run the agent's shell at a place that a config file declares.
          
          A container or another Linux machine, declared under `places` with the command that runs
          exarch there, which must be this version. The agent starts in its `cwd` with its `--base`
          permissions; your keys and the record stay here. Where no sandbox can be built, give the
          container `--user 1000 --security-opt=unmask=ALL` and `bwrap`, or use `--base dangerous`.
          Not with `--extend` or `--restrict`.

Coming back:
      --resume [<EXARCHATE>]
          Come back to the exarchate used here last, or to the one named.
          
          Name another by its `record.jsonl`, or the folder that holds it. One that lives gets a
          window as it is, and flags that would change it are refused. One that has ended is
          restored, at rest until `--continue`, `--prompt` or `--file` gives it work. It keeps its
          model, folders and permissions, whatever its `--extend` and `--restrict` files now say,
          unless you give `--base`, but takes what the config files say as it now is. A chat, a
          place or a machine needs `--chat`, `--at` or `--vm` again.

      --continue
          With `--resume`, let your interrupted agents carry on.
          
          No shell command is run again. With `--headless`, exactly one open agent must answer to
          you, and it must have been interrupted.

      --exarchate-idle <DURATION>
          How long an exarchate lasts with no window and nothing to do.
          
          `5m`, `48h`, `7d` or `never`; by default `exarchate-idle` in a `config.ral`, or else 7
          days. Work, a waiting message, a booked wakeup, a background command or an agent that
          listens is something to do. Not with `--headless`, nor with `--prompt` but for `--detach`:
          those end with the reply.

Without a window:
      --file <FILE>
          Read the opening prompt from a file, with a window or without

      --prompt <PROMPT>
          Answer this prompt without a window; implies `--headless`, unless `--detach` is given

      --headless
          Work without a window, on `--prompt`, `--file` or `--resume --continue`.
          
          The reply goes to standard output, and progress, with what the agent says on the way, to
          standard error. It ends once the agent has replied.

      --output-format <FORMAT>
          Format of the result

          Possible values:
          - text: The agent's final reply, as readable ral text
          - json: One JSON object once the agent has replied: the reply, stop reason, turn count,
            duration, token use and cost
          
          [default: text]

      --detach
          Begin an exarchate without a window, and print its name.
          
          `--prompt` or `--file` is its first message, and with no model saved for this folder it
          needs `--model`. It ends by `/quit` or `exarch dissolve`, when its last agent is closed,
          or once idle.

Other:
      --chat
          Talk with the model alone, with no tools and no agent instructions.
          
          The provider's own web search stays, unless the permissions withhold the network. A chat
          is recorded like any exarchate.

      --system <FILE>
          Replace the default persona with the text of these files.
          
          Repeat it to join files in order. Only the persona goes: the instructions on ral, editing,
          tools, tasks, the workspace and skills stay.

      --edit <METHOD>
          Edit tool to teach.
          
          Both tools stay: this changes only what the agent is taught.

          Possible values:
          - replace: Teach the agent to inspect text and replace an exact string
          - hash:    Teach the agent to inspect line hashes and make changes tied to the lines it
            inspected
          
          [default: hash]

      --agent-idle <DURATION>
          How long an agent that another started may rest before it ends.
          
          `5m`, `48h`, `7d` or `never`; by default `agent-idle` in a `config.ral`, or else 5 hours.

      --vi
          Edit prompts with vi keys, starting in insert mode

Examples:
  exarch                                          Begin an exarchate in this folder, with a window
  exarch attach ral                               Come back to the one that lives in the folder ral
  exarch --resume                                 Take up the one used here last, even if it ended
  exarch --model MODEL --prompt 'Why is CI red?'  One question from a script; the reply on stdout
  exarch --base read-only                         Let the agent look, writing only to scratch space
  exarch --vm                                     Work in a virtual machine that shares this folder

Sign in to a plan (openai-chatgpt, openai-codex, xai-grok), or save an MCP server's token.

Add an account, or name one of this service's accounts to renew its sign-in. `/model` chooses
between accounts, and `/login` signs in from a window. For an MCP server, give its address: the
token is asked for, or read from stdin.

Usage: exarch login [OPTIONS] <SERVICE|ADDRESS> [ACCOUNT]

Arguments:
  <SERVICE|ADDRESS>
          The sign-in service (openai-chatgpt, openai-codex, xai-grok), or an MCP server's address

  [ACCOUNT]
          The account to sign in again: as `exarch accounts` lists it, with or without its service,
          its account ID, or the service again where it has one account

Options:
      --device-auth
          Use a device code instead of a browser (Codex; Grok always does)

  -h, --help
          Print help (see a summary with '-h')

Sign out of a plan, or forget an MCP server's token.

Name an account or a server's address, or give `--all`, which signs out of the plans. With neither,
the one account signed in is signed out; where there are several, name one.

Usage: exarch logout [OPTIONS] [ACCOUNT|ADDRESS]

Arguments:
  [ACCOUNT|ADDRESS]
          The account to sign out: as `exarch accounts` lists it, with or without its service, its
          account ID, or a service with one account. Or an MCP server's address

Options:
      --all
          Sign out of every account of every service

  -h, --help
          Print help (see a summary with '-h')

List the accounts signed in, of every service, and the MCP servers with a saved token

Usage: exarch accounts

Options:
  -h, --help
          Print help

Write out one agent's transcript from an exarchate's record.

The exarchate may still be at work: its record is read, checked and synced up to the last whole line
before anything is written.

Usage: exarch export [OPTIONS] <EXARCHATE>

Arguments:
  <EXARCHATE>
          An exarchate's `record.jsonl`, or the folder that holds it

Options:
      --agent <ID|NAME>
          An agent, by ID or name, closed ones too; by default, the one that answers to you.
          
          Give `id:N` where a name is a number.

      --out <OUT>
          Write the transcript to this new file instead of standard output

  -h, --help
          Print help (see a summary with '-h')

Open a window on an exarchate that lives.

It is like the window that began it, but on another machine there is no `/login` or `/providers`.
`/detach`, or closing the terminal, leaves the exarchate alone; `/quit` ends it.

Usage: exarch attach [OPTIONS] [NAME]

Arguments:
  [NAME]
          The folder it works in, by path or name, or the beginning of its own name; not needed
          where only one lives

Options:
      --at <NAME>
          The machine it lives on: a place that your `config.ral`, or this project's approved one,
          declares.
          
          Not the place of the agent's shell, which the exarchate knows itself.

      --vi
          Edit prompts with vi keys

  -h, --help
          Print help (see a summary with '-h')

List the exarchates that live: name, folder, model, and whether each is at work

Usage: exarch list [OPTIONS]

Options:
      --at <NAME>
          The machine to ask: a place that your `config.ral`, or this project's approved one,
          declares

  -h, --help
          Print help

End an exarchate that lives, as `/quit` in a window on it does.

Its windows see it end, and work under way is stopped. `--resume` restores it, unless nothing was
said to it.

Usage: exarch dissolve <NAME>

Arguments:
  <NAME>
          The folder it works in, by path or name, or the beginning of its own name; `exarch list`
          shows both

Options:
  -h, --help
          Print help (see a summary with '-h')
```
