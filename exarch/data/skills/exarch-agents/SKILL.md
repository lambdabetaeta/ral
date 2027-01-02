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

No named profile withholds an environment variable; a record can, with `allow: [env: []]`. A helper's prompt shows its grants. A post does not change them.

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
map { |job| exarch-agents `await $job[name] } $jobs
```

## Follow up

A private post that tags a helper corrects it while it runs, or gives one that has replied a related task: it still has its context and shell. `await` it again, or end your turn: its next notice comes.

```ral
exarch-board `post [as: `private, text: ##'@notes-a Do the same for notes/c.md, in the same shape.'##]
```

A helper that needs something from you asks: answer with a post that tags it. Helpers may also post to each other, so tell those who work side by side each other's names, and a theme to post their findings under. Dismiss a helper that you are done with.

## Stages

A script in a `spawn` starts the stages and waits for each, while you end your turn; its end wakes you, and `await $review` prints the verdict.

```ral
let review = spawn 'review' {
    let found = par { |area|
        exarch-agents `start [
            prompt: "Look for bugs in src/$area/; do not edit. Reply [bugs: [[file: Str, line: Int, why: Str]]].",
            name: "find-$area", type: `amnemon, grant: `read-only, model: `inherit
        ]
        let answer = exarch-agents `await "find-$area"
        return $answer[reply][bugs]
    } ['parser', 'solver'] $[8]
    let bugs = concat $found
    if $[!{length $bugs} == 0] { echo 'no bugs' } else {
        exarch-agents `start [
            prompt: "Judge each of these against the code; do not edit: !{to-json $bugs}
                     Reply [real: [[file: Str, line: Int, why: Str]]].",
            name: 'judge', type: `amnemon, grant: `read-only, model: `inherit
        ]
        let verdict = exarch-agents `await 'judge'
        to-json $verdict[reply][real]
    }
}
```

A name is never used twice in a session: a script that starts `judge` each round must number them.

Start and await a helper in one branch. End in text and decode it where you use it. Dismiss a helper once you have its answer, if there are many. A helper outlives the script that started it.
