# A place: an agent here, its engine elsewhere

**A place is an argv that runs exarch on another machine or in a container; the agent keeps the record and the keys, the place keeps the shell and the files, and only first-order values and source text cross between them.** `exarch --at NAME` launches every engine of an exarchate at one place.

## What crosses

An engine at `w` evaluates `M : F A` at `w`: its effects are effects on `w`. In the modal reading of Murphy, Crary, Harper and Pfenning, `□` is code that may move and `◇` a resource that stays.

- **What returns means the same everywhere.** The protocol's payloads have no arm for anything but first-order values ([[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]]).
- **Source text is closed**, so it may be sent anywhere, and means there what it says there. A ceiling crosses as such a value and is resolved where it lands ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]).
- **A shell's image is at one world**: it holds a cwd, resolved grants and object identities. A helper is born at its parent's place, from its parent's image.
- **A path is a `◇` that crosses as a string.** No type tells it from a path here, so exarch shows such a path and never opens it ([[invariants/a-remote-path-is-spelled-by-its-machine|a-remote-path-is-spelled-by-its-machine]]).

exarch sends no variable of its environment but the scratch directory's, and those that point tools into it; a `run` that starts exarch on this machine, or an ssh told to forward some, passes on what the link's process inherits. The providers' keys leave exarch's environment before any link starts, so an ssh client told to send them has none.

## The link and the keeper

- **The agent dials.** A config file declares a place: `run`, its argv, since it names a program to run; `cwd`, where the agent starts there; and optionally `replica: true`, by which a window on an exarchate there keeps a file of its log on this disk, all that its agents read, which goes into backups ([[design/window|window]]). exarch adds `place`, a verb and ids of hexadecimal digits, that of the exarchate and up to 256 of engines, which no shell on the way need quote. The link's process leads a session without a terminal, so that ssh cannot ask a question over the window.
- **The keeper** is `exarch place run`, one process beside each engine. It starts the engine, carries the link's bytes without reading a frame, and sweeps when the link, the engine or a signal ends it, or when no byte of the agent's follows the greeting within ten seconds. An engine is asked for once: one that fails is given up with its id. Its first line carries the protocol version ahead of everything else, so two exarchs of different versions refuse each other by both numbers.
- **It is a child subreaper**, so an orphan under the engine becomes its child, whatever session or group it moved to. It reaps them as they end, and at the sweep it kills children until `waitpid` knows of none ([[related/process-lifetime-domains|process-lifetime-domains]]). What another service started on request is not covered. `detach` is not offered at a place, since the sweep would end its process too.
- **The exarchate's engines share a machine and a scratch**, which lies in the place's cache home beside a mark for each engine. A name that leads to another machine or home for a later engine is refused, since a helper is born from its parent's image. The scratch outlives each engine. When the exarchate ends the agent asks for `place clear`, and waits at most five seconds for the answer; the place then clears the scratch once no keeper of the exarchate is left. What a killed agent leaves, or one whose place could not be reached, goes after thirty days, at another exarchate's visit.

## A silent link

**A silent link proves nothing, so nothing is concluded from it but by whoever waits.** A lost network or a short sleep of the laptop leaves the engine at its command and the agent waiting, for up to fifteen minutes without a byte at either end (`LIVENESS`); then each side takes the other for dead, and the link's end ends the engine. A setting of ssh's own, or its TCP, may cut sooner.

- **Every wait on the engine can be stopped**: for a report, a reading, an attach, an end. A stop ends it at once if the link has been silent for two pings, four seconds here, or as soon as it has; and at once if the command had not been sent. An engine that is heard has forty seconds to tell of what it stopped. A dial that is stopped has five seconds in all, but for the one that certifies the end of an engine which has just said goodbye.
- **A stopped wait is not an answer.** The engine was asked to stop the command, and tells of it when it is heard. Until then the next command and the next probe wait, unsent; so the shell stays the same one, and no command overtakes another. A command stopped before it was sent did not run, and the model is told which of the two it was.
- **A stop while a lost engine is being replaced** leaves the lost one in its place, and the next exchange tries again.
- An exchange that ends in words does not wait for a silent shell, nor does a finished command's notice, which is told though its result may have been claimed. An agent that need not reply is nudged on only if no worker runs; of such a shell that is not known, so it is not nudged.
- The window shows for how long the shell has been silent, and that it is, also of an agent that has quiesced or whose link has ended. At a place the agent is not woken for that.

## Resume

An exarchate at a place is resumed there, by the same `--at NAME`; its first log line has the name. The agent certifies a line for each engine before the engine is sent a command of its own: its exarchate and id there, the digest of its secret, its machine and life. So the log, cut anywhere, names every engine that was sent one. (Only exarch's reading of the place for the prompt goes ahead of the line.)

- `--resume` first has the engines of the exarchate's last life ended, up to 256 in one dial, and judges each as below. If all are gone, or if the place *cannot say*, it goes on in a fresh shell with a fresh scratch; an interrupted agent reads which it was, and the user is told if the place could not say. If the place is not reached, or an engine lives, it refuses and writes nothing. Resuming is the user's own act, so it needs no certificate; within an exarchate a successor does.
- The recorded grants are judged by the place's engine, since home cannot open them.

## Is it gone?

An engine is replaced only over a certified end ([[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]]). `exarch place end` signals the keeper that holds the lock on an engine's mark, waits, and says what it sees; the agent judges:

- the mark holds the engine's secret: gone. The keeper writes it as its last act. The secret came on its stdin, never in an argv, and the keeper is not dumpable; the agent keeps a digest;
- the mark is locked: alive;
- the mark is there, unlocked, and the same machine (its host name and machine id) is in another life (its boot id, or the start time of process 1): gone, since a reboot or a container's restart ends every process. Without the mark it is unknown: an argv that starts a container at each dial shows one name and a new life each time, while the first still runs;
- anything else, silence included: unknown, and the engine is not replaced.

So a command that kills the keeper leaves its agent without an engine, and the agent ends and says why, and that `--resume` goes on. Two limits: two machines with one id, one name and one home look like one; and an unconfined process of the same user, already there, can read the secret from a keeper in the instant before it protects itself.

## Authority

- **Two ceilings hold.** The agent sends its ceiling as a list of bases and extensions, resolved at the place as here: over the session's variables, which point the caches and tools into the scratch. So what it allows of `` `xdg-cache `` opens the scratch's folder and not the machine's; but what it denies holds in both, being read over the machine's own variables too (`policy::denials`). The place may add its own with `exarch place --restrict FILE`, which also holds over a child's image, since the other end wrote it. As the forced command of an ssh key it leaves a thief of the key an engine beneath that file, and no shell.
- **The far kernel enforces.** The engine leaves out of its ceiling its own machine's credentials and exarch, as at home. Grants protect the place from the model, and not the agent from the place, which is trusted to run what it was sent.
- **A place that cannot build a sandbox refuses the launch** unless the base is `dangerous`. A container needs `bwrap`, `--user 1000` and `--security-opt=unmask=ALL`, and no added capability: `SYS_ADMIN` under a daemon that runs as root would give the commands the host.
- **The engine is sealed** (`process::seal`) before it reads a byte from the socket, as the keeper is, so no other process of its user opens its memory, save in the instant before ([[design/sandbox-limits|sandbox-limits]]).
- **The network is on or off** in a grant; no gate stands at a place ([[design/egress|egress]]).

## Boundaries

A place is a Linux machine, since the sweep needs a subreaper. The agent's side is Unix. A link that is cut, and not merely silent, ends the engine.

## Where

`exarch/src/place.rs` (`LIVENESS`) and `exarch/src/place/{link,keeper,messages}.rs`; `core/src/carrier/socket/line.rs` (the waits); `Agent::note_engine`, `record/remote.rs` (`RemoteEngine`) and `record/recover.rs` (`OldShellStatus`); `app/scratch.rs` (`SharedScratch`); `prompt/place.rs` and `data/place.ral` (the sections that the place's engine reads); `policy.rs` (`house`); `core/src/engine.rs` (`Engine::boot`, `house`). Shown against podman and `sshd` by `exarch/tests/integration/place.rs`.
