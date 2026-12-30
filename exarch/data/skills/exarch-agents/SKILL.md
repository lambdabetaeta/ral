---
name: exarch-agents
description: How to do a job with helper agents. Use before delegating more than one simple task.
---

# Jobs with helpers

`explain exarch-agents` has every tag, field and refusal.

## Delegate

- Bind the inputs with `let` outside every block, and so any function that the helper should call. Name them in a raw prompt instead of copying their contents. A helper does not see a block's parameters or `let`s, nor what you define after its start.
- Give a bounded task and say the shape of the reply.
- Use `` `amnemon `` when the prompt and what it names say enough, `` `mnemon `` when the helper needs your conversation.
- Do your own work meanwhile. When it is done, end your turn and wait for the notice. Then bind the reply and print only the fields that you need.

## Permissions

Give what the task needs. A grant only narrows yours.

- `` `inherit `` keeps yours.
- `` `confined ``: the working tree and scratch, local tools; offline, no GPU.
- `` `read-only ``: reads the project, writes only scratch; no GPU.
- `` `edit-only ``: edits the project; no git, no language toolchains, no GPU.
- `` `reasonable ``: everyday development tooling, the GPU included.
- `` `restrict `` takes your own rules (`explain grant`).

No named profile withholds an environment variable; a record can, with `allow: [env: []]`. A helper's prompt shows its grants. A message does not change them.

`read` and `write` are one subject: an `allow` that names either allows only what the two list. Give editors that run at the same time write grants that do not overlap, and inspect what they changed:

```ral
grant: `restrict [allow: [read: [`cwd .], write: [`cwd src/solver/]]]
```

On Unix, this keeps every read that you have and narrows only the writes:

```ral
grant: `restrict [allow: [read: [`any], write: [`cwd src/solver/]]]
```

This keeps all as it was but the writes in one folder:

```ral
grant: `restrict [deny: [write: [`cwd tests/]]]
```

None of these narrows what may run.

## Several at once

```ral
let note-a = from-string < notes/a.md
let note-b = from-string < notes/b.md
let jobs = [
  [name: 'notes-a', prompt: #'Summarise $note-a. Reply [topic: Str, claims: [Str]].'#],
  [name: 'notes-b', prompt: #'Summarise $note-b. Reply [topic: Str, claims: [Str]].'#]
]
for $jobs { |job|
  exarch-agents `start [
    prompt: $job[prompt], name: $job[name],
    type: `amnemon, grant: `confined, model: `inherit
  ]
}
```

After both notices, collect the replies:

```ral
map { |job| exarch-agents `read $job[name] } $jobs
```

## Follow up

A message corrects a running helper, or gives one that has replied a related task: it still has its context and shell. Wait for its next notice before you read again.

```ral
exarch-agents `message [to: 'notes-a', text: 'Do the same for notes/c.md, in the same shape.']
```

A helper that needs something from you replies with its question: answer with a message. Dismiss a helper that you are done with.

## Stages

A later stage takes what an earlier one found. Start the first stage and end your turn. `area` is a block's parameter, so double quotes put its text into the prompt:

```ral
let areas = ['lexer', 'parser']
for $areas { |area|
  exarch-agents `start [
    prompt: "Find unhandled errors in src/$area/. Do not edit. Reply [issues: [[file: Str, line: Int, why: Str]]].",
    name: "scan-$area", type: `amnemon, grant: `read-only, model: `inherit
  ]
}
```

Once every notice has come, bind the results and give them to the next stage:

```ral
let found = map { |area|
  let r = exarch-agents `read "scan-$area"
  return $r[reply][issues]
} $areas
exarch-agents `start [
  prompt: #'Try to refute each entry of $found. Reply [confirmed: [[file: Str, line: Int, why: Str]]].'#,
  name: 'judge', type: `amnemon, grant: `read-only, model: `inherit
]
```
