---
generated_at_commit: 58f68d0da
generated_at_date: 2026-12-30
covers_paths: [exarch/src/shell_eval/builtins.rs, exarch/src/shell_eval/builtins/, exarch/src/skill.rs, exarch/src/skill/, exarch/src/enquiry.rs, exarch/src/picture.rs, exarch/src/library.rs, exarch/data/agent.ral]
---

# Map: exarch / builtins

**exarch's builtins are Rust atoms in `shell_eval/builtins.rs` and harness verbs in `shell_eval/builtins/harness.rs` answered by the enquiry handler; this page names where each family lives.** Core never inspects these entries ([[design/builtins|builtins]]); each verb's type and refusals are its `help` and `explain` text.

- `shell_eval/builtins.rs`: `builtins()` returns the `Builtins` carrying `EXARCH_BUILTINS` and `HARNESS_BUILTINS`. `boot::engine_runtime` installs it on either carrier, `ENGINE_TAG` (`"exarch-agent"`) names its engine definition in `EngineSpec`, and the prompt's builtin index reads the same builtins.
- Atoms in `builtins.rs` and `builtins/edit.rs`, by family:
  - read: `view-text`, `view-hash`, and `exarch-look`, which reads at most one byte past `picture::MOST_BYTES` and enquires `Request::Look`, so that a refusal is an error the script can catch. A file it cannot read is enquired about too, with a few words of why, so the host draws the refused act; the script's error is then the read's own; no worker or pipeline stage may call it.
  - give: `exarch-give` reads a file and enquires `Request::Give` with the last name of its path. Its answer is the name that the file was kept under. A file it cannot read is the call's own error, and the host hears nothing of it.
  - search: `grep-files`, `grep-hidden`, `explore-dir`, `find-files`. Every walk is core's (`Shell::admitted_walk` over `Walk::search`); exarch owns the matching and the ranking, and `next_read` reports an entry the walk could not read on stderr and skips it.
  - edit, in `builtins/edit.rs`: `edit-hash`, `edit-replace`. A witness is `line_hash` refined by `window_hashes`; the algorithm is [[design/hash-addressed-editing|hash-addressed-editing]], the batch rule [[invariants/an-edit-batch-is-all-or-nothing|an-edit-batch-is-all-or-nothing]].
  - surface: `exarch-surface` is core's `builtin_surface`, once `card::fault` finds nothing wrong in the card.
  - skills: `skill-list`, which surfaces nothing, and `skill`, which surfaces `` `skill `` once the body is in hand.
- Each atom reads through `Shell::locate` or `locate_if_admitted` and writes through `Shell::atomic_rewrite`, under the run's [[design/grant|grant]], attaching its own situational hints via `Error::with_hint` and raising `crate::failure::*` via `Reason::host` / `DecodeCause::host` ([[invariants/core-names-no-host|core-names-no-host]]). Its file I/O sits below the redirect frame and surfaces one observation per logical operation ([[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]], [[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]]); the editors surface one diff card ([[map/exarch/cards|cards]]).
- `skill.rs`: `roots(cwd)` gives the skill roots, `discover_metadata` serves the prompt's `Skills` section and `discover_all` the builtins, both judging reads by the same grant stack; `BUILTIN` holds the compiled-in skills ([[invariants/every-setting-is-explained-to-the-agent|every-setting-is-explained-to-the-agent]]).
- `library.rs` and `data/agent.ral`: `install_agent_library` sources the helper library (`view-text-around`, `view-hash-around`, `exarch-tasks`, `exarch-goal`) into the session from `boot::boot_engine`; `agent_library_docs` gives `help` their entries.
- `shell_eval/builtins/harness.rs`: `exarch-agents`, `exarch-board`, `exarch-schedules`, `exarch-pins`, `exarch-config`, `exarch-context`, `mcp-list`, `mcp-call`. An MCP verb parses the address, has the shell judge the grant for it (`Shell::check` of `Flag::Server`) and then enquires. Each other verb decodes the model's argument as a `Request`, enquires through the handler borrowed by `Mooring<'_>`, and admits the answer only in the shape `Request::owed` names. `exarch-agents` and `exarch-pins` are boundary builtins ([[invariants/a-boundary-returns-data|a-boundary-returns-data]]).
- `enquiry.rs`: shared `Datum` codecs for `Request`, its command families, `Look`, `Give` and `McpCall`; `Word` decodes `exarch-agents` input before the builtin marshals the parent for `start`, or works out the grant for `listen`; `AgentInfo` is its roster row.
- The handler that answers the verbs is on [[map/exarch/tools|tools]]. The behaviour behind them: [[design/agents|agents]], [[design/pins|pins]], [[design/context|context]], [[internals/context-fold|context-fold]].
- `picture.rs`: `Picture`, a PNG or JPEG that a model is shown, looked at or come with a message; `Picture::of`, which refuses what some service would; `Picture::fitted`, which makes a message's fit; its message and its weight. The handler is `agent/enquiry/look.rs`.
- `workers` is core's ([[map/core/builtins|core builtins]]); of exarch's builtins, `mcp-list` and `mcp-call` alone reach the network, and from the host ([[design/mcp|mcp]]).
