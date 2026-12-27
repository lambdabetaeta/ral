# A glob never passes over a path it spells

**Where a wildcard does not match its own spelling and the pattern up to it is a path that exists, `glob` fails: it never chooses the path's reading, and never leaves it out unsaid.**

## Why

- A pattern is a string built before `glob` sees it, so in `"$dir/*"` a folder `c[1]` is read as `c1`, and `rm` of the matches would delete the wrong files.
- The disk decides only whether there is an answer, never which: a glob that succeeds returns the pattern's matches. Were the path to win, one pattern would mean two things.
- It is a check, not a cure. An absent `c[1]` still reads as `c1`, and a name with `*` or `?` matches itself and perhaps others, so a folder held in a variable belongs in `within [dir: $dir] { … }`.

## Where

- `Glob::unmatched_path` (`core/src/path/tree/glob.rs`), asked by `builtin_glob` (`core/src/shell/builtins/fs.rs`), for which a dangling link exists and a path that the grant withholds does not.
- Pinned by `a_glob_never_passes_over_a_path_it_spells` and `a_path_the_pattern_spells_but_does_not_match_is_found`.

## See also

[[design/words|words]], [[design/builtins|builtins]], [[map/core/path|map: path]], SPEC §15.5
