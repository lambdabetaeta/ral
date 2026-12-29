---
verified_at_commit: 2d72bc5c5
verified_at_date: 2026-12-29
anchors: [converse, ConversationDriver, HostShells, AgentCommand::Folder, poll, State::barred, Agent::change_folders, FolderHost::change, Shares, SharedFolder, AgentMailbox::briefed, FolderOutcome, Proof]
---

# A folder change

**A change to the shared folders is an act of the exarchate: a command in the root's mailbox, made by the root's own thread while nobody else works, and written with what the agent is told of it in one line.** Adding and withdrawing take the same path. Why folders are hot: [[decisions/261125_hot-shared-folders|hot-shared-folders]]; files: [[map/desktop|desktop]], [[map/exarch/agent|agent]], [[map/vm|vm]].

## 1. What is asked is a command

- An app is a window on an exarchate in a process of its own ([[design/window|window]]). It sends a change as an action, which is posted in the root's mailbox (`AgentCommand::Folder`). The app keeps the number of each unanswered request (`FolderRequestId`); its changes are done in order, so an outcome that this window asked for (`Window::asked`) takes the oldest, and another window's takes none.
- What is asked during the start is held, and sent in order once the window has caught up.
- Stop and Edit give waiting words back, and leave the changes.
- Where the exarchate shares no folders (in a terminal, without `--vm`), or for any agent but the first, the command is refused and nothing changes.

## 2. When it is taken up

- `poll` lends a change to the root only once its job is over and no other agent has an item in hand. Until then nothing behind it is taken up either, save a report that the open job is owed, so a message sent after a change is read after it. A waiting change does not hold the job open.
- While the change is in hand nobody takes up an item (`State::barred`), until its owner asks for the next ([[invariants/folders-change-only-while-nobody-else-works|folders-change-only-while-nobody-else-works]]).

## 3. The root makes it

- `Agent::change_folders` certifies the asking first, so that a folder asked back is known to have been ([[invariants/what-was-asked-back-is-never-shared-again|what-was-asked-back-is-never-shared-again]]), then calls `FolderHost::change`, which `Shares` implement.
- A sharing is judged: the count, the product's admission, that the path still leads where it was chosen, disjointness from every currently shared folder ([[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]]), no meeting with a folder left `Vacated`, and a minted name.
- In a machine `Shares` mounts and unmounts. On this computer they reboot the root's engine under the new stack and prompt of its `Product` (`HostShells::grants_for`, by which the first shell was made too, over the folders still shared in the order chosen, so that the shells start in the first that may be written), by `Agent::rebind`, whose order is [[internals/agent-lifecycle|agent-lifecycle]]'s; a withdrawal's `Proof` is whether that stack still admits reading the folder or anything in it. Only a machine's mount or a confining profile holds a folder read-only, so under `dangerous` on this computer none is (`Profile::holds_read_only`). No place that is written opens a read-only folder (`for_workspace`, `Layer::unwritten_in`): one in it, as `gitdir` from a linked worktree may be, is only read; one around it, as a bare repository or a config file's place, stays written, and writing in the folder is denied. That denial takes the scratch too, if it lies in such a folder. A command still running makes the change `Busy`; the result of one that has finished goes with the shell, and the brief says so.
- The `FolderOutcome` is `Shared`, `Withdrawn`, `Refused`, `Busy` (commands left running may hold the folder) or `Ended` (the change could not be confirmed, so the root ends).
- A withdrawal records its `Proof`; an ending records whether the shells were seen to stop ([[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]]).

## 4. The machine

`vm-manager`'s `Shares` orders every change in a machine ([[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]]).

- **Mount.** Expose on the host, then ask the guest. The guest waits up to 10 s for the tag, mounts it at the root-only stage, on VZ refuses it if it shows the idle mark, moves it onto `/work/<name>`, and checks the other live folders. `Failed` retracts the exposure and refuses; `Done` makes the folder live.
- **Unmount, in the guest.** Flush the folder; under the engine table lock, and only while the fleet is open, freeze `ral-engine` (2 s to settle), which pauses engine admission until a thaw succeeds ([[internals/the-guest|the-guest]]); under *stop*, `cgroup.kill` `ral-exec` (5 s to empty); flush again; refuse if the engines have been frozen past `FROZEN_BUDGET`; unmount with no flags. On `EBUSY` the guest scans `/proc` for holders: a holder outside `ral-exec`, such as an engine, is `Failed`, naming it; with no survivor running, `Failed` says a memory mapping may hold it; otherwise `Busy` lists the survivors. Any other error is `InDoubt`. The engines are thawed on every path, and a failed thaw is `InDoubt`.
- **Unmount, on the host.** Only on `Done` does the host withdraw; on VZ it then asks the guest to confirm `Vacated`. `Busy` under *spare* changes nothing.
- `InDoubt` is terminal: PID 1 replies and powers off. Anything not definitely refused or done ends the machine, and every later call returns the same refusal.

## 5. Write, then tell

- `AgentMailbox::briefed` takes the command and briefs in one certified line: the brief's text, every sharing so far with what is proved of it, and the outcome. An exarchate with folders to change starts with such a line, without an outcome, and resumed with one.
- Before each request every agent adds the first one's brief unless its context still shows it ([[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]]).
- The page draws the folders and then `FolderChanged` from that line, once it is certified, and nothing after the line before ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]). An `Ended` outcome ends the conversation.

## 6. A rewind

A rewind is a window action. It is refused while a job is open or words wait, and one sent behind a change is made after it. Until it is made or refused, words are refused and given back.

## 7. Ending

The app ends the exarchate, on the user's word or on a failure (a `TeardownFailed` that no change's outcome will tell of, an agent whose end went wrong, a lost engine or exarchate, an `Ended` outcome), and hears the window out, for words may still come back. What waits then returns to the composer. A panic in the app's thread quits the exarchate too. A conversation that is only left ends nothing.

## See also

[[internals/agent-lifecycle|agent-lifecycle]] for the owner's loop; [[invariants/no-guest-process-learns-the-idle-mark|no-guest-process-learns-the-idle-mark]].
