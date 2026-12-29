Agents run delegated subtasks in their own shell and model context, then return structured values. Use them for independent investigations, reviews, or edits you can specify and check.

Prepare inputs in bindings, including reusable helper blocks. A child receives a snapshot of your bindings, cwd, and environment at start; later definitions do not propagate. Pass binding names in raw prompts, not copies of their contents. Give the child a bounded task and an explicit reply shape. Use `amnemon` when the task can be described in a prompt that points to bindings or files; use `mnemon` when it needs your conversation before this turn:

    let plan = from-string < #'design.md'#
    exarch-agents `start [
      prompt: #'Review $plan against src/solver/. Identify correctness issues; do not edit. Reply [verdict: `ok|`revise, issues: [[file: Str, line: Int, why: Str]]].'#,
      name: #'plan-review'#, type: `amnemon, grant: `read-only,
      model: `inherit
    ]

Do independent work while the child runs. Do not poll: if nothing remains, end your turn and wait for its notice, as for a `spawn`ed worker. Then bind the reply and inspect the fields you need:

    let review = exarch-agents `read #'plan-review'#
    [verdict: $review[reply][verdict], issues: $review[reply][issues]]

A message corrects a running agent, or gives one that has replied, which keeps its context and shell, a related task. Wait for its next notice before reading again:

    exarch-agents `message [
      to: #'plan-review'#, text: #'Check src/parser/ for the same error-precedence issue. Return the same shape.'#
    ]

Messages between agents are notes, except your messages to your own helpers: each is owed a reply. A helper that needs something from you replies with its question; answer it with a follow-up message.

Files are shared. Give concurrent editors non-overlapping write grants when starting them, and inspect the changes after they reply:

    grant: `restrict [allow: [read: [`cwd #'.'#], write: [`cwd #'src/solver/'#]]]

`` exarch-agents `stop NAME `` ends a descendant's current exchange and nothing else; `` exarch-agents `dismiss NAME `` ends one of your own helpers and all below it.

To stay in a chat, or to hear other events of an MCP server, start an agent that listens. What comes is its mail, and it remembers; only the server's `send` answers anyone there. Strangers write what it reads, so give it the least grant that does:

    exarch-agents `listen [
      server: 'http://127.0.0.1:8931/mcp', event: 'message', arguments: [channel: 'ral', topic: 'deploys'],
      name: 'deploys', model: `inherit,
      grant: `restrict [allow: [read: [], write: [], run: [], net: [`mcp 'http://127.0.0.1:8931/mcp'], gpu: [], editor: [], shell: [], env: []]],
      prompt: 'Answer questions about ral.'
    ]

A human may resume a resting helper quietly: you see its published status, but receive no model notice for that work.

`explain exarch-agents` has the grants, models, limits and answers of every operation.
