---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/engine-protocol, design/effects-handlers, design/agents]
---

# Asynchronous effects: the calculus of the engine protocol

**Æff decouples an algebraic operation's call from its answer: a computation issues outgoing *signals* and receives incoming *interrupts*, each one-way, and recovers a synchronous call as a signal, a promise of the reply and an `await`. ral's engine protocol ([[design/engine-protocol|engine-protocol]]) is this picture with the engine and its host as the two processes, except that ral keeps the synchronous call primitive so the transcript stays ordered, gives interrupts to the runtime alone, and defers a worker's signals to a session scope.**

Æff is Ahman and Pretnar's (POPL 2021); its higher-order sequel (LMCS 2024) adds dynamic process creation and modal payloads.

## Correspondences

- **Signals are `Surface`.** `↑op(V, M)` issues `op` and continues as `M` without waiting; `surface` hands the host a value and continues.
- **Interrupts are `Control`.** `↓op(V, M)` arrives at any point of `M` from outside; `Strike(id, cause)` and `End(RootCause)` arrive at any point of a run, out of band.
- **Promises are handles.** `promise … as p` yields a promise and `await p until ⟨x⟩ in M` blocks on it; `spawn` yields a handle and `await` blocks on it. The sequel's dynamic process creation is `spawn`.
- **The synchronous call is derived.** In Æff a call that wants an answer is a signal out, an interrupt handler for the reply and an `await`. `enquire` is that sequence, built in.
- **Parallel composition is the carrier.** `P ∥ Q` turns one process's signals into the other's interrupts; the carrier does the same for engine and host, in one address space or across a socket.

## Divergences

- **Interrupt handlers belong to the runtime alone.** In Æff a computation installs handlers for the interrupts it expects. In ral only the runtime handles `Control` (`Scopes::apply`); the nearest a program comes is a `guard` release, which runs on a stop but cannot resume the computation.
- **The synchronous call stays primitive.** An enquiry borrows its handler for the dispatch and must be answered before its `Report`, preserving transcript order. A worker or pipeline stage does not inherit this capability ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]).
- **Signals wait for their scope.** An Æff signal propagates at once. A session worker's `surface` is buffered on a session-scoped channel, flushed at its completion and rendered at the host's next boundary ([[decisions/260622_surface-delivers-itself|surface-delivers-itself]]), as a Unix kernel delivers a pending signal only on the return to user mode.
- **Point to point, not broadcast.** Æff broadcasts a signal to every parallel process. An engine speaks only to its host, and a host fans out by its own machinery ([[design/agents|agents]]).
- **First-order payloads, not modal ones.** The sequel types code that may cross between processes with a modality. ral admits only first-order `FOValue`s at an open payload position and carries a child's parent as opaque `Marshalled` bytes that only the receiving engine reads.

The comparison with JSON-RPC, gRPC and Cap'n Proto is in [[design/engine-protocol|engine-protocol]].

## What ral could borrow

- **Interrupt handlers for long-lived workers.** A worker that must react to its host mid-flight cannot hear it; an Æff-style handler is the principled shape, should the need arrive.
- **The session scope as a handler in the calculus.** Æff gives signals and interrupts an operational semantics; a boundary-flushed handler would give the same to ral's deferred channel.

Cite:
- Ahman and Pretnar, *Asynchronous effects*, **POPL** 2021 (PACMPL 5), [doi:10.1145/3434305](https://doi.org/10.1145/3434305).
- Ahman and Pretnar, *Higher-order asynchronous effects*, **LMCS** 2024, [doi:10.46298/lmcs-20(3:26)2024](https://doi.org/10.46298/lmcs-20(3:26)2024).
