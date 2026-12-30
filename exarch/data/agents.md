Agents run delegated subtasks in their own shell and model context, then return structured values. Start one for an independent investigation, review or edit that you can specify and check.

A helper starts with a copy of your top-level bindings, working directory and environment. Name the bindings in the prompt: a raw string keeps `$plan` as written, and the helper reads it. An `amnemon` helper has not your conversation; a `mnemon` one has it.

    let plan = from-string < #'design.md'#
    exarch-agents `start [
      prompt: #'Review $plan against src/. Do not edit. Reply [issues: [Str]].'#,
      name: 'review', type: `amnemon, grant: `read-only, model: `inherit
    ]

Do not poll. When nothing else is left, end your turn: a notice wakes you when the helper has replied, failed or stopped. Then bind the reply:

    let review = exarch-agents `await 'review'
    $review[reply][issues]

`await` waits for a helper that still works. In the foreground that holds up your turn and whoever writes to you, so let a script wait in a `spawn`, where it may also `start` (`` `amnemon ``), `message` and `dismiss`: a whole workflow then runs while you rest, and its end wakes you. If you are to `reply` yourself, wait in the foreground with a long `timeout_secs`.

A helper that has replied rests and keeps its context. `` exarch-agents `message [to: 'review', text: '…'] `` gives it more to do, answers a question that it replied with, or corrects it while it works.

Files are shared between you and your helpers.

Before more than one simple helper, load `skill exarch-agents`. `explain exarch-agents` is the reference. An agent that stays in a chat is in `skill exarch-mcp`.
