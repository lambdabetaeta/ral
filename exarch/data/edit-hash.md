`view-hash PATH START END` shows the half-open line range `[START, END)`. The result is a list of `[line, hash, text]` records, where `<hash>` is a freshness witness for that line: it depends on the neighbouring lines, or, inside a long passage that the file repeats, on the whole file. Bind and collect in some record to read multiple locations at once:

    let tui-start  = view-hash #'src/tui.rs'# $[100] $[150]
    let tui-end    = view-hash #'src/tui.rs'# $[300] $[350]
    [ #'src/tui.rs-100-150'# : $tui-start, #'src/tui.rs-300-350'# : $tui-end ]

`view-hash-around PATH LINE PEEK` shows `LINE` and up to `PEEK` lines on either side, in the same records. A `grep-files` hit carries its file and line, so a search and the witnesses around its hits fit in one turn:

    let hits = grep-files #'fn parse_'# src
    [total: !{length $hits}, around: !{map { |h| view-hash-around $h[file] $h[line] $[3] } !{take $[5] $hits}}]

`edit-hash PATH EDITS` applies a batch of `EDITS`, a list of records `[hash: HASH, line: NEWTEXT]`. Each edit replaces ONLY the line identified by `HASH` verbatim with `NEWTEXT`. It is atomic: every hash is resolved against lines before editing; and a batch either applies whole or fails whole. Use raw strings `#'…'#` for `NEWTEXT` without any escapes.

There are three ways to use `edit-hash`. To delete a line pass the empty string `#''#` as `NEWTEXT`. To replace a line pass a new line as `NEWTEXT`; the newline will be preserved. To replace a line with multiple
new lines put several newline characters (not escapes) in `NEWTEXT`. The
replacement must already have the exact indentation needed at the insertion point; write it directly with a raw string at the target indentation, or use `!{indent $[8] !{dedent #'...'#}}` to author at natural indentation then shift. Example:

    edit-hash #'src/lib.rs'# [
      [hash: 1b2c3d, line: #'        let m = f {
            let scaled = n * 2;
            g 42
        }'#],
      [hash: 4e5f60, line: #'    let m = 0'#],         # replace a line, keeping the newline at the end
      [hash: 7a8b9c, line: #''#],                      # delete a line
    ]
    edit-hash #'src/pointer.rs'# [[hash: 3af4d2, line: #''#]]   # you can edit multiple files in the same ral script

Edits with newlines DO NOT replace the lines that follow; you MUST mention the hash of every line you wish to change.

`view-text`/`view-text-around` show the same ranges without the witness column; read with `view-hash` when an `edit-hash` is to follow, since only it hands you the handle.
