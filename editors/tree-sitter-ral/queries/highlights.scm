; ── Keywords ─────────────────────────────────────────────────────────────────

"let"    @keyword
"return" @keyword.return

; if / elsif / else / case are syntactic forms
"if"    @keyword.control.conditional
"elsif" @keyword.control.conditional
"else"  @keyword.control.conditional
"case"  @keyword.control.conditional
(guard_stmt "guard" @keyword.control)

; ── Operators ────────────────────────────────────────────────────────────────

"|"   @operator   ; pipe
"?"   @operator   ; failure chain

"="   @operator   ; let binding

(redir_write)      @operator
(redir_stream)     @operator
(redir_append)     @operator
(redir_read)       @operator
(redir_fd)         @operator
(redir_herestring) @operator

"..."  @operator  ; spread

"^"    @operator  ; bypass sigil

; The sign that runs a block, not the block it runs.
"!{" @operator.force
(force_bang "!" @operator.force)

; Arithmetic operators
(arith_binary op: _ @operator)
(arith_negate "-" @operator)
"not" @keyword.operator

; ── Variables / dereferences ─────────────────────────────────────────────────

; $name — highlight the whole token
(deref)       @variable
(deref_paren) @variable

; Interpolation inside strings
(interp_deref)       @variable
(interp_deref_paren) @variable
(interp_deref_index) @variable

; ── Strings ──────────────────────────────────────────────────────────────────

(string_single)   @string
(string_double)   @string
(bumped_string_1) @string
(bumped_string_2) @string
(bumped_string_3) @string

(escape_sequence) @string.escape

; Interpolated segments inside double-quoted strings
(interp_arith) @embedded
(interp_force) @embedded

; ── Numbers ──────────────────────────────────────────────────────────────────

; A numeral is a number only in `$[…]` and as a written position. A query cannot
; say "anywhere inside, up to the next block", so a list, record or tag is
; followed one level down; deeper numerals stay plain.
(arith_expr [(integer) (float)] @number)
(interp_arith [(integer) (float)] @number)
(arith_binary [(integer) (float)] @number)
(arith_negate [(integer) (float)] @number)
(arith_group [(integer) (float)] @number)
(arith_expr (list_literal [(integer) (float)] @number))
(arith_expr (map_literal (map_entry value: [(integer) (float)] @number)))
(arith_expr (tag [(integer) (float)] @number))
(index [(integer) (float)] @number)
(fd_target) @number

; ── Booleans & unit ──────────────────────────────────────────────────────────

(boolean)      @boolean
(unit_literal) @constant.builtin

; ── Tags (variant constructors) ──────────────────────────────────────────────

(tag (tag_label) @constructor)

; A `case` arm is labelled by a bare tag, not by a `tag` value.
(case_arm tag: (tag_label) @constructor)
(case_rest_arm "_" @variable.builtin)

; ── Tilde ────────────────────────────────────────────────────────────────────

(tilde) @constant.builtin

; ── Bypass ───────────────────────────────────────────────────────────────────

; After `^` every plain word names a program.
(bypass "^" @operator)
(bypass [(identifier) (word) (boolean) (integer) (float)] @function.call)

; ── Patterns ─────────────────────────────────────────────────────────────────

(wildcard) @variable.builtin           ; _
(rest_pattern "..." @operator (identifier) @variable.parameter)

; `_pattern` is hidden, so a plain-identifier binder is a direct child.
; A `case` arm's binder is a `lambda_params` too, by alias.
(let_stmt (identifier) @variable.declaration)

(lambda_params (identifier) @variable.parameter)

; Destructuring binders: names bound by a `[a, b]` / `[host: h]` pattern,
; wherever that pattern occurs (`let`, a lambda parameter, or nested inside
; another pattern) — unscoped like `rest_pattern` and `wildcard` above.
(list_pattern (identifier) @variable.parameter)
(map_pattern_entry
  pattern: (identifier) @variable.parameter)

(map_pattern_entry
  key: (identifier) @property)

; ── Map entries ──────────────────────────────────────────────────────────────

(map_entry
  key: (identifier) @property)

(map_entry
  key: (string_single) @property)

; A written key reads a field.
(index (identifier) @property)

; ── Function calls ───────────────────────────────────────────────────────────

; The first name in an application is the head — a builtin, function or program.
(application
  . [(identifier) (word) (tilde)] @function.call)
(application
  . (bypass (word) @function.call))

; ── Control flow (control-operator keywords, plus library functions treated
;    as keywords for the eye) ─────────────────────────────────────────────────
;
; Overrides @function.call for control forms without dedicated grammar nodes
; and library functions styled as keywords for the eye.

(application
  . (identifier) @keyword.control
  (#match? @keyword.control
    "^(try|exits|within|grant|audit|spawn|gather|for|await|race|watch|detach|par|map|filter|fold|reduce|each|with-temp-dir|with-temp-file)$"))

; Sandbox / scoping builtins read as keywords for the eye
(application
  . (identifier) @keyword.import
  (#match? @keyword.import "^(use|source)$"))

; ── Comments ─────────────────────────────────────────────────────────────────

(comment) @comment

; ── Punctuation ──────────────────────────────────────────────────────────────

"{"  @punctuation.bracket
"}"  @punctuation.bracket
"["  @punctuation.bracket
"$[" @punctuation.bracket
"]"  @punctuation.bracket
"("  @punctuation.bracket
")"  @punctuation.bracket
","  @punctuation.delimiter
":"  @punctuation.delimiter
