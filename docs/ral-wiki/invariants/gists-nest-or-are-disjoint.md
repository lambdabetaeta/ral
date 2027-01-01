# Gists nest or are disjoint

**Any two gists' stretches are nested or disjoint, and a gist opens into 1 to 20 turns and gists.**

## Why

- Nesting makes "the gist over a turn" and "what a gist opens into" well defined, and lets the context show every turn exactly once: the shown gists and the turns under none.
- Twenty things are a page. Without a bound, one gist over a day's work would open into hundreds of turns.
- Depth has no bound. An agent that lets one gist grow adds a level each time, and a limit would leave it unable to shorten its context any further. Nothing may therefore recurse over the gists: a list decides how deep they lie.

## Where

- `Tree` (`exarch/src/record/context/tree.rs`) keeps turns by id and gists by stretch, the wider first, and holds neither inside the other. `Tree::put` refuses a stretch that cuts a gist, which it finds at the ends of the nodes under the stretch, or that opens into more than 20 things; `Tree::gisted` consumes the tree, for the writer and for replay alike, and names every fault.
- Tests: `random_runs_keep_the_laws`, `a_hundred_thousand_gists_lie_one_in_another`, `a_gist_grows_again_and_again`, `a_rewind_restores_words_that_were_never_shown` (`exarch/src/record/context/tree/tests.rs`).

## See also

[[design/context|context]], [[internals/context-fold|context-fold]], [[the-context-changes-only-at-a-fold]].
