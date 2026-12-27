# The ral/exarch wiki — maintainer contract

This directory is a persistent, interlinked knowledge base for **ral** (the
language and runtime) and **exarch** (the LLM agent embedding it). You — the
LLM — write and maintain every page here. The human curates sources, directs
the analysis, and asks questions. You do the bookkeeping.

This file is the schema: it tells you how the wiki is structured and what to do
when ingesting a change, answering a question, or linting. Keep it current as
the conventions co-evolve.

The wiki lives at `docs/ral-wiki/` in the public ral repository. Browse it
locally by opening this directory as an Obsidian vault — wikilinks, graph view,
backlinks, and search work directly, no build step.

## What this wiki is for

It captures the **durable** knowledge that the code itself cannot hold: *why*
the design is the way it is, the invariants it must preserve, the decisions
that produced it, and a thin map of *where* things live. It is not a mirror of
the source — `docs/SPEC.md` is the formal published reference, and the code is
the truth. The wiki links to both; it never copies them.

**One home per claim.** A fact lives on exactly one page; every other page
links to it. Before writing a claim, find its home (qmd, or `index.md`); if
none exists, the page whose layer fits it becomes the home.

## Layers

The wiki has six layers, each with a different relationship to staleness and
its own page format.

**`design/` — the idea.** Theory pages (call-by-push-value, algebraic effects,
deep self-masking handlers, row types, the capability calculus) and
cross-cutting concept pages that span ral and exarch (e.g. `grant`). The
thesis is the first sentence, in bold; then bullets. A page may close with a
short `## Rejected` section. No file paths, and symbols only where the concept
*is* the type (`grant`, `Ending`): mechanism goes to `internals/`, names to
`map/`. No frontmatter, no staleness stamp. A design page changes only when a
decision changes it.

**`invariants/` — one hard rule per page.** The H1 is the rule as a sentence
and the slug is the same rule as a short kebab-case sentence. The first
paragraph is that rule in bold, one sentence. Then, in order:
- `## Why` — at most five lines.
- `## Where` — the enforcing symbol and file and the pinning tests by name, or
  the words "Not mechanically enforced: a review rule."
- `## See also`.

No frontmatter, no mechanism narrative, no "this page is the one home of" and
no "this is a hard rule".

**`decisions/` — why we changed.** One page per *architectural* decision,
named `YYMMDD_slug.md`. A refactor, convention or cleanup is not a decision:
state it as an invariant or a map line. A page has, in order: `# Title`, a bold
one-sentence thesis, `## Context`, `## Decision`, `## Rejected` (alternatives
and why), optionally a short `## Consequences`, and `## Where` (code). It
carries no implementation plan, test plan, acceptance status, verification
log, measurement diary, version number (`PROTOCOL_VERSION n`), commit hash,
plan-step label (`Q3`, `D5`), dated amendment note or quote of the user. Only
`## Where` names code.

Frontmatter:

```yaml
---
status: active
amended_by: [decisions/261102_a-written-key-is-a-name]
verified_at_commit: 8cd5879
verified_at_date: 2026-05-31
anchors: [run_phrases, Machine]
---
```

- `status` is exactly one of `proposed | active | fixed | superseded |
  rejected | open`: a bare word, never prose, never `accepted`, `complete` or
  `amended`.
- Forward links live only in frontmatter, as YAML lists of wiki paths without
  extension or brackets. `superseded_by` is required when the status is
  `superseded` and names an existing `decisions/` page, never a `map/` or
  `design/` page. `amended_by` is optional. No `supersedes`, `amends`, `with`
  or ad-hoc keys, and no wikilink strings in frontmatter.
- An `active` page with a `## Where` carries `verified_at_commit`,
  `verified_at_date` and `anchors`; the drift lint checks them as it does an
  `internals/` page's.
- No amendment banners. A decision states the decision as it now stands. When
  a later decision changes part of it, fold the surviving change into the text
  and list the later page in `amended_by`, or supersede the page. Reasoning
  that is still true stays; mechanism that is gone is cut, not annotated.
- A decision whose reasoning its successor or a `design/` or `invariants/`
  page fully carries is retired: see Retiring and merging pages. Git history is the
  record.

**`internals/` — how it runs.** A small, curated set of narratives, one per
flow or mechanism: a runtime flow that crosses subsystems, or an algorithm whose
*how* neither `map/` (which points at code) nor `design/` (which argues the
choice) carries. Never a file-by-file restatement of one `map/` page. An
internals page explains how a behaviour is realised in terms stable across
refactors; it links **down** to `map/` for symbols and **up** to `design/` for
why. The test: if a claim's content *is* a particular file or symbol, it
belongs in `map/`; if it argues a choice, in `design/`; if it narrates how the
parts move at runtime, here. Frontmatter:

```yaml
---
verified_at_commit: 8cd5879
verified_at_date: 2026-05-31
anchors: [run_phrases, Settled<Value>, Machine, Frame]
---
```

`anchors` are the at most about twelve load-bearing symbols the narrative
depends on. They are the drift signal — semantic rather than mechanical: a file
move alone does not stale the page, a vanished anchor or a superseding
decision does.

**`map/` — where.** Thin per-subsystem pages. One sentence saying what the
subsystem is, then one bullet per file or module naming its role and key
symbols, then links to `internals/` and `design/`. Budget about 80 lines. No
argument, no behaviour narration, no test-name lists, no benchmarks, no UI
behaviour specs, no copied help text or SPEC content; a map page never
reproduces code. Frontmatter:

```yaml
---
generated_at_commit: 88e94f0
generated_at_date: 2026-05-30
covers_paths: [exarch/]
---
```

The `covers_paths` of map pages are disjoint, so each file is mapped once.
This stamp is what keeps the volatile layer honest — see Lint. This is also
the only home of buffer caps and other tunable constants.

**`related/` — how it compares.** One page per published system or tight
cluster (a calculus, a language, a body of work), read against ral's own pages:
what corresponds, what deliberately diverges, what ral could borrow. Durable on
the external work, keyed to ral's design by a stamp naming the pages it rests
on:

```yaml
---
verified_at_commit: 2c7c523
verified_at_date: 2026-06-03
against: [design/grant, design/effects-handlers, design/cbpv]
---
```

`against` is the drift signal: a file move never flags the page, but a
`decisions/` page that supersedes a compared-against design page does. These
pages are seeded by a query that reads ral against a source the human is
studying.

## Navigation files

**`index.md`** and **`decisions/index.md`** — the content catalogue, the latter
holding the `decisions/` entries, which the former links in one line. Every
other page appears once under its layer, grouped by topic, as an aliased wikilink
and its thesis in at most about 25 words, taken from the page's own bold first
sentence. Nothing else per entry: no stamps (provenance lives in page
frontmatter), no commentary, no gaps list. Read it first when answering a
query, then drill into pages. An ingest touches it only when a page is added,
retired or its thesis changes. No other folder has an index, and there is no
timeline file: git history is the timeline.

## Retiring and merging pages

A page may be retired when another page fully carries its claims. To retire a
page: `git rm` it, retarget every inbound wikilink to its successor (or remove
the link when there is none), and grep the repository for citations of its
path (code comments, `docs/`, `scripts/`, `site/`) and update them. When
merging, move the surviving claims to the successor first, then retire.
Never retire or move a page code cites without updating the citation in the
same commit. Update its index and rebuild the qmd index.

## Searching the wiki (qmd)

The wiki has its own **project-local** retrieval index, built by **qmd** — an
on-device hybrid search engine (BM25 + local vector embeddings + reranking, all
offline). The index lives at `<repo>/.qmd/` and covers only this wiki: qmd finds
it by walking up from its working directory for `.qmd/index.yaml` (the way git
finds `.git`), and the qmd MCP server runs with the repo root as its cwd, so it
serves this index and no other. A search from here can only ever return wiki
documents — isolation is structural, not a matter of scoping.

**Use it as the first-pass retrieval over the wiki:** ranked lexical and semantic
search lands on the right page faster than scanning `index.md`, and surfaces
pages whose one-line thesis doesn't obviously match the question. Reach it
through the qmd MCP tools:

- **`mcp__qmd__query`** — the main entry. Combine typed sub-queries for recall —
  `lex` (BM25 keywords) for known terms and symbols (`grant`, `unify_row`,
  `Settled<Value>`), `vec` (a natural-language question) for concepts, both
  together when unsure. The first sub-query carries double weight, so lead with
  the strongest signal. No `collections` filter is needed — the index holds only
  this wiki.
- **`mcp__qmd__get`** — read an indexed page by path or `#docid` from a result;
  a line-range suffix (`map/core/ir.md:80:60`) reads context around a hit.
- **`mcp__qmd__multi_get`** — batch-fetch by glob (`design/*.md`) or a list.
- **`mcp__qmd__status`** — index health and document count.

**The index is a generated snapshot — `.qmd/` is gitignored and there is no
file-watcher.** After an ingest changes pages, rebuild it so retrieval reflects
the new state, in the same commit as every other bookkeeping step:

```bash
./scripts/wiki-index.sh
```

The script regenerates `.qmd/index.yaml` and runs `qmd update` (re-scans the
markdown, cheap) then `qmd embed` (re-vectorises only the changed chunks). The
MCP server reads the index when it starts, so a rebuild is picked up by the next
editor session.

## Linking

Use Obsidian wikilinks. Always give a path link a display alias so reading view
shows a clean name rather than a slash-path: write `[[design/cbpv|cbpv]]`, not
`[[design/cbpv]]`; for a dated decision strip the prefix,
`[[decisions/261102_a-written-key-is-a-name|a-written-key-is-a-name]]`. A bare
same-folder link like `[[a-function-has-fixed-arity]]` needs no alias. Cross-link ral and exarch aggressively — the connections are the point
(an exarch sandbox page must link the ral `grant` page). Link to `docs/SPEC.md`
sections and to source paths rather than restating them.

## Operations

**Ingest.** The trigger is a landed change or a design conversation, not a
dropped file. When a commit/PR lands or a decision is reached:
1. Read the diff (or the conclusion of the conversation).
2. Update the `map/` pages whose `covers_paths` the change touched; re-stamp them.
3. If a decision was made, add a `decisions/` page; if it replaces one, apply
   the forward-link rules above.
4. If an invariant was discovered or changed, add/edit an `invariants/` page.
5. If the change alters a runtime flow or the machine model an `internals/` page
   narrates, update that page and re-verify its `anchors`.
6. Update `index.md`, or `decisions/index.md`, where a page was added, retired or its thesis changed.
7. Rebuild the qmd index — `./scripts/wiki-index.sh` (see Search) — so retrieval
   reflects the new pages.
Fold this into the existing "commit after every parcel of work" habit — the
wiki update belongs in the same commit as the change it describes.

A page can't stamp the commit it ships in (the hash isn't known yet, and
amending changes it). In a single commit, stamp the **parent** hash — one
stale, by design. Don't chase your own hash with a second commit or an amend.

**Query.** Retrieve with qmd (see Search) or read `index.md`, drill into the
relevant pages, synthesise an answer with `[[wikilink]]` citations. A good
answer that is worth keeping is filed back as a new `design/` page — explorations
compound like ingests do. `design/` is the home for cross-cutting concept pages
too (e.g. [[design/grant|grant]],
[[design/exarch-architecture|exarch-architecture]]); there is no separate
`concepts/` folder.

**Lint.** Periodically health-check. The mechanical checks below — map drift,
missing `anchors`, `related/` staleness, and the `docs/SPEC.md` stamp — are what
`./scripts/wiki-drift.sh` performs, at no token cost; it prints one
tab-separated line per finding, so its output serves directly as the work-list.
Run it first and reserve judgement for what it cannot decide. Findings exit zero;
missing prerequisites and Git, search or IO failures exit nonzero.

The TSV work-list uses `MAP`, `ANCHOR`, `RELATED` and `SPEC` records. Two
additional records preserve uncertainty rather than claiming no drift:
- `UNKNOWN_HISTORY <page> <field> <stamp|none> <reason>`: a missing or
  unresolvable commit, or incomplete shallow history. In a shallow checkout,
  only a stamp resolving to HEAD is counted; fetch complete history to compare
  older stamps. An unavailable count is never reported as zero.
- `UNVERIFIED_ANCHOR <page> <stamp> <anchor> unsupported-syntax`: no literal
  match, and the anchor is outside the supported identifier/`::` syntax.

Anchor lookup searches the production source trees listed once in the script,
including the GUI, VM and guest crates, excluding vendor and build outputs.
Qualified items are checked in candidate module files; associated functions in
files with a matching impl header. This is a source-existence heuristic, not
Rust name resolution. Related-page scans exclude both indexes; SPEC comparisons
remain scoped to core/ral/exarch.

- *Map drift (mechanical):* for each `map/` page, run
  `git log <generated_at_commit>..HEAD -- <covers_paths>`. Non-empty output means
  the page may be stale; re-ingest it. Never silently trust an unstamped or
  drifted map page.
- *Internals drift (semantic):* for each `internals/` page, and each `active`
  `decisions/` page with `anchors`, confirm its `anchors` still exist in the
  code and that no `decisions/` page supersedes the narrative. A file move
  alone does not flag the page — a vanished anchor or a superseding decision
  does. On confirmation, bump `verified_at_commit`.
- *Related drift (semantic):* for each `related/` page, confirm no `decisions/`
  page supersedes a design page in its `against` list. On confirmation, bump
  `verified_at_commit`.
- *Format:* frontmatter matches the layer exactly; `status` is in the closed
  enum; `superseded_by` and `amended_by` name existing `decisions/` pages;
  `covers_paths` of map pages are disjoint; every page is in one index once.
- *Links:* every wikilink resolves; no page cited from code has moved.
- *Contradictions:* claims stated on more than one page, or that disagree.
- *Orphans:* pages with no inbound links; missing cross-references.
- *Gaps:* concepts referenced but lacking a page.

## House style

Honour the repository's existing authoring rules, which apply here too:
- Describe the design in **theoretical language** (CBPV / PL / effects
  vocabulary), as factual present-tense statements — not "fast path / jacket /
  lock-step" jargon.
- **No archeology.** Describe only what is true now. No tombstones, no
  "formerly X", no contrast with the old shape. Supersession lives in
  `decisions/` frontmatter, not in prose scattered across pages.
- Prefer short, plain pages. No rhetoric, no metaphor, no invented jargon, no
  sentence that says nothing checkable. A page earns its length.
- **Lead with the thesis, then bullet the structure.** Open a page or section with
  the organising idea in one sentence; set the load-bearing claim in bold,
  italicise a technical term on first use, then enumerate the parts as bullets
  rather than a wall of prose. Each bullet is one precise claim, not a paragraph.
- **Vocabulary.** Never write "callable" or "door(s)": say thunk, function or
  block, or name the actual check. Never call the user "owner" and never name or
  quote him. No personal data such as emails. Never mention the
  formalisation or its tooling.

## Website

The wiki is published as its own sub-site under `site/wiki/` (e.g. `/ral/wiki/`) by **Quartz v5**, in the same Pages workflow: Quartz is cloned pinned at tag `v5.0.0`, given our `scripts/wiki/quartz.config.yaml`, and pointed at the wiki (`npx quartz build -d docs/ral-wiki -o site/wiki`). `scripts/wiki/build.sh` reproduces this locally, reusing its install until the script, the config or Node changes (needs Node ≥ 22 / npm; pass `--serve` to preview). `site/wiki/` is gitignored.
