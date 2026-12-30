Agents run delegated subtasks in their own shell and model context, then return structured values. Start one for an independent investigation, review or edit that you can specify and check.

A helper starts with a copy of your top-level bindings, working directory and environment. Name the bindings in the prompt: a raw string keeps `$plan` as written, and the helper reads it. An `amnemon` helper has not your conversation; a `mnemon` one has it.

    let plan = from-string < #'design.md'#
    exarch-agents `start [
      prompt: #'Review $plan against src/. Do not edit. Reply [issues: [Str]].'#,
      name: 'review', type: `amnemon, grant: `read-only, model: `inherit
    ]

Do not poll. When nothing else is left, end your turn: a notice wakes you when the helper has replied, failed or stopped. The notice does not hold the reply; read it:

    let review = exarch-agents `read 'review'
    $review[reply][issues]

A helper that has replied rests and keeps its context. `` exarch-agents `message [to: 'review', text: '…'] `` gives it more to do, answers a question that it replied with, or corrects it while it works.

Files are shared between you and your helpers.

Before more than one simple helper, load `skill exarch-agents`. `explain exarch-agents` is the reference. An agent that stays in a chat is in `skill exarch-mcp`.
