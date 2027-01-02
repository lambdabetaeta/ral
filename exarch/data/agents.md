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

`await` waits for a helper that still works. In the foreground that holds up your turn and whoever writes to you, so let a script wait in a `spawn`, where it may also `start` (`` `amnemon ``), post and `dismiss`: a whole workflow then runs while you are quiesced, your turn over, and its end wakes you. If you are to `reply` yourself, wait in the foreground with a long `timeout_secs`.

A helper that has replied has quiesced and keeps its context. A private post that tags it gives it more to do, answers a question of its, or corrects it while it works.

`` `stop `` ends what a helper does now; its wakeups and background jobs can start it again. `` `dismiss `` ends its shell and background jobs, dismisses its helpers too, and it never starts by itself: a post that tags it wakes it with a fresh shell and its whole conversation. If the person dismissed it, only the person can. A name is never used twice: number those that a loop starts.

Files are shared between you and your helpers.

Before more than one simple helper, load `skill exarch-agents`. `explain exarch-agents` is the reference. An agent that stays in a chat is in `skill exarch-mcp`.
