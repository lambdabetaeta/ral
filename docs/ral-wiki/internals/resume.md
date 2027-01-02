---
verified_at_commit: 8efb92134
verified_at_date: 2027-01-02
anchors: [ExarchateLock, ValidatedTree, recover::scan, recover::admit, reopenable, preflight, ProviderSource::reopen, recover::plan, Recovery::commit, Replay::accept, Draft, PendingAgent::activate, Headless::run, exarchates::list, exarchates::claim, exarchates::select, exarchates::of_app, window::reopen, Resume::runnable, Resume::sandbox, Sandbox, ShellLocation, Replay::shared, Replay::profile, folders::share_again, recover::launch_header, exarchates::chosen, ProviderSource::account_for]
---

# Resume

**Resume validates an exarchate without changing it, reopens or closes each open helper, plans what the file is owed as one batch, and restores open lives without replaying work.** Storage and certification are in [[internals/session-record|session record]]; threads and engines are in [[internals/agent-lifecycle|agent lifecycle]].

The order is scan, admit, preflight, plan, stop check, commit, assemble, activate. Nothing is written to the record before commit.

## List and claim

- The list is every one of the project's that has a record, the last written first. It takes no lock and writes nothing, but makes the folder of the sockets where there is none. Each is read to the first words said to it, and no further. One lives if somebody answers at its socket.
- An app lists those of all its projects (`exarchates::of_app`), since the row says whether to reopen it in a machine; only Synod, which works in its machine alone, finds unfit one that worked on this computer. In exarch's state it lists only those that an app began. It reopens one that lives over its socket and restores any other.
- Left out: headless runs, and exarchates without words that do not live. One whose first line cannot be read is listed as unfit. The first line also tells the other unfit: one of another `ShellLocation` than the launch.
- **The `ShellLocation` is where the agents work: here, at a place, in a machine, or, in a chat, nowhere.** The first line tells it, and a resume needs a launch of the same one: `--at`, `--vm`, `--chat` or none of them. `/resume` offers those of its own window's shell location, and shows the others with the flag that they need.
- A claim locks, scans, admits and, for local shells, checks the scratch binding. It writes nothing, and a refusal releases the lock. Whether each open human root's recorded selection has an account is asked apart, by the check that reopening makes.
- **A launch chooses its exarchate once**, and the process that it starts takes up that one. A window or `--detach` chooses, finds the recorded folder by the lines of its log that name one (until the exarchate starts, nothing else reads the log to its end), waits for its lock, and hands the served process its path.
- **One taken up from the menu runs on what its own log says.** The launch's `ModelFlags` (model, account, upstreams, roles, effort, output limit) were for the exarchate that the window did not start, and go with it. `--resume --model` names another in the same breath, and that is kept.
- Its sandbox and folder are its own too, whatever the window has.

## The sandbox it had

**A resumed exarchate keeps what was typed for its sandbox, in the folder where it worked, and takes what the config files say as it now is; a `--base` that is typed gives it another sandbox.** So nothing is loosened but by a flag that says so or by the user's own word.

- The log says what was typed of the sandbox (`Sandboxed`, the newest standing): the folder, the name of the profile, and each `--extend` and `--restrict` file *by value*, as it was read. An agent may have changed a file since; `--extend` and `--restrict` files are not read again. The global config file and the approved copy of the project's ([[design/exarch-config-dir|exarch-config-dir]]) are taken as they now are, since both are the user's word, and the log says nothing of them. No agent whose files are confined writes the log ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).
- It is made again as at a launch, against the system as it is now: the name means what this exarch means by it, a place in a grant is resolved anew, and the exclusions are of today's credentials and binary. A link that an agent could have made since is judged as at a launch, by the same call ([[design/capability-freeze|capability-freeze]]). Each agent's recorded narrowings are laid on it. A name that this exarch lacks is refused, with those it has.
- Whoever types `--base` says the whole sandbox, with `--extend` and `--restrict`, which are refused without it; and that is recorded, so that the next resume gives it back.
- **An app's log says no `Sandboxed`; each brief of its folders names the profile instead** (`Brief::profile`, `Replay::profile`). If the product accepts `--base` (exarch-gui) and none is typed, the recorded one is the launch's; a log without one is refused, never read as `reasonable`. Synod sets its own and needs none.
- It works in the recorded folder, wherever `--resume` is typed. If that is gone, if a link has taken its place (which would lead the grants' `cwd` elsewhere; not seen on Windows, where a folder may have been typed through one), or if the log says no sandbox (an app's), it is refused with the command to type, its names quoted (`quoted_any`) so that ral and the other shells read them alike: with `--base` it works in the folder where that is typed. At a place it works where the place's entry has it begin, as before.

## The folders of a machine

**An exarchate that had a machine gets a new one, with the folders that it last shared: what was asked back is not among them** ([[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]]).

- They come from the last `Briefed` line (`Replay::shared`), each under the name and with the access that it had, read-only where the sandbox now confines writes. So `/work/<name>` still means what the transcript says. A `--folder` that is typed gives others instead of them all; an access is loosened in no other way.
- Each is admitted anew under the product's sharing policy (`folders::share_again`). **One that is gone, that a link has replaced or that is no longer admitted is left out, and the person is told which and why;** the agent reads the list.
- The line that begins the new life says the folders again, since a place in the list before may be another's now.
- Agent and person are told that what was installed or saved outside the shared folders is gone (`OldShellStatus::NewMachine`).
- **The exarchate's lock is held until its machine has stopped** (`Guest::end`). Where that is not certain, the lock is held for as long as the process lives, so that no second machine has the folders meanwhile.
- A log may have no such line. Then no folder is shared but those of `--folder`.

## Select and admit

- A target names a managed exarchate or its `record.jsonl`. Without a target, `exarchates::chosen` takes the newest that the list gives and its first lines do not rule out, whether it lives or not. It takes no lock and scans no log. Ruled out are one that has no log or has gone, one without words, and one of another setting; an interactive launch also passes over headless runs and apps', which have a brief and no recorded sandbox.
- **What is chosen is refused when opened, never passed over for an older one**: one that is damaged, held by a process that answers no window, or not admitted.
- **A first message that was cut before its newline was never said**: `launch_header` ends there as at the end of the log, so the exarchate is not listed unless it lives, a later launch's sweep removes it, and it is refused as unbegun where it is named. A whole line that is damaged may hold words, though a scan would drop it as a tear at the end of the log: such a log is listed and kept.
- **One resume waits for its lock one moment in all** (5 s): the command takes one deadline (`ExarchateLock::deadline`) and passes it on, and the lock alone says whether an exarchate is held (`ExarchateLock::by`). A process that starts another to take the exarchate waits for it itself (`exarchates::released`) and refuses then, so that the other does not wait anew. An exarchate that lives and lets a window in is attached to without a wait.
- With the existing exarchate's lock held, scan the measured extent on the handle that will become the writer. The scan accepts each line into a `Replay` (forest, control state, open contexts, each agent's start and last live activity) and sums usage, without buffering the log; recovery's planner drafts its lines onto that same replay. Only a final unterminated fragment or a final syntax or sum failure after the start line is a tear. Foreign shape or records, damage inside the prefix, a refused line and short reads are errors, not tears.
- An admissible exarchate is of the launch's setting and was said something. It has an open human root, since its first agent is never closed ([[internals/agent-lifecycle|agent lifecycle]]). Admission checks that every open root is reopenable (recorded grants open, a complete model selection) and the scratch binding. Headless requires exactly one open root that is not dismissed, and a nonblank prompt or an eligible `--continue` ([[invariants/resume-admission-is-read-only|read-only admission]]). One bounded read obtains the [[internals/context-fold|interrupted-call evidence]].

## Reopen or close

**On resume each open helper is reopened if it can be, and otherwise closed with its descendants.**

- At a place the engines of the exarchate's last life are ended first, and the resume refuses if the place is not reached or one of them lives ([[design/places|places]]). Its scratch is a new one at another path.
- Local scratch is first replaced at the same path by renaming the old directory away, not by emptying it. The exarchate's lock is held through scratch retirement. A lock is not evidence that prior host processes died: a surviving descriptor still reaches the retired object, while reopening the path reaches the new directory. A later start removes what was renamed away, opening each folder that keeps its owner out, as every one of Go's module cache does, while it empties it, and entering nothing that is mounted there; what it cannot remove, it names in the first window or on a headless launch's stderr, and tries again the next time.
- *Preflight* visits open agents parents first and, under the current invocation's recipe and recorded narrowings, checks each, rebuilds its provider, boots its engine and parks its thread. It writes nothing.
- **Roots are strict**: if one cannot reopen, the resume fails and the file is unchanged.
- **One failed helper never fails the resume.** Its failure is an outcome that the planner turns into a close. Its descendants are never booted, and an engine booted for a helper that then fails is ended.
- **A dismissed agent is reopened as the others are, and stays dismissed.** The shell that it is given for its prompt ends at once, so it stands as before, without one; its bookings do not fire, and what waits unread does not make it interrupted. Its opening's note says that it was dismissed.
- A reopened helper keeps its identity, name, transcript, schedules, pins and **recorded model**: it never changes model silently. The provider is built from the recorded selection alone (account, model, upstreams, window, tuning and output cap), reading no catalogue and making no request, so a resume works offline. A withdrawn model fails at its first request, as in a live agent.
- **A human root keeps its recorded model unless the launch names one**, which it then takes; only that change is recorded. A recorded selection equal to the named one shares its provider.
- A helper that owes a reply pays `Failed(Restarted)`, reporting to its parent on the line that opens or closes it; a close's report also gives the reason. A reopened helper then waits, since a restart is not input; its bookings stand, and it takes their wakeups.
- **A parent is not told that a helper owing it nothing was closed.** It can still `await` that helper's last status: the log knows by name every direct helper of its current epoch. An opening note lists only the helpers that survive.

## Plan obligations, not execution

The planner does no I/O. Before any shell is booted the host asks the board for the posts that no line names, without making one; a board that is there and cannot be read refuses the resume, and the refusal says how to go on without it. A board that is gone or older is taken as it is. The planner seals into a draft, under the same checks as a live append:

1. a line for each such post, which tells those whom it tags ([[invariants/a-post-is-durable-before-a-line-names-it|a-post-is-durable-before-a-line-names-it]]);
2. a close for each lost helper, highest ID first;
3. for each surviving agent, highest ID first, so that a parent's opening imports its helpers' reports: retirement of provider-reset bookings and their wakeups if disallowed, settlement of unanswered calls, due fires (none of a dismissed agent), an opening if one is due, then a changed system prompt, for a root a changed model, once the sandbox if `--base` changed it, and the folders of a machine;
4. one staging line for the new seeds, if any.

- Each due booking yields at most one pending wakeup: a one-shot is consumed, a recurring one advances past the resume time.
- A matching staged seed is reserved by kind and exact text on its target root. An abandoned prompt is human input; a stale continuation is withdrawn and does not by itself mark the root interrupted. Interruption is classified before anything is settled or imported: an open job, an already interrupted life, or unreserved human, agent, report, answer or abandoned prompt input suffices. A stopping job does not: the person ended it. Nor does anything of a dismissed agent. Wakeups, commands and surfaces alone do not.
- The pictures of the messages that an opening imports follow its note's row, in the order of the messages. In the note, a message's words end in their count, as `[2 pictures]`, so that the agent can tell whose they are.
- An opening settles the open job, fails an owed request and posts that report to the parent on the same line. A listener's unread server post is reserved, so it is still to be read. The opening imports pending user, agent, report, answer and wakeup text, and the endings of jobs, in post order into one transcript turn, behind exarch's note of what was restored, and withdraws stale commands and continuations. An import opens no job and takes no request to answer. The resulting life is idle or interrupted.
- A supplied prompt is staged for the first open root that is not dismissed, `--continue` for interrupted roots only. A headless continuation of an exarchate that is not interrupted is refused here, since only the fold knows.
- **Every prefix of the batch is a valid log**, from which a later resume with the same outcomes converges on the same facts: each line consumes what caused it ([[invariants/retrying-recovery-preserves-its-decisions|retrying recovery]]). The resume notice distinguishes recovered facts (helpers, wakeups, pins) from lost shell bindings, working directory and workers.

What a cut at each point leaves:

| cut | after resume |
|---|---|
| before a yes's line, or the yes was void | the question stands, or was answered already |
| the yes's line written, the files changed in part, wholly or not at all | the agent is told that the yes was given and not confirmed; the start reads the files, and asks about a project's text that is not approved |
| an answer written, not yet read | the agent reads it |
| `/model` queued | withdrawn with a note, the old model stands |
| a post, before its line is certified | those whom it tags are told; the author hears that its call was cut, and finds the post on the board |
| a parent's private post, so | the helper has the request, which fails as `Restarted` |
| a post that answers, or a reply, before the payment | the parent has the notice and can read the value; the debt is paid `Restarted` |
| a reply, in its batch | it stands, and the call in hand may have run; if the parent has asked again, that debt fails as `Restarted` |
| a Stop whose line a power loss took | interrupted, as if it was not stopped |
| `Stopped`, not yet settled | not interrupted, unless input or a report waits; a debt is paid `Restarted` and a helper's bookings stand |
| `/clear` written, stopped while the old engine ends | cleared, with a new shell |
| a dismissal written, its shell not ended | dismissed, without a shell; at a place the old engine is ended first |
| a post that wakes written, no shell made yet | woken and interrupted: the opening imports the message |

## Commit

Commit checks that the file still has its scanned length, truncates any tear in place and syncs, syncs the exarchate directory, writes the whole batch once and syncs the data. An empty batch still syncs, since the scanned prefix may be uncertified ([[invariants/the-record-only-grows|the record only grows]]).

Starting an exarchate uses the same draft: the start line, any folders, the sandbox and any opening prompt are published as one file, whole or not at all.

A launch that fails says what became of its submission:

| Failure | Fate | Told to the submitter |
|---|---|---|
| before commit, or in commit before the batch write (the length check, a tear's truncation or its sync, the directory sync) | not staged | `submission not staged: send it again once the failure is fixed` |
| the same, with a matching seed already in the file; or a failed write or sync of the batch | uncertain | `submission may already be in the exarchate's record: check there before sending it again (a resume with the same text reuses a recorded one)` |
| after commit | recorded, not run | `submission recorded but not run: do not send it as new (a resume with the same text runs it)` |

A startup write is uncertain exactly when `record.jsonl` exists afterwards.

## Assemble and activate

- Assemble open lives parents first. A retained closed helper keeps readable status, not a thread, engine or told birth. A name means its newest bearer.
- Attach parents first, then release the parked owners children first. A listener's thread starts as it is made active, or ends the listening where its grants no longer reach the server ([[design/mcp|mcp]]). A staged seed is lent before a booking that is due and records a human-voiced prompt for real text or a relayed prompt for `--continue`. Imports alone start no exchange; live input, including a later wakeup, can start one ([[invariants/restart-is-not-input|restart is not input]]). A stop seen at any check aborts the launch.
- Taking a root seed licenses a root status, not a report to a parent. Headless reads the lines since the exarchate began and follows the exact staged post ID: observe its root's `Taken`, then that root's first subsequent `Status`, then certify through its line before accepting it. Withdrawal, root death or an unreadable log can end the wait; a helper's status or death cannot.

## Crash evidence

- The Unix subprocess harness rendezvouses over a dedicated test channel and compares recovery after real signal delivery and after a forced process death at selected cuts. To simulate power loss, the driver uses a test-only sidecar of captured certified cursors to drop or tear uncertified suffixes on copies. Production recovery reads neither a sidecar nor a record of previous syncs; it validates and certifies the bytes that survived.

## See also

[[design/agents|agents]], [[internals/cancellation|cancellation]], [[related/pi-durable|pi-durable]], [[map/exarch/frontend|frontend]].
