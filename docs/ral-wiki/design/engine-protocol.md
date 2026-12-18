# The engine protocol

**A front-end and a ral engine speak one version-gated duplex protocol — a closed envelope with first-order open payloads — bound either by a direct call in one address space or by a codec across a socket, with identical meaning on both.**

The identity carrier is the wire carrier without the codec. A host facility that is not in the protocol does not exist, because no front-end holds a `Shell` (in the `ral` binary only its engine half does, [[invariants/ral-is-a-dag|ral-is-a-dag]]): a front-end reaches its engine only through dispatch, probe and control.

## One engine, two carriers

- One engine answers a run and a probe. The identity carrier calls it on the dispatching thread; the wire carrier runs it behind a frame loop over a socketpair, a re-exec'd process or a vsock into a guest.
- The carriers differ only in the rails a dispatch is given: where its events go and who answers its enquiries. `Control`, reentrancy and every probe class are defined once.
- Both carriers build a session the same way: an `Attach` names the engine (protocol version, installer tag, terminal, home) and its origin, a recipe or a marshalled parent. A recipe carries the cwd, an environment overlay, the launch ceiling, the agent's recorded narrowings sealed, the installer's config, and whether the session owns the console. The installer prepares the session and returns its ceiling layer; the engine alone assembles the stack, the ceiling first and the recorded narrowings met above it ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]).
- Only a recipe that owns the console lends inherited stdin, the hook table and the startup terminal lease; a hook's aside keeps its session's stdin, and a child owns none of them. A refusal reaches the host in the engine's own words as `Severed::Refused`, so a transport in hand is one its engine accepted.
- A run's host side is one object, `Host`, handed to each dispatch, so its surface and its enquiry desk cannot be bound to two hosts. The mute host `()` renders nothing and refuses every enquiry.

## Channels

|                   | answered                                  | one-way                                          |
| ----------------- | ----------------------------------------- | ------------------------------------------------ |
| **host → engine** | `Dispatch → Report`: one whole run        | `Control`: strike a dispatch, end the root       |
| **engine → host** | `Enquiry → Answer`, nested inside a run   | `Surface`: a run's live values, ordered before its `Report` |

- A channel is fixed by direction, by whether it is answered and by the scope of its handler; a new purpose is a class inside an existing channel, never a new channel.
- `Surface` is sequenced within its dispatch, strictly before that dispatch's `Report`. `Control` is unsequenced: it must overtake an in-flight dispatch, and naming its dispatch makes a late verb harmless, since a stale id strikes nothing.
- `Surface` has two scopes because a producer can outlive its dispatch: `Event::Surface` is a running dispatch's values; `SessionEvent::DeferredSurface` is a session worker's batch, delivered once when it settles ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]).
- A probe is a `Frame`, not a `Run`: a pure reading of session state with no wall, sink or clock, legal only at a run boundary. It shares the engine's single worker rendezvous, so a probe sent mid-run is refused `Busy` as a second dispatch is.
- Read as asynchronous effects, `Surface` is a signal, `Control` an interrupt whose handlers are the runtime's, and a worker handle a promise; `Enquiry → Answer` is signal, promise and await fused into one operation so that it stays inside its dispatch ([[related/asynchronous-effects|asynchronous-effects]]).

## Payloads

- The envelope (`Frame`, `Event`, `SessionEvent`, correlation ids, `Attach`) is a closed set of Rust types behind `PROTOCOL_VERSION`, checked at `Attach` and refused on mismatch: an envelope change is a protocol change.
- Every open payload is first-order data ([[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]]); a payload the host relays but never reads crosses as bytes, and its meaning is a contract between two instances of one binary ([[invariants/ral-is-one-executable|ral-is-one-executable]]).
- The extension law: a new facility is a variant label on an existing channel plus a decoder arm at the receiving end. A class that nests tags draws the same loud refusal for an unknown tag as for an unknown class, so a nested family opens no silent hole.
- A payload is typed once for both ends: it is a first-order value on the wire and a Rust type on either side, through one codec (`record!`, `label!`, and `variant!` with unit, tuple and inline struct arms) that refuses an ill-shaped value naming what arrived.
- Downstream host failures cross as `HostFailure` (`host`, `message`, `advice` computed once from `HostCause`, [[invariants/core-names-no-host|core-names-no-host]]), and `ErrorFact` carries any resolved `WitnessSite` beside its `Reason` and `CallSite`.
- A child receives its parent as `Marshalled` bytes under either carrier; its IR is admitted before it runs ([[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]]). A live handle is withheld in place ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).
- Resolved state stays on its host. An authored ceiling crosses as a grant value and is decoded where it lands; the narrowings above it cross back as opaque `SealedGrants`, which the host keeps unread and returns in a later recipe ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). A grant goes back out for display as its value ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).
- A diagnostic crosses rendered, never as a live error ([[invariants/a-diagnostic-crosses-the-wire-rendered|a-diagnostic-crosses-the-wire-rendered]]).
- A change to a payload's shape bumps the protocol version, because the guest's engine ships in media built before the host ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- Frames are length-prefixed JSON with no depth cap; only the frame-length fuse bounds a frame. A frame that decodes but is out of protocol is a breach: the front-end severs `Faulted`, and the wire engine ends the session `Corrupt`.

## Control

- `Strike(dispatch, cause)` unwinds only that dispatch with the exact cause, even one not yet arrived. `End(cause)` cancels the durable root — every run and every worker, for good — with a closed `RootCause`: `Cancelled`, `Terminated` or `Aborted`.
- No engine folds its process's signals. Its front-end forwards them as these verbs, aiming an interrupt only at a dispatch it sent before the interrupt was raised, so a process hosting many engines never has one signal reach them all ([[internals/signals-and-gestures|signals-and-gestures]]).
- A strike must reach an engine parked on an unanswered enquiry; the park polls the run's cancel cause between bounded waits.

## Enquiries

- An enquiry lives inside its run: same wall, same foreground cancel scope, no clock of its own. A worker is built with no desk, because it outlives the `Report` its answer would be ordered before.
- An enquiry is correlated by its own id, and the dispatch is implicit in which enquiry is outstanding. Dispatches and probes share one id mint, so a probe's reading is never mistaken for a dispatch's `Report`.
- At most once: a dispatch, an enquiry and an answer each cross once, with no protocol-level retry. A broken transport fails the run as `Severed` and is never replayed.
- Under the identity carrier the desk is a direct call that first drains the surface values the run already queued, so a handler's own output cannot outrun the run's earlier values. Under the wire the desk is the codec: the engine parks on the enquiry's id and the front-end's drain loop answers.
- A handler runs on the dispatching thread inside its dispatch, so it must not dispatch, probe or reach the session of the transport it is answering ([[invariants/a-desk-never-reenters-its-transport|a-desk-never-reenters-its-transport]]).
- Promote a verb to an enquiry only when the caller can observe and act on the host's answer, value or refusal, within the run. A result that arrives later belongs to the inbox ([[design/agents|agents]]).
- Authority is enforced at the desk, never by a visibility filter over the verbs a builtin advertises: the engine may be another machine, and the desk re-validates what the builtin already checked.

## Probes

- A probe's payload and its answer are one typed enum, so the two ends cannot disagree about what a probe means and a payload a probe does not take is unrepresentable.
- An answer is data, never a handle. An answer outside its class's shape is the engine breaking the protocol: the typed reading severs the transport `Faulted`.
- A failed probe distinguishes a probe the engine would not read (a program error on the caller's side) from a probe no answer will ever come for (the far side's death), and never merges them.

## Liveness and severance

- Any frame that arrives is proof of life. Heartbeats exist only to manufacture traffic where the failure mode is silence rather than EOF, as across a vsock. The first `Ping` an engine receives arms its read deadline; a front-end that never pings leaves its patience infinite.
- A peer is declared dead only by EOF or by unanswered probes this process sent ([[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]]). The one declared exception is a write blocked past the deadline, which reads as the peer's death.
- Every terminal cause is one `Severed`: the attach refused, the stream closed or a frame failed to cross, silence past the deadline, or the engine answered outside the protocol. It is terminal for that transport: first cause wins, and no frame ever retries into a severed transport.
- A frame the fuse refuses is the writer's fault. It is answered where its writer stands (a `Report` or reading by the engine's refusal, a `Dispatch` by a host-fault `Report`, a `Probe` by a rejection, an `Answer` by `Err`, an `Attach` by a refused attach); a frame with nowhere to refuse into is diagnosed and dropped.
- The reader severs before it closes the event stream, so a closed stream proves a cause exists to read back. A severed transport refuses a dispatch and a probe itself.
- Transport severance binds no host cancellation scope: EOF stops the wire engine's own runs and unblocks in-flight calls on that transport, while the host's life scope stands apart so a location can retire the dead session and boot a replacement.

## One session, one process, one connection

- The connection is the session, so no frame carries a session address. `Attach` opens it; `Detach` closes it with an `Ended` acknowledgment, emitted only after the engine thread has joined and no session worker remains. EOF initiates teardown and certifies nothing, and `Ended` vouches only for the engine's threads: the location's reaper certifies that the engine's process and its session have stopped ([[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]]).
- The process is the unit of forced termination. Cancellation is polling, not revocation ([[internals/cancellation|cancellation]]): an effect past its last check runs to completion, and only a process's death ends every thread at once. So no session is adopted into another's process; the identity carrier shares its host's process and accepts the weaker bound.
- No engine spawns an engine. A wire child or replacement is spawned by the guest daemon on a connection the host dials, born from an `Attach` carrying `Origin::Child` or `Origin::Recipe`, and it exists and is attached before the roster names it ([[internals/the-guest|the-guest]]).
- `/clear` and the replacement of a lost engine are host lifecycle, not frames: once the outgoing session is certified stopped, the host boots a fresh engine from a recipe.

## Platform neutrality

- A wire type carries no platform `cfg`, even when only a Unix engine can construct a particular value, so a Windows front-end decodes a Linux guest's report at equal version. Only the code that produces or acts on such a value is gated.
- The wire's stream is std's owner of a connected stream socket, never a name for one address family, so a new transport is a constructor.

## Rejected

- gRPC, JSON-RPC and Cap'n Proto. This protocol needs requests in both directions, events ordered before a result on one stream, cancellation out of band that wakes a parked enquiry, and payloads of ral data (variants, bytes). gRPC and Cap'n Proto add a second schema language and generated code for two halves of one program built from this repository. JSON-RPC has the right shape, requests plus notifications over a typed envelope, but loses bytes and variants.

## See also

[[map/core/engine-protocol|engine-protocol]] and [[map/core/transport|transport]] (files and symbols), [[internals/a-run-end-to-end|a-run-end-to-end]] (one run through an engine), [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]] (the run entry), [[design/grant|grant]], [[design/agents|agents]].
