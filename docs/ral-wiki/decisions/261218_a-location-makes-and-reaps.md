---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 044fc1dd4
verified_at_date: 2026-12-26
anchors: [Origin::Fresh, RecordedGrants, GrantStack::slice_from, chain_region, Shell::fresh, Recipe::fresh, Factory, Files, Reaper, Agent::replace_engine, Serial, Request::Reap, Request::Halt]
---

# A location makes and reaps

**An agent's engine lives at a location that makes and reaps engines, and a lost engine is replaced in place, under the launch's current ceiling met with the agent's recorded narrowings, once the location certifies its predecessor stopped.** exarch's agents see only the `Factory` and engine interfaces, never a pid, a cgroup or a guest port.

## Context

- Only an in-process root could be booted again, from a recipe it kept. A helper or an engine across a socket (`--vm`, synod) could not: `/clear` refused it, and `/new` and `/branch` failed on every host using a socket.
- Every agent bound its life to its engine transport's disconnection, so a socket EOF or a liveness timeout ended the agent, even while it was only streaming from its provider or waiting on a helper.
- `/clear` and a host rebind installed the new engine before ending the old one, and kept running if that end was uncertified, so two engines' commands could overlap. The rebind never checked that the hold it was handed was its own fleet's.
- In a guest, PID 1 powered the machine off when the first engine exited, so a guest root could never be replaced; an engine that died on its own was buried without its process group being signalled; and an OpenVMM shutdown with the network connection still open sent the guest nothing that would make it halt.
- Every fresh session took the console (inherited stdin, the hook table and the startup terminal lease), whether or not its host meant it to face a terminal.
- Re-holding a received exclusion walked its resolved path, splicing links, so an exclusion whose leaf was absent at birth lost its held parent directory once the leaf appeared.

## Decision

Four laws, each with the pieces that serve it; together they extend every lifecycle verb to every location.

- **Grants are met independently, decoded where they land, and never widened.**
  - An engine starts from `FreshSession` (`Origin::Fresh`: cwd, environment overlay, ceiling, recorded narrowings, host configuration and console ownership) or from its live parent's marshalled image (`Origin::Child`). A replacement therefore holds no more than both the agent's record and the launch's current ceiling permit.
  - A grant stack is a meet of independent lexical chains. Within a chain an fs layer reads the running reads of the exec meet beneath it; across chains each region is computed alone and the regions meet, so the meet is commutative, associative and idempotent, and no exec allowance on one side pairs with an fs layer on the other ([[design/authority-tables|authority-tables]]).
  - The boot function returns any host-configured ceiling layer. The engine installs the ceiling, then opens and re-holds the recorded narrowings and meets them above it as further chains.
  - At birth exarch probes what lies above the ceiling and records it in the agent's birth entry as `RecordedGrants`: a first-order value it never applies, handed back at every replacement, `/clear` and resume, and met only on the engine that enforces them ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). A Windows host cannot read a Linux guest's real paths or object identities, and never has to: only a resume opens them on the host, to refuse a run it could not resume, and that host is the machine that recorded them.
  - The ceiling is not recorded; each boot reads it from the launch. The recorded chain that continued the ceiling's starts with a snapshot of the exec meet beneath the cut, so a replacement pairs its fs layers with the running reads its first engine had, and a later ceiling that withdraws a program withdraws its read too ([[design/authority-tables|authority-tables]]).
  - Re-holding stays infallible: an exclusion whose object was replaced by rename (a refreshed credentials file, a rebuilt binary, an editor's save) keeps its path deny and holds nothing, rather than failing every later boot. It reacquires only along its held spine with links refused, so an exclusion absent at birth keeps its parent directory and a spliced ancestor link cannot pass for its position ([[internals/holding-a-deny|holding-a-deny]]).
  - Only a fresh session that owns the console lends it. A human's root owns it; a helper, a child and a session its host never meant to face the terminal do not, and inherited stdin reads empty there. A hook's aside keeps its session's stdin.
- **No overlap of supervised work.** No engine is installed in an agent, after a loss, by `/clear` or by a rebind, until the outgoing engine's location certifies that it and its session's processes have stopped ([[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]]).
  - In process, ending the transport cancels the session and drains its workers within the roster's grace; a survivor is a refusal. A guest engine is reaped by guest PID 1 on request, which kills its process group and its session cgroup and answers only once both are empty.
  - An engine's own goodbye (`Detach` answered `Ended`) vouches for its threads, not for the processes they forked; only the location's reaper certifies.
  - An engine never installed ran no command of its agent's, so it supervises nothing and its end needs no certificate: it is retired best-effort by dropping it, and its end is never recorded, never joins an error and never ends an agent. A successor may therefore boot before the outgoing engine is retired. In a guest, PID 1 also buries an engine's session when the engine exits on its socket's EOF.
  - An uncertified end prevents installing a successor. The agent records the retirement failure only while its life is open; after sealing, the failure reaches the joiner without a durable record. A rebind also refuses after any earlier uncertified teardown, since no new grant can bound what may still be running ([[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]]).
- **A location makes and reaps; an agent holds a `Factory` and uses the engine it returns.**
  - The agent layer holds one `Factory`, asks it for an attached engine, and is told as a `Disconnect` why none came up: it was refused, as is one that could not be dialled, or its connection was lost. Whether that engine runs in process or across a socket only the factory and the engine know. A socket factory dials a fresh, unattached stream paired with the reaper that will certify the engine's end, and attaches the session to it. The factory also says where a resume finds the run's files: here, at a named place, or nowhere.
  - A [[design/places|place]] is a location whose maker and reaper is a keeper beside each engine, a subreaper where a guest has a cgroup, since one is root and the other must not be.
  - Engines are named, not tracked by pid. Guest PID 1 mints each engine a serial that never repeats and writes it to the engine's socket before the engine runs, so the host can say which engine to reap knowing nothing inside the guest. The first engine gets serial 0 the same way, and a cleanly retired serial costs no memory, so a machine that replaces engines for days does not grow.
  - Guest PID 1 outlives every engine: an engine's exit, the first's included, buries its session and leaves the machine up, so a guest root can be replaced or cleared. Only a halt request, a stop signal or a terminal maintenance fault powers it off.
  - Reaping and halting travel on a dedicated init port that admits only the host, so no guest process can forge a reap's answer or stop the machine. A halt is one-way, since a machine powering off owes no answer; every shutdown sends it before the hypervisor's own stop, best-effort and within a short bound so that stop still begins on time, which covers a shutdown with the network connection still open.
  - Every engine death, asked for or not, sweeps the engine's process group through its pidfd before the session is buried, catching a descendant forked before it joined its cgroup. Sessions are buried concurrently outside the fleet lock, and admission waits while folder maintenance holds engines frozen, since a spawn joins the frozen engine cgroup and would block holding that lock ([[internals/the-guest|the-guest]]).
- **Transport loss does not itself end an agent.** Disconnection stops the engine's own runs and unblocks in-flight calls, but does not cancel a host scope. The attending thread handles loss on its next engine touch ([[internals/cancellation|cancellation]]).
  - A disconnected engine is replaced where the agent next touches it, the record first: `EngineReplacing` is synced before the outgoing engine is reaped ([[invariants/no-outside-action-outruns-its-sync|no-outside-action-outruns-its-sync]]).
  - The replacement boots from the launch recipe, not from the lost engine. Bindings, workers, cwd and environment changes are gone, and a helper's cwd and environment fall back to the launch's, since the image it was spawned from was its parent's engine at that moment. Transcript, helpers, pins and schedules stand.
  - The model is told where it can hear. A loss that met a command is told in that command's result: it did not run, its effects are unknown, or it ran and the loss followed. Any other loss is told as a harness steering line, at deliberation entry or after a batch, the two points where a turn is open for one ([[invariants/steering-lands-between-batches|steering-lands-between-batches]]). An idle probe never replaces; its failure stays latched on the transport for the next turn.
  - Once a call replaces the engine, the rest of its batch answers unrun: those calls were written against bindings and a cwd the fresh shell lacks.
  - A shell call that returns an engine report resets the loss count; repeated losses without one exhaust the replacement budget. On terminal loss, the owner can finish recording the interrupted work before it closes a helper or cuts a human-root tree.
- **Every location gets every lifecycle verb.** `/clear` boots its successor under the agent's recorded narrowings, on any location. `/new` and `/branch` boot a child of the human under the launch ceiling alone: the human is its parent, so no narrowing of the tab that typed the command passes to it. A rebind stays on this machine, where its grants were resolved, is made by the root's own thread while nobody else works, and refuses a fleet with more than one root, since a launch's grants belong to the whole fleet.

## Rejected

- **One flattened chain of ceiling and recorded narrowings:** an exec allowance in one would pair with an fs-only layer in the other through running reads, so reads would widen with concatenation order.
- **Recording the whole stack, ceiling included:** a recorded ceiling freezes the old launch's positions and object identities and meets them against the current ceiling, so a resumed run's fresh scratch is refused and the identities of a credentials file or binary since replaced by rename are carried along.
- **Recording the narrowings unseeded:** an fs-only narrowing under a ceiling that runs a program loses that program's running read on replay, so a replacement reads less than its original.
- **Applying recorded grants on the host:** a Windows host cannot rebuild a Linux guest's real paths or object identities.
- **A fallible re-hold:** an atomic update of an excluded host file would fail every later boot of the agent.
- **An engine as a transport paired with any reaper, or a retired shell kept to boot from:** admits an engine with another's reaper, risks ending an in-process session twice, and keeps dead session state alive.
- **Installing the new engine before ending the old:** lets the old engine's commands overlap the new, or outlive an uncertified end.
- **Trusting `Detach → Ended` as a burial:** the engine vouches only for its own threads.
- **Guest PID 1 exiting with the first engine:** powers the machine off on a root's loss or `/clear` instead of burying its session and making a successor.
- **Replacing at idle probes (an arrival's worker read, `/resources`, the end-of-exchange nudge):** would change the shell between turns, where no transcript line can tell the model.
- **`/new` and `/branch` under the issuing tab's narrowings:** the tab is where the human typed, not the child's parent.

## Consequences

- Root and helper engines recover from certified loss in place on every location: in process, at a place, under Virtualization.framework and under OpenVMM.
- synod shows a replacement on the trunk as a warning and keeps the conversation.
- Resume goes back to where the run's files are and boots each reopened root and helper under its own recorded narrowings and the current ceiling. Reopening the record is not a certificate that any process from the earlier invocation stopped.
- The engine at home runs in exarch's process, so a shell that aborts ends the whole run; the log stays, and a resume goes on from it. To give it a process of its own would take one more factory, and a reaper that certifies the end of its session on each system.

## Where

- `core/src/protocol.rs`, `core/src/engine.rs`, `core/src/engine/probe.rs`: `Origin::Fresh`, `FreshSession`, `RecordedGrants`, `Engine::make`, `Probe::RecordedGrants`.
- `core/src/authority/policy/{lattice,fs,exec}.rs`: `GrantStack` chains, `Meet for GrantStack`, `GrantStack::slice_from`, `chain_region`. `core/src/shell/runtime/state/{mod,construct,inherit,checks}.rs`: `Shell::fresh`, `ceiling_len`, `Shell::recorded_grants`. `core/src/shell/run.rs`: `console_stdin`.
- `core/src/path/handle/{trace,exclusion}.rs`: `Trace::held`, `ExclusionEvidence::rehold`.
- `core/src/carrier.rs`, `core/src/carrier/{identity,socket/front}.rs`: disconnection bound to no life, `DispatchLoss`, `IdentityTransport::end`.
- `guest-abi/src/{ports,codec,init}.rs`, `ral-guest/src/init/{serve,fleet,halt,mounts,requests}.rs`: `ports::INIT`, `Serial`, `Request::{Reap, Halt}`, the perpetual `attend`, `reap_serial`. `vm-manager/src/machine.rs`, `vm-manager/src/vz/mod.rs`, `vm-manager/src/openvmm/hypervisor.rs`: `send_halt`.
- `exarch/src/agent/{engine,factory}.rs`: `Engine`, `Factory`, `LocalFactory`, `Dialled`, `Reaper`. `exarch/src/agent/fleet.rs`: `Recipe::fresh`; `exarch/src/agent/recover.rs`: engine preparation on resume. `exarch/src/agent/build/lifecycle.rs`: `Agent::replace_engine`, `Agent::lose`, `Agent::rebind`; `exarch/src/agent/main_loop.rs`: `Agent::end_after_work`; `exarch/src/agent/shell.rs`: `Agent::ral`. `exarch/src/agent.rs`, `exarch/src/agent/{shell,exchange}.rs`: `EngineState`, the loss count and notices. `exarch/src/vm.rs`: `MachineFactory`, `GuestReaper`. `exarch/src/place/link.rs`: `Dialler`, `RemoteReaper`. `exarch/src/record.rs`: `Started.grants`, `Forensic::EngineReplacing`.
- See also [[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[decisions/261212_a-commands-remnants-belong-to-its-session|a-commands-remnants-belong-to-its-session]], [[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]], [[invariants/folders-change-only-while-nobody-else-works|folders-change-only-while-nobody-else-works]], [[internals/agent-lifecycle|agent-lifecycle]], [[design/engine-protocol|engine-protocol]], [[design/agents|agents]].
