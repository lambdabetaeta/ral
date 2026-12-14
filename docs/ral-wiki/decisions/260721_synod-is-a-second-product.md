---
status: active
amended_by: [decisions/261125_hot-shared-folders]
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [PRODUCT, Product, exit_if_re_exec_child, Scratch, SYNOD, Guest, boot_media, secure_host_stack]
---

# Synod is a second product over exarch-as-a-library

**Synod is its own crate over exarch as a library and the shared `desktop` crate: not a fork of exarch and not a `--profile` inside it.** An office-work agent for non-programmers and a coding agent for programmers want the same machinery and different descriptions, and the split falls exactly there: synod supplies a grant, a prompt and a product value; exarch supplies everything that runs them.

## Context

Both products run one loop ([[design/exarch-architecture|exarch-architecture]]): a provider loop whose only tool evaluates ral under host-installed grant layers. They differ in audience, vocabulary, failure surface, release cadence and security model. Synod always runs its agent in a guest machine ([[design/guest-machine|guest-machine]]); exarch runs on the host unless asked for one.

## Decision

Synod depends on exarch the way exarch depends on [[map/core|ral-core]], and reuses through exarch's public library surface:

- the re-exec trampoline, so synod re-execs itself for its sandbox child as ral and exarch do;
- the provider layer (transport, streaming, retry, usage, credentials; [[decisions/260625_shared-transport|shared-transport]]);
- the agent host and the port a frontend addresses it through ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]);
- the card vocabulary and the record types frontends draw ([[map/exarch/cards|cards]]);
- the per-product identity and scratch directory;
- the language reference text of its prompts;
- the host-stack sealing, the network-policy loader and the one guest-machine harness.

Synod owns its grant (a fixed ceiling over the guest's `/work` and scratch, each shared folder admitted on the host), its persona and toolbox, and its prompt assembly. It owns no turn loop, no provider code and no renderer.

Session assembly, the window and folder accounting are the `desktop` crate, which synod shares with `exarch-gui`: a product is a value of plain data and functions handed to the shell ([[map/desktop|desktop]]). The two products stay distinct thin crates with their own persona, editing scheme, profiles and policy. The crate graph is [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]].

## Rejected

- **A shared `agent-core` crate under both products.** It is the tidy shape for a third product. Taken for two, it would pin a guessed boundary between agent machinery and exarch's own description into the crate graph; the symbols synod actually reaches for are the evidence for where the line falls, and extracting afterwards is a mechanical move over a known list.
- **A `--profile synod` flag inside exarch.** Cheaper by a crate and worse by everything else: two products' conditionals in one loop, always under pressure toward one more branch; exarch's surface answerable to a user who does not program; and a flag cannot be left unshipped, so each release would carry the other product's persona and unfinished work.

## Consequences

- Every `pub` item synod and `desktop` reach is a reuse boundary: a change to it lands with its users. The relation is one-directional; exarch never depends on `synod` or `desktop`.
- [[invariants/ral-is-one-executable|ral-is-one-executable]] is unaffected: it forbids helper executables behind one product's back, not a second product.

## Where

- `synod/src/lib.rs`: `PRODUCT`; `synod/src/main.rs`: `exarch::exit_if_re_exec_child`, then `desktop::run`.
- `desktop/src/product.rs`: `Product`; `desktop/src/lib.rs`: `run`.
- `exarch/src/app.rs`: `Scratch`, `SYNOD`; `exarch/src/prompt.rs`: `RAL_REFERENCE`, `EDIT_REPLACE`; `exarch/src/policy.rs`: `secure_host_stack`; `exarch/src/net_policy.rs`: `load`; `exarch/src/host.rs`, `exarch/src/port.rs`: the host and port.
- `exarch/src/vm.rs`: `Guest`, `boot_media`, `available`, `Folder::admit`.
- Map: [[map/synod|synod]].
