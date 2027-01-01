# The engine protocol

**A front-end and a ral engine speak one version-gated duplex protocol — a closed envelope with first-order open payloads — bound either by a direct call in one address space or by a codec across a socket, with identical meaning on both.**

The identity carrier is the socket carrier without the codec. A host facility that is not in the protocol does not exist, because no front-end holds a `Shell` (in the `ral` binary only its engine half does, [[invariants/ral-is-a-dag|ral-is-a-dag]]): a front-end reaches its engine only through dispatch and probe.

## One engine, two carriers

- One engine answers a run and a probe. The identity carrier calls it on the dispatching thread; the socket carrier runs it behind a frame loop over a socketpair, a re-exec'd process, a vsock into a guest or a link to a [[design/places|place]].
- The carriers differ only in the rails a dispatch is given: where its events go and who answers its enquiries. Strikes, reentrancy and every probe class are defined once.
- Both carriers start a session with an `Attach` that names the engine definition and either fresh-session parameters or a marshalled parent. The fresh parameters carry the cwd, environment overlay, ceiling, recorded narrowings, host configuration and console ownership. The engine's process may stand under a ceiling of its own machine's, which `run_engine` takes and no attach can lift, a child's image included. No attach names a home: an engine's home is its own process's `HOME`, which whoever starts that process gives it (the launching user's in process, `guest_abi::layout::HOME` in a guest), so nothing can disagree with it. The environment is laid before the host's boot function, which returns the host's ceiling resolved in it; the engine lays the recorded narrowings on the ceiling, as one chain.
- A fresh session that owns the console lends inherited stdin, the hook table and the startup terminal lease. A hook's aside keeps its session's stdin. An engine refusal carries its diagnostic to the host. A socket front-end that cannot encode the attach refuses it locally.
- A run may be made *aside* (`Run::aside`): it computes and enquires without the session's names, any authority or a worker, and only its report comes back, with the sources that the report cites.
- A run's host side is one object, `Host`, handed to each dispatch: it names who hears what the run surfaces (`listener`) and answers its enquiries, so the two cannot be bound to two hosts. The mute host `()` renders nothing and refuses every enquiry. What of the host outlives a run is another, `SessionHost`, installed once: workers deliver to it and ask it.

## Channels

|                   | answered                                  | one-way                                          |
| ----------------- | ----------------------------------------- | ------------------------------------------------ |
| **host → engine** | `Dispatch → Report`: one whole run        | `Strike`: stop one dispatch                      |
| **engine → host** | `Enquiry → Answer`, from a run or a worker | `Surface`: a run's live values, ordered before its `Report` |

- A channel is fixed by direction, by whether it is answered and by the scope of its handler; a new purpose is a class inside an existing channel, never a new channel.
- `Surface` is sequenced within its dispatch, strictly before that dispatch's `Report`. `Strike` is unsequenced: it must overtake an in-flight dispatch, and naming its dispatch makes a late one harmless, since a stale id strikes nothing.
- What `Surface` carries is `Surfaced`, whose variants keep the engine's facts, typed, apart from a script's values. It has two scopes because a producer can outlive its dispatch: `Event::Surface` is a running dispatch's; `SessionEvent::Surface` is one thing a session worker surfaces, sent as it happens. Its `done` follows its published ending, though a gather's child that outlived the grace may still surface after it. **Whoever first holds an effect tells it before doing anything else:** in process that is the thread that did it, over a socket the reader, which queues none. So a worker's effect stands in the record before what it asks next. A worker's effects are written as they arrive; only its ending waits to be read, so the front-end bounds what of endings waits unread: past the limit each further one has its words cut short, and the agent is told once.
- A probe is a `Frame`, not a `Run`: a pure reading of session state with no wall, sink or clock, legal only at a run boundary. It shares the engine's single worker rendezvous, so a probe sent mid-run is refused `Busy` as a second dispatch is.
- Read as asynchronous effects, `Surface` is a signal, `Strike` an interrupt whose handlers are the runtime's, and a worker handle a promise; `Enquiry → Answer` is signal, promise and await fused into one operation so that it stays inside its dispatch ([[related/asynchronous-effects|asynchronous-effects]]).

## Payloads

- The envelope (`Frame`, `Event`, `SessionEvent`, correlation ids, `Attach`) is a closed set of Rust types, so an envelope change is a protocol change. Every frame says `PROTOCOL_VERSION` before its body, and either end refuses a frame of another version by that number alone: the shape of such a body, a refusal's too, is unknown to it.
- Every open payload is first-order data ([[invariants/protocol-payloads-are-first-order|protocol-payloads-are-first-order]]); a payload the host relays but never reads crosses as bytes, and its meaning is a contract between two instances of one binary ([[invariants/ral-is-one-executable|ral-is-one-executable]]).
- The extension law: a new facility is a variant label on an existing channel plus a decoder arm at the receiving end. A class that nests tags draws the same loud refusal for an unknown tag as for an unknown class, so a nested family opens no silent hole.
- A payload is typed once for both ends: it is a first-order value as sent and a Rust type on either side, through one codec, read off the Rust declaration, that refuses an ill-shaped value naming what arrived.
- Downstream host failures cross as `HostFailure` (`host`, `message`, `advice` computed once from `HostCause`, [[invariants/core-names-no-host|core-names-no-host]]), and `ErrorFact` carries any resolved `WitnessSite` beside its `Reason` and `CallSite`.
- A child receives its parent as `Marshalled` bytes under either carrier: the lexical environment, the context (env overrides, cwd, grants, `args`), the handlers in force, the sources and the session's terms. Its streams, call site, cancellation scope and worker parent are its own. Its IR is admitted before it runs ([[invariants/marshalled-ir-is-admitted-before-it-runs|marshalled-ir-is-admitted-before-it-runs]]). A live handle is withheld in place ([[invariants/no-live-handle-reaches-a-child|no-live-handle-reaches-a-child]]).
- Resolved state stays on its host. An authored ceiling crosses as a grant value and is decoded where it lands; the narrowings above it cross back as opaque `RecordedGrants`, which the host returns when starting a fresh session, and opens only to refuse a resume that could not succeed ([[invariants/a-grant-is-decoded-where-it-lands|a-grant-is-decoded-where-it-lands]]). A grant goes back out for display as its value ([[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]]).
- A diagnostic crosses rendered, never as a live error ([[invariants/a-diagnostic-is-sent-rendered|a-diagnostic-is-sent-rendered]]).
- A change to a payload's shape bumps the protocol version, because the guest's engine ships in media built before the host ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- A frame is a version, a length and JSON with no depth cap; only the frame-length fuse bounds a frame. A frame that decodes but is out of protocol is a breach: the front-end reports a connection loss due to a protocol fault, and the socket engine ends the session `Corrupt`.

## Stopping

- A dispatch runs `within` a scope of its host's, which is how the host stops it. In process the run's scope is a child of that one; over a socket the front-end reads it while it waits and sends `Strike(dispatch, cause)`, which unwinds only that dispatch with the exact cause, even one not yet arrived.
- No frame carries a signal. A host reads its own through its scopes, so a process hosting many engines never has one signal reach them all ([[internals/signals-and-gestures|signals-and-gestures]]). A far engine takes no signal over, so a SIGTERM ends it at once; its front-end reads the end of the connection, and its keeper or guest sweeps what it started.
- A strike must reach an engine parked on an unanswered enquiry; the park polls the run's cancel cause between bounded waits. A host's own waits, to answer an enquiry or show a `Surface`, end with a scope it is given.

## Enquiries

- An enquiry lives inside its asker, and has no clock of its own. The run's own thread asks the dispatch's `Host`, as `Event::Enquiry`. A worker, a gather's child or a stage may outlive that dispatch, so it asks the `SessionHost`, as `SessionEvent::Enquiry`, and is answered on a thread of its own. The question names the run that its asker's scope lies under; a loose worker's names none. Where no session host answers, as in the REPL or for a stage of a run aside, it is refused.
- **The front-end answers a run, its children and its stages under the run's scope as it knows it**: under the dispatch's `within`, timed out with the run's wall. So a stop reaches every answer at once, over a silent engine too, and no shield of the engine's masks it. A question of a run that is over is dropped.
- A worker that is stopped otherwise (a `cancel`, a lost `race`) sends `Withdrawn`, and the front-end ends the scope that its answer waits under, as it does for all when the connection ends. A shield puts that off: the release of such a worker may still begin something within its grace, which it may not in process. A stop outranks whatever error it made of the answer: the front-end may know of the stop first, so it sends the `Strike` ahead of any answer that it gives once the run's scope is over.
- `SocketTransport::end` returns only when no thread answers a worker any more, over an engine that is given up on too.
- An enquiry is correlated by its own id, which no other bears in the session. Dispatches and probes share one id mint, so a probe's reading is never mistaken for a dispatch's `Report`.
- At most once: a dispatch, an enquiry and an answer each cross once, with no protocol-level retry. A broken transport fails the run as `Disconnect` and is never replayed.
- The identity carrier's listener has heard what was surfaced before the handler is called. Over a socket, the engine waits on the enquiry's id and the front-end's drain loop answers.
- A dispatch's handler runs on the dispatching thread inside its dispatch, so it must not dispatch, probe or reach the session of the transport it is answering; nor may a session host, whose thread the transport's end waits for ([[invariants/an-enquiry-handler-never-reenters-its-transport|an enquiry handler never re-enters its transport]]).
- Promote a verb to an enquiry only when the caller can observe and act on the host's answer, value or refusal, within the run. A result that arrives later belongs to the inbox ([[design/agents|agents]]).
- An enquiry may carry a whole file, a picture or one given to the user. It is read once, where the engine is and under the run's grant, and kept by the host; the transfer counts against the run's wall.
- The host handler validates the request and enforces its authority even if the builtin checked the request on the engine.

## Probes

- A probe's payload and its answer are one typed enum, so the two ends cannot disagree about what a probe means and a payload a probe does not take is unrepresentable.
- An answer is data, never a handle. An answer outside its class's shape is a protocol fault and disconnects the transport.
- A failed probe distinguishes a probe the engine would not read (a program error on the caller's side) from a probe no answer will ever come for (the far side's death), and never merges them.

## Liveness and disconnection

- Any byte that arrives is proof of life. Heartbeats exist only to manufacture traffic where the failure mode is silence rather than EOF, as across a vsock or a frozen link. The front-end pings from its attach on. An engine waits without limit for the attach's first byte, since it may be made long before it is spoken to, and from there on holds the front-end to a deadline.
- How long a front-end bears a silent engine is its caller's to say, in three numbers (`Liveness`): the interval between pings, the deadline after which the engine is lost, and the patience of a wait that nobody can stop, an attach's and an end's included. Core learns that a link may be down, and not why.
- **A wait for the engine is no wait on the socket.** A reader and a writer thread serve that; a dispatch, a probe, an attach and an end wait on one lock and one bell, and so can end. A cancelled scope ends the wait at once if the request has not been sent, and else once the engine is silent; while it is heard, the strike brings the report, for which it has the patience and no more. What was asked is then still due: the connection stands, the events of that request are dropped where they arrive, and the next request is not sent until its last event has come, nor while the engine is silent. The caller hears `GivenUp`, with whether the request had been sent.
- The front-end holds 64 MiB of a request's questions and answers, or one event of any size, for a host that is busy; beyond that its reader waits, and the engine's writes with it. An answer is not sent before the last one has been taken.
- A peer is declared dead only by EOF or by silence that this process sat through while it was probing ([[invariants/silence-is-counted-in-probes|silence-is-counted-in-probes]]). The one declared exception is a write blocked past the deadline, which reads as the peer's death.
- Every terminal cause is one `Disconnect`: either an attach refusal or a connection lost by closure, silence or a protocol fault. The first cause wins, and no frame retries into a disconnected transport.
- A frame the fuse refuses is the writer's fault. It is answered where its writer stands (a `Report` or reading by the engine's refusal, a `Dispatch` by a host-fault `Report`, a `Probe` by a rejection, an `Answer` by `Err`, an `Attach` by a refused attach); a frame with nowhere to refuse into is diagnosed and dropped.
- A wait that the connection's end ends says the recorded cause. A disconnected transport refuses a dispatch and a probe itself.
- Transport disconnection binds no host cancellation scope: EOF stops the socket engine's own runs and unblocks in-flight calls on that transport, while the host's life scope stands apart so a location can retire the dead session and boot a replacement.

## One session, one process, one connection

- The connection is the session, so no frame carries a session address. `Attach` opens it; `Detach` closes it with an `Ended` acknowledgment, emitted only after the engine thread has joined and no session worker remains. EOF initiates teardown and certifies nothing, and `Ended` vouches only for the engine's threads: the location's reaper certifies that the engine's process and its session have stopped ([[invariants/an-engine-is-replaced-only-over-a-certified-end|an-engine-is-replaced-only-over-a-certified-end]]).
- The process is the unit of forced termination. Cancellation is polling, not revocation ([[internals/cancellation|cancellation]]): an effect past its last check runs to completion, and only a process's death ends every thread at once. So no session is adopted into another's process; the identity carrier shares its host's process and accepts the weaker bound.
- No engine spawns an engine. A child or replacement on a socket is spawned by the guest daemon, or by a place's keeper, on a connection the host dials, born from an `Attach` carrying `Origin::Child` or `Origin::Fresh`, and it exists and is attached before the roster names it ([[internals/the-guest|the-guest]]).
- `/clear` and the replacement of a lost engine are host lifecycle, not frames: once the outgoing session is certified stopped, the host starts a fresh session.

## Platform neutrality

- A protocol type carries no platform `cfg`, even when only a Unix engine can construct a particular value, so a Windows front-end decodes a Linux guest's report at equal version. Only the code that produces or acts on such a value is gated.
- The connection's stream is std's owner of a connected stream socket, never a name for one address family, so a new transport is a constructor.

## Rejected

- gRPC, JSON-RPC and Cap'n Proto. This protocol needs requests in both directions, events ordered before a result on one stream, cancellation out of band that wakes a parked enquiry, and payloads of ral data (variants, bytes). gRPC and Cap'n Proto add a second schema language and generated code for two halves of one program built from this repository. JSON-RPC has the right shape, requests plus notifications over a typed envelope, but loses bytes and variants.

## See also

[[map/core/engine-protocol|engine-protocol]] and [[map/core/transport|transport]] (files and symbols), [[internals/a-run-end-to-end|a-run-end-to-end]] (one run through an engine), [[invariants/ral-core-is-synchronous|ral-core-is-synchronous]] (the run entry), [[design/grant|grant]], [[design/agents|agents]].
