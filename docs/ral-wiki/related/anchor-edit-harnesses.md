---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/hash-addressed-editing]
---

# Anchor-based edit harnesses

**Anchor-based edit harnesses address a line by a hash or tag instead of by quoting it; ral's exarch shares the stateless digest but widens the window until the anchor is unique** ([[design/hash-addressed-editing|hash-addressed-editing]]).

A `str_replace` tool makes the model reproduce the old text exactly and fails on zero or several matches. An anchor harness replaces that block with a short name for the line, so the model emits only an anchor and the new text, and an anchor that no longer matches the file rejects the edit.

## Hashline

Can Bölük, [“The Harness Problem”](https://blog.can.ac/2026/02/12/the-harness-problem/) (2026).

- Read and grep output tags each line `LINE:HASH|text`, with a 2–3 character content hash (`2:f1|  return "world";`).
- An edit cites tags: replace one line, replace a range, or insert after a tag. A file changed since the read no longer matches, and the edit is rejected before anything is written.
- The post does not say how the hash is computed or how repeated lines are told apart; the line number is part of every tag.

## Dirac

[“Hash Anchors, Myers Diff, single-token edits”](https://dirac.run/posts/hash-anchors-myers-diff-single-token).

- Anchors are not content hashes. About 1,700 single-token words are shipped as an asset and handed out per file by a stateful manager, never reused within a file, and separated from the code by a `§` delimiter.
- After an edit, a reconciler runs the Myers diff to find the lines that changed and gives only those fresh anchors; a file-update hook does the same for the user's own edits.

## Correspondence

| | anchor | derivation | state |
|---|---|---|---|
| hashline | `line:hash` | content hash | none stated |
| Dirac | single-token word | pre-generated, assigned per file | manager and reconciler |
| exarch | `h` + 6 hex | hash of an adaptive window | none |

- **Corresponds.** All three emit only the replacement and an anchor, and reject an anchor the live file no longer supports.
- **Diverges from hashline.** exarch carries no line number: the context window is the disambiguator, grown only as far as a repeat demands, so a witness goes stale on a local change instead of on every insertion above it.
- **Diverges from Dirac.** Uniqueness comes from a pure function of file content, recomputed on the read side and the edit side, not from tracked state. There is no pool or reconciler to fall out of step with the file. The price is a wider anchor (`h` + 6 hex) and no stability across edits: changing a line shifts its neighbours' witnesses. exarch absorbs that inside a batch, which resolves every witness against one read.
- **Could borrow.** A shorter anchor for the common case, where a line is unique at the floor window, would cut input tokens; the cost is a second spelling that the model must not confuse with the first.

## See also

[[design/hash-addressed-editing|hash-addressed-editing]], [[design/grant|grant]].
