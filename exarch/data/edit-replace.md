`view-text PATH START END` shows the half-open line range `[START, END)` as a list of `[line, text]` records; `view-text-around PATH LINE PEEK` shows `LINE` and up to `PEEK` lines on either side. The text is verbatim — what you read is what an edit must match. A `grep-files` hit carries its file and line, so a search and the text around its hits fit in one turn:

    let hits = grep-files #'fn parse_'# src
    [total: !{length $hits}, around: !{map { |h| view-text-around $h[file] $h[line] $[3] } !{take $[5] $hits}}]

`edit-replace PATH FROM TO` is the file-editing affordance: it reads PATH, replaces the one literal occurrence of FROM with TO, and writes the result back — failing on 0 or >1 matches, same contract as `string-replace`.

    edit-replace #'src/lib.rs'# #'let m = f 41;'# #'let m = f 42;'#

FROM and TO are verbatim, but for line endings (in a file whose lines end in CRLF, write plain newlines): `\n` is a backslash and an `n`, not a newline. Write real newlines inside a raw string `#'…'#`, which may span lines, and copy indentation exactly as `view-text` shows it. FROM may span several lines, which is how you insert: anchor on a neighbouring line and repeat it in TO.

    edit-replace #'src/lib.rs'# #'    let m = f 42;'# #'    let m = f 42;
        let n = g m;'#

`edit-replace` never creates a file; `to-string BODY > path` writes a new one.

When a target can repeat, or the edit is to a structured value rather than plain text, compose the primitives `edit-replace` is built from — `from-string`, `string-replace`/`re-replace-all`, `to-string` — directly:

    let cfg = from-json < #'config.json'#
    to-json [...$cfg, token: !{string-replace #'old-token'# #'new-token'# $cfg[token]}] > #'config.json'#

To sweep a tree, `grep-files` locates hits and every match in each touched file is replaced at once with `re-replace-all` (Rust regex syntax):

    let files = nub !{map { |h| $h[file] } !{grep-files #'\[TODO\]'# .}}
    each { |f| to-string !{re-replace-all #'\[TODO\]'# #'[DONE]'# !{from-string < $f}} > $f } $files
