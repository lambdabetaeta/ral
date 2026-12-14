# A handle is used only as far as it was judged

**A held filesystem handle reads only if its type records a verdict for reading and writes only if it records one for writing; the walk returns it unjudged, and a judged directory's children are unjudged again.**

## Why

The walk hands back possession, not permission; if possession carried permission, `walk(p)?.read()` would be a read nobody judged. The markers form a sealed chain, `Unjudged` (trace only), `Reading`, `Writing` (which reads), and the sandbox's `Installing` (stats, lists and descends, reads nothing). A directory's entries are not the object its verdict named, so each is judged on entry; only `Installing` keeps its authority down a tree, since the sandbox renders denied trees and has no judge to ask. A judged handle has no `Clone`.

## Where

- The markers and the traits `Authority`, `Vouched`, `Op`, stamped only inside `mod stamp` (`core/src/path/handle/object.rs`). `Verdict`'s field is private to `core/src/authority/policy/fs.rs`, so only `GrantStack::judge`, `ReadRegion::judge` and the banned `Ungoverned` mint one; `Installing` needs an `InstallToken` only `authority::sandbox` makes.
- Pinned at compile time by `an_unjudged_object_offers_its_trace_and_nothing_more`, `an_unjudged_directory_lists_nothing_and_states_nothing`, `a_read_judged_directory_descends_to_an_unjudged_one` and `an_installing_object_states_and_reads_nothing` (`core/src/path/handle/tests/markers.rs`).

## See also

[[internals/path-judgment|path-judgment]], [[decisions/261021_one-path|one-path]].
