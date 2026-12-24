---
generated_at_commit: 84f0dde88
generated_at_date: 2026-12-24
---

# A place: an agent here, its engine elsewhere

**A place is an argv that runs exarch on another machine or in a container; the agent keeps the record and the keys, the place keeps the shell and the files, and only first-order values and source text cross between them.** `exarch --at NAME` launches every engine of a run at one place.

## What crosses

An engine at `w` evaluates `M : F A` at `w`: its effects are effects on `w`. In the modal reading of Murphy, Crary, Harper and Pfenning, `□` is code that may move and `◇` a resource that stays.

- **What returns means the same everywhere.** The protocol's payloads have no arm for anything but first-order values ([[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]]).
- **Source text is closed**, so it may be sent anywhere, and means there what it says there. A ceiling crosses as such a value and is resolved where it lands ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- **A shell's image is at one world**: it holds a cwd, resolved grants and object identities. A helper is born at its parent's place, from its parent's image.
- **A path is a `◇` that crosses as a string.** No type tells it from a path here, so exarch shows such a path and never opens it ([[invariants/a-far-path-is-spelled-by-its-machine|a-far-path-is-spelled-by-its-machine]]).

No variable of the agent's environment crosses except the scratch directory's, and those that point tools into it. The providers' keys leave exarch's environment before any link starts, so an ssh client told to send them has none.

## The link and the keeper

- **The agent dials.** `config.ral` declares a place's argv, since it names a program to run; exarch adds `place`, a verb and one or two ids of hexadecimal digits, which no shell on the way need quote. The link's process leads a session without a terminal, so that ssh cannot ask a question over the window.
- **The keeper** is `exarch place run`, one process beside each engine. It starts the engine, carries the link's bytes without reading a frame, and sweeps when the link, the engine or a signal ends it, or when no byte of the agent's follows the greeting within ten seconds. An engine is asked for once: one that fails is given up with its id. Its first line carries the protocol version ahead of everything else, so two exarchs of different versions refuse each other by both numbers.
- **It is a child subreaper**, so an orphan under the engine becomes its child, whatever session or group it moved to. It reaps them as they end, and at the sweep it kills children until `waitpid` knows of none ([[related/process-lifetime-domains|process-lifetime-domains]]). What another service started on request is not covered. `detach` is not offered at a place, since the sweep would end its process too.
- **The run's engines share a machine and a scratch**, which lies in the place's cache home beside a mark for each engine. A name that leads to another machine or home for a later engine is refused, since a helper is born from its parent's image. The scratch outlives each engine. When the run ends the agent asks for `place clear`, and waits at most five seconds for the answer; the place then clears the scratch once no keeper of the run is left. What a killed agent leaves, or one whose place could not be reached, goes after thirty days, at another run's visit.

## Is it gone?

An engine is replaced only over a certified end ([[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]]). `exarch place end` signals the keeper that holds the lock on the engine's mark, waits, and says what it sees; the agent judges:

- the mark holds the engine's secret: gone. The keeper writes it as its last act. The secret came on its stdin, never in an argv, and the keeper is not dumpable;
- the mark is locked: alive;
- the mark is there, unlocked, and the same machine (its host name and machine id) is in another life (its boot id, or the start time of process 1): gone, since a reboot or a container's restart ends every process. Without the mark it is unknown: an argv that starts a container at each dial shows one name and a new life each time, while the first still runs;
- anything else, silence included: unknown, and the engine is not replaced.

So a command that kills the keeper leaves its agent without an engine, and the agent ends and says why. Two limits: two machines with one id, one name and one home look like one; and an unconfined process of the same user, already there, can read the secret from a keeper in the instant before it protects itself.

## Authority

- **Two ceilings hold.** The agent sends its base; the place may add its own with `exarch place --restrict FILE`, which also holds over a child's image, since the other end wrote it. As the forced command of an ssh key it leaves a thief of the key an engine beneath that file, and no shell.
- **The far kernel enforces.** The engine leaves out of its ceiling its own machine's credentials and exarch, as at home. Grants protect the place from the model, and not the agent from the place, which is trusted to run what it was sent.
- **A place that cannot build a sandbox refuses the launch** unless the base is `dangerous`. A container needs `bwrap`, `--user 1000` and `--security-opt=unmask=ALL`, and no added capability: `SYS_ADMIN` under a daemon that runs as root would give the commands the host.
- **The network is on or off** in a grant; no gate stands at a place ([[design/egress|egress]]).

## Boundaries

A place is a Linux machine, since the sweep needs a subreaper. The agent's side is Unix. A dropped link ends the engine, and a run at a place cannot be resumed.

## Where

`exarch/src/place.rs` and `exarch/src/place/{link,keeper,words}.rs`; `app/scratch.rs` (`Ground`); `prompt/place.rs` and `data/place.ral` (the sections that the place's engine reads); `policy.rs` (`house`); `core/src/engine.rs` (`Engine::boot`, `house`). Shown against podman and `sshd` by `exarch/tests/integration/place.rs`.
