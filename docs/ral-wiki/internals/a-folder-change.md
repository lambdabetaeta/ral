---
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Seat::ready, Seat::change, Stage, Release, Rewinding, Shell, Note, Inlet, Tenure, Ledger, Proof, Shares]
---

# A folder change

**A change to the shared folders is one job: prepared once, applied under the fleet hold, certified by the guest, and told to the agent before its next prompt.** Adding and withdrawing take the same path through the window's queue, the gate loop, the runtime and the machine. Why folders are hot: [[decisions/261125_hot-shared-folders|hot-shared-folders]]; files: [[map/desktop|desktop]], [[map/vm|vm]].

## 1. Entry

- The window numbers a change (`RequestId`) and hands it to the `Inlet`, the one ordered ingress for human messages and *orders* (a change or a rewind). Messages ahead of the first pending order go to the root's mailbox; everything from that order on is held in the `Inlet`.
- The root is `Booting`, `Running` or `Ended`; `Ended` is absorbing: it refuses messages and changes and installs no root that boots after it.
- Stop and recall withdraw the mailbox's messages, then the held ones; orders stay queued.

## 2. The gate waits its turn

`gate::run` is the job loop. It tracks the root's release as `Shut`, `Open` or `Taken`; only the root's `JobOpened` marks it `Taken`.

- A job's settlement is acted on only after the gate has certified its line ([[internals/session-record|session record]]); if that fails, the job's changes are not reviewed and the gate ends.
- An order at the head of the queue lets the messages already in the mailbox go first, waits for a taken release's job to be certified, and revokes an open release, asking again at each poll until the answer is `Revoked`.
- After each certified settlement the loop walks every shared writable tenure (`Seat::settled`), then publishes the folders and `JobDone`.

## 3. Prepare, then make

- `Seat::ready` needs no hold. It checks the count, admits the folder, clears it against every live tenure ([[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]]), refuses a root that meets a machine tenure left `Vacated` until the machine is confirmed stopped, mints the name, and walks a writable folder's baseline. A prepared change is kept while the hold is refused.
- `Seat::change` runs under the `Hold` and only exposes or withdraws ([[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]]).
- In a machine, `Runtime::share` and `withdraw` are `Guest::mount` and `unmount`. On the host they rebind the root's engine under the product's new stack through `Host::rebind_engine`, whose order is [[internals/agent-lifecycle|agent-lifecycle]]'s; a rebind that ends the root (`RebindOutcome::Ended`) is `Unmade::Ended` and restarts no shell. A host withdrawal's `Proof` is whether the rebound stack still admits reading the folder.
- A withdrawal records its `Proof` and takes a closing walk; an ending records its stop evidence ([[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]]).

## 4. The machine

`Shares` orders every change ([[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]]).

- **Mount.** Expose on the host, then ask the guest. The guest waits up to 10 s for the tag, mounts it at the root-only stage, on VZ refuses it if it shows the idle mark, moves it onto `/work/<name>`, and checks the other live folders. `Failed` retracts the exposure and refuses; `Done` makes the folder live.
- **Unmount, in the guest.** Flush the folder; under the fleet lock, and only while the fleet is open, freeze `ral-engine` (2 s to settle), which pauses engine admission until a thaw succeeds ([[internals/the-guest|the-guest]]); under *stop*, `cgroup.kill` `ral-exec` (5 s to empty); flush again; refuse if the engines have been frozen past `FROZEN_BUDGET`; unmount with no flags. On `EBUSY` the guest scans `/proc` for holders: a holder outside `ral-exec`, such as an engine, is `Failed`, naming it; with no survivor running, `Failed` says a memory mapping may hold it; otherwise `Busy` lists the survivors. Any other error is `InDoubt`. The engines are thawed on every path, and a failed thaw is `InDoubt`.
- **Unmount, on the host.** Only on `Done` does the host withdraw; on VZ it then asks the guest to confirm `Vacated`. `Busy` under *spare* changes nothing.
- `InDoubt` is terminal: PID 1 replies and powers off. Anything not definitely refused or done ends the machine, and every later call returns the same refusal.

## 5. Publish and tell

- The window receives the folders and `FolderChanged`, which echoes the `RequestId`; the held messages up to the next order then follow, the first carrying a fresh preface.
- `told` is what the agent last read of the shared map. It starts empty, so the first message's preface lists every folder, and advances to the shared map only when a prefaced prompt is recorded (`Note::Heard`), the root's `ExchangeEnded` follows (`Read`), and that job's settlement is certified ([[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]]).
- `Shell::{Original, Restarted, Told}` carries a host rebind's shell restart, owed in every preface until one is read. A preface on a recalled message is owed again.

## 6. A rewind

- An order may be a rewind. It is posted and waits as `Rewinding::Posted` until the root takes it (`Rewinding::Taken`), then is retired by `Transcript::Rewound` (with a fresh preface) or by an error (with nothing renewed).
- Until then the gate neither tends nor releases, and the window refuses messages, so none meets a context its sender did not see.
- A made rewind sets `told` to unknown and a `Told` restart to owed again, because the cut may remove any preface the agent read.

## 7. Ending

- A terminal failure (`TeardownFailed`, a nonempty `Died`, `EngineDisconnected`) and every ending the gate explains go through `gate::void`: every account of a still-shared folder becomes `Ledger::Void`, shown as unavailable, and the root is ended. A withdrawn folder's closing account stands ([[invariants/a-folder-account-is-whole-or-unavailable|a-folder-account-is-whole-or-unavailable]]).

## See also

[[internals/agent-lifecycle|agent-lifecycle]] for the fleet's barrier; [[invariants/no-guest-process-learns-the-idle-mark|no-guest-process-learns-the-idle-mark]].
