---
verified_at_commit: 557b0e74a
verified_at_date: 2026-12-25
anchors: [converse, Page, Ask, Chore, Done, Shares::change, Shares::walk, Shares::tell, Host::brief, Tenure, Ledger, Proof]
---

# A folder change

**A change to the shared folders is one job: prepared once, applied under the fleet hold, certified by the guest, and told to the agent before its next prompt.** Adding and withdrawing take the same path through the page's side of the conversation, its host's side, the runtime and the machine. Why folders are hot: [[decisions/261125_hot-shared-folders|hot-shared-folders]]; files: [[map/desktop|desktop]], [[map/vm|vm]].

## 1. What is asked waits its turn

- A conversation has two sides, each a thread ([[map/desktop|desktop]]). The page's side holds the window on the run and takes what the user asks; the host's side does one chore at a time and says what came of it.
- *What is asked waits behind what the host has still to do that was asked before it.* During the start everything waits, and later everything from the oldest unmade change on; the rest goes to the run at once. Stop and Edit give the waiting words back, and leave the changes.
- The window numbers a change (`RequestId`), and its outcome echoes the number.

## 2. The gate

The root is gated: no job opens unless one is admitted.

- A job is admitted once the one before it is walked, nothing sent is on its way, and no change is next. That admission stands until a walk or a change ends it: the window's fold is ahead of the news that the page's side has heard, so nothing is concluded from the fold about a job not yet heard of.
- After a job's settlement the walk of every shared writable tenure is asked only when its line is certified ([[internals/session-record|session record]]). A run that dies before that says that the changes were not reviewed.
- A change lets the messages sent before it go first. The host's side then withdraws an unused admission; if a job may be coming, or an agent is at work, the change waits and is tried again.

## 3. Prepare, then make

- `Shares::ready` needs no hold. It checks the count, admits the folder, clears it against every live tenure ([[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]]), refuses a root that meets a machine tenure left `Vacated` until the machine is confirmed stopped, mints the name, and walks a writable folder's baseline. A prepared change is kept while the hold is refused.
- `Shares::change` runs under the `Hold` and only exposes or withdraws ([[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]]).
- In a machine, `Runtime::share` and `withdraw` are `Guest::mount` and `unmount`. On the host they rebind the root's engine under the product's new stack through `Hold::rebind`, whose order is [[internals/agent-lifecycle|agent-lifecycle]]'s; a rebind that ends the root (`RebindOutcome::Ended`) is `Unmade::Ended` and restarts no shell. A host withdrawal's `Proof` is whether the rebound stack still admits reading the folder.
- A withdrawal records its `Proof` and takes a closing walk; an ending records its stop evidence ([[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]]).

## 4. The machine

`Shares` orders every change ([[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]]).

- **Mount.** Expose on the host, then ask the guest. The guest waits up to 10 s for the tag, mounts it at the root-only stage, on VZ refuses it if it shows the idle mark, moves it onto `/work/<name>`, and checks the other live folders. `Failed` retracts the exposure and refuses; `Done` makes the folder live.
- **Unmount, in the guest.** Flush the folder; under the fleet lock, and only while the fleet is open, freeze `ral-engine` (2 s to settle), which pauses engine admission until a thaw succeeds ([[internals/the-guest|the-guest]]); under *stop*, `cgroup.kill` `ral-exec` (5 s to empty); flush again; refuse if the engines have been frozen past `FROZEN_BUDGET`; unmount with no flags. On `EBUSY` the guest scans `/proc` for holders: a holder outside `ral-exec`, such as an engine, is `Failed`, naming it; with no survivor running, `Failed` says a memory mapping may hold it; otherwise `Busy` lists the survivors. Any other error is `InDoubt`. The engines are thawed on every path, and a failed thaw is `InDoubt`.
- **Unmount, on the host.** Only on `Done` does the host withdraw; on VZ it then asks the guest to confirm `Vacated`. `Busy` under *spare* changes nothing.
- `InDoubt` is terminal: PID 1 replies and powers off. Anything not definitely refused or done ends the machine, and every later call returns the same refusal.

## 5. Publish and tell

- The window receives the folders and then `FolderChanged`; the words that waited for the change follow.
- Under the same hold the host briefs the agent (`Shares::tell`, `Host::brief`): the folders shared now, those shared no longer, and how many changes there were, so that no two briefs are alike. Before each request the agent adds the brief unless its context still shows it ([[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]]).

## 6. A rewind

A rewind is an act of the window. It waits behind a change like a word. Until the line that takes it up, which also makes or refuses it, words are refused and given back, and no job is admitted, so none meets a context its sender did not see.

## 7. Ending

- The page's side ends the run, on the user's word or on a failure (`TeardownFailed`, an agent whose end went wrong, `EngineDisconnected`), and hears the window out, for words may still come back. What waits then returns to the composer. It lets the window and the chores go, and that is the host's sign to end: every account of a still-shared folder becomes `Ledger::Void`, shown as unavailable, and run and machine are ended. A panic on either side takes the same way. A withdrawn folder's closing account stands ([[invariants/a-folder-account-is-whole-or-unavailable|a-folder-account-is-whole-or-unavailable]]).

## See also

[[internals/agent-lifecycle|agent-lifecycle]] for the fleet's barrier; [[invariants/no-guest-process-learns-the-idle-mark|no-guest-process-learns-the-idle-mark]].
