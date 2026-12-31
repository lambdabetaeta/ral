---
verified_at_commit: 3c5f15b2ab7c7927404fcfb32f9ee3186ece26f9
verified_at_date: 2026-12-21
against: [design/agents, design/residency]
---

# pi-durable

**pi-durable resumes checkpointed execution; exarch keeps a causal record, reconciles it, and requires input to continue.** The comparison is against the [`@earendil-works/pi-durable` documentation](https://github.com/earendil-works/pi/blob/a0d4fae4d4bc6df90a625821fb314db9a2e705f6/packages/durable/README.md).

- **Transaction scope.** pi-durable atomically commits entries, typed documents and task changes across one storage. exarch uses one sealed line per decision across the agents of one exarchate, not a general document or task store ([[internals/session-record|session record]]).
- **Storage versus certification.** pi-durable publishes storage commits; power-loss guarantees depend on the backend and options. Its documented Node SQLite backend uses WAL with `synchronous = NORMAL`, and its JSONL backend offers opt-in file syncing. exarch may publish provisional rows at append, but certifies a captured prefix at effect and acknowledgement boundaries. One flush can cover decisions from several agents.
- **Interrupted effects.** pi-durable reruns a tool only if it is marked replay-safe; an interrupted unsafe tool yields an error with the output committed so far. Replay-safe code mode reuses journaled results and reattaches to nested calls by key. exarch reruns neither the shell call nor its enclosing deliberation: a completed result stands, a missing dispatched result is answered from qualified evidence, and untouched calls are marked unrun ([[internals/context-fold|context fold]]).
- **Continuation.** pi-durable's scheduler resumes checkpointed work, including stored sleeps, and an interrupted model request can consume a retry. exarch resume reconstructs open lives and imports pending input without opening work. `--continue` explicitly stages new input for interrupted roots; it is not a scheduler resume ([[internals/resume|resume]]).
- **Input identity.** pi-durable accepts caller-supplied request IDs to recover the original submission. exarch's startup reconciliation reuses an untaken seed with matching kind and exact text for that root. This has a narrower purpose than general submission deduplication.
