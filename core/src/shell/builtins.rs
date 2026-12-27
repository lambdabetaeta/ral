//! Builtins: the commands implemented in Rust that run inside the shell process.
//!
//! Value builtin arity comes from the declared type rule. Argv builtins
//! ([`CORE_ARGV_BUILTINS`]) have type `[String] → Command`.

use crate::builtin::{BuiltinBody, BuiltinEntry};
use crate::shell::runtime::{Break, Mooring, Settled, Shell, Value};
use crate::typecheck::builtins::{ArgvAdmits, BuiltinDiagnostic, scheme};
use std::borrow::Cow;

pub(crate) mod ambient;
mod codecs;
mod collections;
pub(crate) mod concurrency;
pub(crate) mod fs;
pub mod help;
mod math;
mod misc;
pub use misc::builtin_surface;
mod predicates;
mod print;
mod shell;
pub mod strings;
pub mod util;

#[cfg(test)]
mod tests;

/// `CORE_BUILTINS_ARR`'s length, counted from the name literals.
macro_rules! count_builtins {
    ($($name:literal),+ $(,)?) => {
        [$($name),+].len()
    };
}

/// `entry.with_diagnostic(diag)` when a `diag` is given, `entry` unchanged
/// otherwise — the registry macro's optional `diagnostic:` field.
macro_rules! with_diagnostic_if_any {
    ($entry:expr) => {
        $entry
    };
    ($entry:expr, $diag:expr) => {
        $entry.with_diagnostic($diag)
    };
}

/// `call` must coerce to a function pointer. The first name carries the optional
/// `diagnostic:`; alias names expand in a separate repetition.
macro_rules! builtin_registry {
    (
        $(
            $(#[$meta:meta])*
            $variant:ident {
                names: [$name0:literal $(, $namerest:literal)* $(,)?],
                ty: $ty:expr,
                doc: $doc:literal,
                $(diagnostic: $diag:expr,)?
                call: $call:expr,
            }
        ),+ $(,)?
    ) => {
        // A module, so a variant name like `Range` cannot collide with a type in scope.
        mod __core_thunks {
            #[allow(unused_imports)]
            use super::*;
            $(
                $(#[$meta])*
                #[allow(non_snake_case)]
                pub(super) fn $variant(
                    args: &[Value],
                    mooring: &Mooring,
                    shell: &mut Shell,
                ) -> Settled<Value> {
                    let inner: fn(&[Value], &Mooring, &mut Shell) -> Settled<Value> = $call;
                    inner(args, mooring, shell)
                }
            )+
        }

        // `arity_cache` prevents temporary promotion.
        static CORE_BUILTINS_ARR: [BuiltinEntry; count_builtins!($($name0 $(, $namerest)*),+)] = [
            $(
                $(#[$meta])*
                with_diagnostic_if_any!(
                    BuiltinEntry::new(
                        Cow::Borrowed($name0),
                        $ty,
                        $doc,
                        BuiltinBody::Static(__core_thunks::$variant),
                    )
                    $(, $diag)?
                ),
                $(
                    BuiltinEntry::new(
                        Cow::Borrowed($namerest),
                        $ty,
                        $doc,
                        BuiltinBody::Static(__core_thunks::$variant),
                    ),
                )*
            )+
        ];

        /// Every host-implemented name the language ships with.
        ///
        /// Part of [`CORE_SETS`], which runtime and checker both read.
        pub static CORE_BUILTINS: &[BuiltinEntry] = &CORE_BUILTINS_ARR;
    };
}

builtin_registry! {
    Clear { names: ["clear"], ty: scheme::terminal_control,
        doc: "clear  — clear screen and scrollback (ESC[H ESC[2J ESC[3J). Shadows external `clear`; use `^clear` for the ncurses binary.",
        call: |args, _mooring, shell| misc::builtin_clear(args, shell), },
    Reset { names: ["reset"], ty: scheme::terminal_control,
        doc: "reset  — emit ESC c (RIS) to reset the terminal. Does not touch stty modes; use `^reset` for the full ncurses terminfo reset.",
        call: |args, _mooring, shell| misc::builtin_reset(args, shell), },
    SortIndices { names: ["sort-indices"], ty: scheme::sort_indices,
        doc: "sort-indices <list>  — the positions of the list's elements in stable ascending order (Int and Float compared exactly): `nth` them in turn to sort the list.",
        call: |args, _, _| collections::builtin_sort_indices(args), },
    Elem { names: ["elem"], ty: scheme::elem,
        doc: "elem <x> <list>  — whether x equals (`==`) an element of the list.",
        call: |args, _, _| collections::builtin_elem(args), },
    Range { names: ["range"], ty: scheme::range,
        doc: "range <start> <end>  — generate a list of integers from start (inclusive) to end (exclusive), at most 10 000 000 of them.",
        call: |args, _, shell| collections::builtin_range(args, shell), },
    Fail { names: ["fail"], ty: scheme::fail,
        doc: "fail [status: <Int>, message: <String>]  — raise a fresh failure of that status, 1 to 255. By custom 1 is a \"no\" and 2 is trouble. Use `raise $e` to raise a caught error record again.",
        diagnostic: BuiltinDiagnostic::StatedFailure,
        call: |args, _mooring, _shell| Err(misc::builtin_fail(args)), },
    Raise { names: ["raise"], ty: scheme::raise,
        doc: "raise <ErrorRecord>  — raise an error record as it stands: its frame, message, status and site.",
        diagnostic: BuiltinDiagnostic::StatedFailure,
        call: |args, _, _| Err(misc::builtin_raise(args)), },
    Length { names: ["length"], ty: scheme::length,
        doc: "length <list>  — the number of elements in a list. Count text with `length !{chars $s}`, a map with `length !{keys $m}`.",
        call: |args, _mooring, _shell| collections::builtin_length(args), },
    Nth { names: ["nth"], ty: scheme::nth,
        doc: "nth <i> <xs>  — read a list element at a computed Int position, counting from 0; a negative or out-of-bounds position is refused.",
        call: |args, _mooring, _shell| collections::builtin_nth(args), },
    Upper { names: ["upper"], ty: scheme::str_to_str,
        doc: "upper <s>  — convert a string to uppercase.",
        call: |args, _mooring, _shell| strings::builtin_upper(args), },
    Lower { names: ["lower"], ty: scheme::str_to_str,
        doc: "lower <s>  — convert a string to lowercase.",
        call: |args, _mooring, _shell| strings::builtin_lower(args), },
    Dedent { names: ["dedent"], ty: scheme::str_to_str,
        doc: "dedent <s>  — drop one blank framing line at each end, then the indentation all non-blank lines share.",
        call: |args, _mooring, _shell| strings::builtin_dedent(args), },
    Intercalate { names: ["intercalate"], ty: scheme::intercalate,
        doc: "intercalate <sep> <items>  — interpose sep between every pair of items, concatenated as one string.",
        call: |args, _mooring, _shell| strings::builtin_join(args), },
    Slice { names: ["slice"], ty: scheme::slice,
        doc: "slice <s> <start> <count>  — extract a substring by character offset.",
        call: |args, _mooring, _shell| strings::builtin_slice(args), },
    Split { names: ["re-split"], ty: scheme::re_split,
        doc: "re-split <pattern> <s>  — split a string by a regex pattern.",
        call: |args, _mooring, _shell| strings::builtin_split(args), },
    Match { names: ["re-match"], ty: scheme::re_match,
        doc: "re-match <pattern> <s>  — true if regex pattern matches anywhere in s.",
        call: |args, _mooring, _shell| strings::builtin_match(args), },
    FindMatch { names: ["re-find-match"], ty: scheme::re_find_match,
        doc: "re-find-match <pattern> <s>  — first regex match, or fail if none.",
        call: |args, _mooring, _shell| strings::builtin_find_match(args), },
    FindMatches { names: ["re-find-matches"], ty: scheme::re_split,
        doc: "re-find-matches <pattern> <s>  — all non-overlapping regex matches as a list.",
        call: |args, _mooring, _shell| strings::builtin_find_matches(args), },
    Replace { names: ["re-replace"], ty: scheme::replace_3,
        doc: "re-replace <pattern> <repl> <s>  — replace the unique regex match of <pattern> in <s>; error on 0 or >1 matches. $1 etc. backreferences. `re-replace-all` is the one that replaces every match.",
        call: |args, _mooring, _shell| strings::builtin_replace(args), },
    ReplaceAll { names: ["re-replace-all"], ty: scheme::replace_3,
        doc: "re-replace-all <pattern> <repl> <s>  — replace every regex match.",
        call: |args, _mooring, _shell| strings::builtin_replace_all(args), },
    ReQuote { names: ["re-quote"], ty: scheme::str_to_str,
        doc: "re-quote <s>  — the regex for the text <s> itself, to splice into a pattern, `(?x)` included; inside a `[…]` class it stands for the characters of <s>.",
        call: |args, _mooring, _shell| strings::builtin_re_quote(args), },
    StrReplace { names: ["string-replace"], ty: scheme::replace_3,
        doc: "string-replace <from> <to> <s>  — replace the unique literal occurrence of <from> in <s> with <to>; error on 0 or >1 matches. No regex.",
        call: |args, _mooring, _shell| strings::builtin_string_replace(args), },
    RalQuote { names: ["ral-quote"], ty: scheme::str_to_str,
        doc: "ral-quote <s>  — ral source that reads back as <s>, one word: bare where it can be, else '…', else #'…'#. It is a word for an argument, not for `$[…]`, where 007 is a number.",
        call: |args, _mooring, _shell| strings::builtin_ral_quote(args), },
    PosixQuote { names: ["posix-quote"], ty: scheme::str_to_str,
        doc: "posix-quote <s>  — quote a string as one POSIX shell word, which posix-split reads back. For sh, not for ral: ral source is ral-quote's.",
        call: |args, _mooring, _shell| strings::builtin_posix_quote(args), },
    Lines { names: ["lines"], ty: scheme::str_to_strs,
        doc: "lines <s>  — split a string into lines as from-lines splits the channel: a line ends at `\\n` or `\\r\\n`, the last need not end, and a lone `\\r` is text.",
        call: |args, _mooring, _shell| strings::builtin_lines(args), },
    Chars { names: ["chars"], ty: scheme::str_to_strs,
        doc: "chars <s>  — the Unicode scalar values of s, in order, each a one-character string: what `slice` counts, so `length !{chars $s}` is the length of s.",
        call: |args, _mooring, _shell| strings::builtin_chars(args), },
    PosixSplit { names: ["posix-split"], ty: scheme::str_to_strs,
        doc: "posix-split <s>  — split a string into words by POSIX shell quoting, as sh would; the inverse of posix-quote.",
        call: |args, _mooring, _shell| strings::builtin_posix_split(args), },
    Keys { names: ["keys"], ty: scheme::keys,
        doc: "keys <map>  — list of map keys.",
        call: |args, _mooring, _shell| predicates::builtin_keys(args), },
    Has { names: ["has"], ty: scheme::has,
        doc: "has <map> <key>  — true if map contains key.",
        call: |args, _mooring, _shell| predicates::builtin_has(args), },
    ResolvePath { names: ["resolve-path"], ty: scheme::str_to_str,
        doc: "resolve-path <path>  — resolve to an absolute path.",
        call: |args, _mooring, shell| fs::builtin_resolve_path(args, shell), },
    AbsolutePath { names: ["absolute-path"], ty: scheme::str_to_str,
        doc: "absolute-path <path>  — absolute form of a path, computed lexically: anchors to the current working directory (honouring `within [dir: …]`), folds `.`/`..`. Never touches the filesystem: symlinks stay as written and the path need not exist. Lexical counterpart of resolve-path.",
        call: |args, _mooring, shell| fs::builtin_absolute_path(args, shell), },
    AbbreviateHome { names: ["abbreviate-home"], ty: scheme::str_to_str,
        doc: "abbreviate-home <path>  — fold a leading home directory to ~, for display.",
        call: |args, _mooring, shell| fs::builtin_abbreviate_home(args, shell), },
    Glob { names: ["glob"], ty: scheme::glob,
        doc: "glob <pattern>  — list paths matching a glob. The names before the first wildcard are a path, opened as any path is; past it `?`, `*`, `[…]`, `[!…]`, `{a,b}` match within one name, a literal name matches itself exactly, and `**` matches zero or more names without passing beneath a symlink. A name the pattern follows with `/` must be a directory: `*/` matches directories alone, and `src/**` matches `src` only where it is one. Patterns relative to the current working directory return matches relative to it (`.` for itself); absolute patterns (a written `~/…` is one) return absolute matches. A wildcard does not match a hidden name (a leading `.`, or on Windows the hidden attribute) unless the name in the pattern begins with the dot, as `.e*` and `{.env,x}` do; `glob-all` matches them all. A path before the first wildcard that is denied or cannot be read is an error; one that is absent matches nothing. A matching name that is not valid UTF-8 is an error, and so is a pattern that spells a path that exists but does not match it (`c[1]/*` beside a folder `c[1]`): glob inside a folder held in a variable with `within [dir: $dir] { … }`.",
        call: |args, _mooring, shell| fs::builtin_glob(args, shell), },
    GlobAll { names: ["glob-all"], ty: scheme::glob,
        doc: "glob-all <pattern>  — `glob`, whose wildcards match every name, hidden ones too, and whose `**` enters hidden folders. Everything under a folder is `within [dir: $root] { glob-all '**/*' }`.",
        call: |args, _mooring, shell| fs::builtin_glob_all(args, shell), },
    Exit { names: ["exit", "quit"], ty: scheme::exit,
        doc: "exit [status]  — exit the shell; without a status, 0.",
        call: |args, _mooring, shell| misc::builtin_exit(args, shell), },
    Warn { names: ["warn"], ty: scheme::string_to_unit,
        doc: "warn <message>  — write one diagnostic line to standard error: the message, then a newline. This is how a script says something to the human without putting it on the byte channel a caller might be binding; `2> f` files it, and a capture keeps it apart from the value. ral has no `1>&2`; diagnostics are this builtin, not fd plumbing.",
        call: |args, _mooring, shell| misc::builtin_warn(args, shell), },
    FoldLines { names: ["fold-lines"], ty: scheme::fold_lines,
        doc: "fold-lines <fn> <init>  — fold over stdin lines, split as from-lines splits them, in bounded memory. fn takes the accumulator and a line and returns the next accumulator.",
        call: |args, mooring, shell| collections::builtin_fold_lines(args, mooring, shell), },
    FromBytes { names: ["from-bytes"], ty: scheme::from_bytes,
        doc: "from-bytes  — read raw bytes from the channel (stdin / `< file` / pipe) as Bytes.",
        diagnostic: BuiltinDiagnostic::Decoder,
        call: |args, _mooring, shell| codecs::builtin_from_bytes(args, shell), },
    FromString { names: ["from-string"], ty: scheme::from_string,
        doc: "from-string  — decode UTF-8 bytes from the channel to a String.",
        diagnostic: BuiltinDiagnostic::Decoder,
        call: |args, _mooring, shell| codecs::builtin_from_string(args, shell), },
    FromLine { names: ["from-line"], ty: scheme::from_string,
        doc: "from-line  — decode UTF-8 bytes from the channel, stripping one trailing `\\n` or `\\r\\n` (inverse of to-line).",
        diagnostic: BuiltinDiagnostic::Decoder,
        call: |args, _mooring, shell| codecs::builtin_from_line(args, shell), },
    FromLines { names: ["from-lines"], ty: scheme::from_lines,
        doc: "from-lines  — decode the channel to a list of UTF-8 lines: a line ends at `\\n` or `\\r\\n`, the last need not end, and a lone `\\r` is text.",
        diagnostic: BuiltinDiagnostic::Decoder,
        call: |args, _mooring, shell| codecs::builtin_from_lines(args, shell), },
    BytesToString { names: ["bytes-to-string"], ty: scheme::bytes_to_string,
        doc: "bytes-to-string <bytes>  — decode `Bytes`, such as a `poll` result's `stdout`, into a String. Usage: `bytes-to-string $s[stdout]`.",
        call: |args, _mooring, _shell| codecs::builtin_bytes_to_string(args), },
    ToBytes { names: ["to-bytes"], ty: scheme::to_bytes,
        doc: "to-bytes <bytes>  — pass a Bytes value through to the byte channel; the inverse of from-bytes.",
        call: |args, _mooring, shell| codecs::builtin_to_bytes(args, shell), },
    IntsToBytes { names: ["ints-to-bytes"], ty: scheme::ints_to_bytes,
        doc: "ints-to-bytes <ints>  — write a list of Ints, each 0 through 255, to the byte channel as those bytes. ral has no byte literal, so this is how bytes are written by number: `ints-to-bytes $[[104, 105]] | from-bytes` is the Bytes value \"hi\".",
        call: |args, _mooring, shell| codecs::builtin_ints_to_bytes(args, shell), },
    ToString { names: ["to-string"], ty: scheme::to_any_bytes,
        doc: "to-string <value>  — encode a value's String form to the byte channel.",
        call: |args, _mooring, shell| codecs::builtin_to_string(args, shell), },
    ToLine { names: ["to-line"], ty: scheme::to_line,
        doc: "to-line <value>  — encode value with a trailing newline (inverse of from-line).",
        call: |args, _mooring, shell| codecs::builtin_to_line(args, shell), },
    ToLines { names: ["to-lines"], ty: scheme::to_lines,
        doc: "to-lines <list>  — write each element followed by `\\n` to the byte channel; from-lines reads back any list whose elements hold no `\\n` and do not end in `\\r`.",
        call: |args, _mooring, shell| codecs::builtin_to_lines(args, shell), },
    ToJson { names: ["to-json"], ty: scheme::to_any_bytes,
        doc: "to-json <value>  — write a value to the byte channel as compact JSON, then `\\n`.",
        call: |args, _mooring, shell| codecs::builtin_to_json(args, shell), },
    ToJsonl { names: ["to-jsonl"], ty: scheme::to_lines,
        doc: "to-jsonl <list>  — write each element to the byte channel as compact JSON, one per line.",
        call: |args, _mooring, shell| codecs::builtin_to_jsonl(args, shell), },
    ToCsv { names: ["to-csv"], ty: scheme::to_csv,
        doc: "to-csv <columns> <rows>  — write CSV to the byte channel: the column names as the header, then those keys of each record or map, in that order; other keys are not written. Cells are text, numbers or booleans, rendered as `str` renders them; a row that lacks a column, a repeated column and rows with no columns are refused.",
        call: |args, _mooring, shell| codecs::builtin_to_csv(args, shell), },
    Ask { names: ["ask"], ty: scheme::ask,
        doc: "ask <prompt>  — prompt at the terminal and return the line typed there after it; stdin is left alone.",
        call: |args, mooring, shell| misc::builtin_ask(args, mooring, shell), },
    Cwd { names: ["cwd"], ty: scheme::pure_string,
        doc: "cwd  — the shell's working directory, absolute.",
        call: |_args, _mooring, shell| ambient::cwd(shell), },
    Args { names: ["args"], ty: scheme::pure_strs,
        doc: "args  — the program's arguments as [String]: those after the script path or the -c source. Empty in the REPL.",
        call: |_args, _mooring, shell| Ok(ambient::args(shell)), },
    User { names: ["user"], ty: scheme::pure_string,
        doc: "user  — the current user: USER, or USERNAME where appropriate, from the effective environment.",
        call: |_args, _mooring, shell| ambient::user(shell).map_err(Break::from), },
    Home { names: ["home"], ty: scheme::pure_string,
        doc: "home  — the current user's home directory, the one `~` abbreviates: HOME, or USERPROFILE where appropriate, from the effective environment.",
        call: |_args, _mooring, shell| ambient::home(shell).map_err(Break::from), },
    Nproc { names: ["nproc"], ty: scheme::pure_int,
        doc: "nproc  — available processor parallelism as an Int, never less than 1.",
        call: |_args, _mooring, _shell| Ok(ambient::nproc()), },
    Chdir { names: ["cd"], ty: scheme::chdir,
        doc: "cd <path>  — change the shell working directory; gated by shell.chdir capability. `cd ~` goes home.",
        call: |args, _mooring, shell| shell::builtin_chdir(args, shell), },
    Exists { names: ["exists"], ty: scheme::path_bool,
        doc: "exists <path>  — true if path exists (any type); resolves against the within-scoped cwd.",
        call: |args, _mooring, shell| fs::builtin_exists(args, shell), },
    IsFile { names: ["is-file"], ty: scheme::path_bool,
        doc: "is-file <path>  — true if path is a regular file (follows symlinks).",
        call: |args, _mooring, shell| fs::builtin_is_file(args, shell), },
    IsDir { names: ["is-dir"], ty: scheme::path_bool,
        doc: "is-dir <path>  — true if path is a directory (follows symlinks).",
        call: |args, _mooring, shell| fs::builtin_is_dir(args, shell), },
    IsLink { names: ["is-link"], ty: scheme::path_bool,
        doc: "is-link <path>  — true if path is a symbolic link.",
        call: |args, _mooring, shell| fs::builtin_is_link(args, shell), },
    ListDir { names: ["list-dir"], ty: scheme::list_dir,
        doc: "list-dir <path>  — list directory contents as [{name, type, size, mtime}]; mtime is Float seconds since the epoch.",
        call: |args, _mooring, shell| fs::builtin_list_dir(args, shell), },
    FileInfo { names: ["file-info"], ty: scheme::file_info,
        doc: "file-info <path>  — {name, type, size, mtime, atime, btime, readonly, target}; uses lstat (no symlink follow); the times are Float seconds since the epoch, 0.0 when unavailable.",
        call: |args, _mooring, shell| fs::builtin_file_info(args, shell), },
    TempDir { names: ["temp-dir"], ty: scheme::temp_path,
        doc: "temp-dir  — create a temporary directory whose path is yours to remove, only if `rm` could remove it; prefer `with-temp-dir`.",
        call: |args, mooring, shell| fs::builtin_temp_dir(args, mooring, shell), },
    TempFile { names: ["temp-file"], ty: scheme::temp_path,
        doc: "temp-file  — create a temporary file whose path is yours to remove, only if `rm` could remove it; prefer `with-temp-file`.",
        call: |args, mooring, shell| fs::builtin_temp_file(args, mooring, shell), },
    ToInt { names: ["int"], ty: scheme::int_parse,
        doc: "int <val>  — parse a value as an integer.",
        call: |args, _mooring, _shell| strings::builtin_to_int(args), },
    ToFloat { names: ["float"], ty: scheme::float_parse,
        doc: "float <val>  — parse a value as a float.",
        call: |args, _mooring, _shell| strings::builtin_to_float(args), },
    Round { names: ["round"], ty: scheme::round,
        doc: "round <x> <places>  — round a Float to <places> decimal places, halves away from zero; always returns a Float (`round $[3.7] $[0]` is 4.0). Use int for a whole number.",
        call: |args, _mooring, _shell| math::builtin_round(args), },
    Floor { names: ["floor"], ty: scheme::float_to_int,
        doc: "floor <x>  — the greatest Int not exceeding a Float.",
        call: |args, _mooring, _shell| math::builtin_floor(args), },
    Str { names: ["str"], ty: scheme::str_parse,
        doc: "str <val>  — convert a value to its string representation.",
        call: |args, _mooring, _shell| Ok(strings::builtin_to_string(args)), },
    Await { names: ["await"], ty: scheme::await_op,
        doc: "await <handle>  — wait for a concurrent block, claim its result, and behave as if it had run here: its stdout and stderr are written to yours, its value is returned, and a failure, an exit or a stop is raised as it was. A worker keeps the first 16 MiB of each stream; where a longer one goes to a file or a pipe, `await` fails instead of returning the value. A result is claimed once: a handle already awaited, raced or cancelled fails.",
        call: |args, _mooring, shell| concurrency::builtin_await(args, shell), },
    IsDone { names: ["is-done"], ty: scheme::is_done,
        doc: "is-done <handle>  — true once a worker's execution has ended (`ready or `consumed), false while it is `running or `stopping. Claims nothing and copies no buffers.",
        call: |args, _mooring, _shell| concurrency::builtin_is_done(args), },
    Poll { names: ["poll"], ty: scheme::poll,
        doc: "poll <handle>  — sample a concurrent block without waiting or writing: `running [stdout, stdout-total, stderr, stderr-total, elapsed], `stopping [elapsed], `ready [stdout, stdout-total, stderr, stderr-total, elapsed, outcome: `ok value | `err error | `exited status | `stopped cause], or `consumed [elapsed]. The streams are Bytes, of which a worker keeps the first 16 MiB; the totals count all that it wrote; a watched worker has neither. Claims nothing and raises no ending: how the block ended is data in `outcome, and only what awaits it (`await`, `race`, a gather's join) raises it. Only a panic of ral itself resumes.",
        call: |args, _mooring, shell| concurrency::builtin_poll(args, shell), },
    Race { names: ["race"], ty: scheme::race,
        doc: "race <handles>  — wait for the first of several concurrent blocks to finish, then claim it and behave as `await` on it; the rest are claimed, cancelled and drained before `race` returns. A handle another caller claimed is skipped; if every handle is claimed, `race` fails.",
        call: |args, mooring, shell| concurrency::builtin_race(args, mooring, shell), },
    FirstSettled { names: ["first-settled"], ty: scheme::first_settled,
        doc: "first-settled <handles>  — the index of the first of several concurrent blocks to reach `ready, without claiming it: a pure observation like `poll`, so `await` of the one it names still works. Cancel-aware. A `stopping or `consumed handle is skipped; if no handle is `running or `ready, or the list is empty, it fails.",
        call: |args, _mooring, shell| concurrency::builtin_first_settled(args, shell), },
    Cancel { names: ["cancel"], ty: scheme::cancel_op,
        doc: "cancel <handle>  — claim a concurrent block and cancel it; nothing if its result was already claimed.",
        call: |args, _mooring, _shell| concurrency::builtin_cancel(args), },
    Workers { names: ["workers"], ty: scheme::workers_op,
        doc: "workers  — every non-consumed worker this session registered, as one record each: `id`, `title`, `owner` (`session, `worker id, or `gather for one a `gather` owns), `state` (`running, `stopping, or `ready with how it ended), `started` (unix seconds), `elapsed` (seconds, so far or in total), `settled` (`some unix seconds, or `none). Pure observation.",
        call: |_args, _mooring, shell| Ok(concurrency::builtin_workers(shell)), },

    Help { names: ["help"], ty: scheme::help,
        doc: "help  — print an overview of language syntax, builtins, prelude, and library; see also `explain`.",
        call: |args, _mooring, shell| help::builtin_help(args, shell), },
    Explain { names: ["explain"], ty: scheme::explain,
        doc: "explain <name>  — print what one language form or command is, followed by its type when applicable, its source, and what it shadows. Unlike `which`, which only searches PATH and so cannot see anything ral provides, this describes the entry that actually applies.",
        call: |args, _mooring, shell| help::builtin_explain(args, shell), },
    AnsiOk { names: ["_ansi-ok"], ty: scheme::pure_bool,
        doc: "_ansi-ok  — true if stdout, here and now, is ral's own and that takes ANSI colour: false within a redirect, pipe or capture, under NO_COLOR, and off a terminal unless RAL_INTERACTIVE_MODE=full.",
        call: |_args, _mooring, shell| Ok(Value::bool(shell.io.stdout.takes_color())), },
}

static CORE_ARGV_ROWS: [BuiltinEntry; 1] = [BuiltinEntry::argv(
    Cow::Borrowed("echo"),
    ArgvAdmits::Printable,
    "echo <args...>  — write one line: every argument in its text form (what `str` gives, so a list or a map prints as it looks), joined by single spaces, with a trailing newline. `echo` is an argv builtin and has no `$echo` value. A handler for `echo` intercepts it; `^echo` runs the external program.",
    BuiltinBody::Static(codecs::builtin_echo),
)];
pub(crate) static CORE_ARGV_BUILTINS: &[BuiltinEntry] = &CORE_ARGV_ROWS;

/// Installed by [`boot_runtime`](crate::shell::boot::boot_runtime) in a guest alone.
#[cfg(seccomp)]
static GUEST_ARGV_ROWS: [BuiltinEntry; 2] = [
    BuiltinEntry::argv(
        Cow::Borrowed("apt"),
        ArgvAdmits::Words,
        "apt <args...>  — `apt install NAME…` installs Ubuntu packages, for as long as this machine lasts; `apt update` has nothing to do; anything else goes to the program. `^apt` is the program itself, which cannot install.",
        BuiltinBody::Static(|args, mooring, shell| {
            crate::shell::exec::apt("apt", args, mooring, shell)
        }),
    ),
    BuiltinEntry::argv(
        Cow::Borrowed("apt-get"),
        ArgvAdmits::Words,
        "apt-get <args...>  — as `apt` does it: `install NAME…` installs, `update` has nothing to do, anything else goes to the program, which is `^apt-get`.",
        BuiltinBody::Static(|args, mooring, shell| {
            crate::shell::exec::apt("apt-get", args, mooring, shell)
        }),
    ),
];
#[cfg(seccomp)]
pub(crate) static GUEST_ARGV_BUILTINS: &[BuiltinEntry] = &GUEST_ARGV_ROWS;

/// Boundary builtins admit incoming values against the [`Site`](crate::ty::Site)
/// solved by the checker at each call.
static BOUNDARY_BUILTINS_ARR: [BuiltinEntry; 5] = [
    BuiltinEntry::boundary(
        Cow::Borrowed("from-json"),
        scheme::from_json,
        "from-json  — decode JSON bytes from the channel to a value, checked against how the script uses it.",
        codecs::builtin_from_json,
    )
    .with_diagnostic(BuiltinDiagnostic::Decoder),
    BuiltinEntry::boundary(
        Cow::Borrowed("from-jsonl"),
        scheme::from_jsonl,
        "from-jsonl  — decode JSON Lines from the channel to a list of values, one per line split as from-lines splits them; a blank line holds none. Checked against how the script uses the values.",
        codecs::builtin_from_jsonl,
    )
    .with_diagnostic(BuiltinDiagnostic::Decoder),
    BuiltinEntry::boundary(
        Cow::Borrowed("from-json-at"),
        scheme::from_json_at,
        "from-json-at <tokens>  — decode JSON bytes from the channel and read the value at a path, given as a list of RFC 6901 reference tokens: an object member by exact key, an array element by decimal index. `from-json-at [items, 3, size]` reads `/items/3/size`. Checked against how the script uses the value.",
        codecs::builtin_from_json_at,
    )
    .with_diagnostic(BuiltinDiagnostic::Decoder),
    BuiltinEntry::boundary(
        Cow::Borrowed("from-csv"),
        scheme::from_csv,
        "from-csv  — decode channel CSV into the record [columns: …, rows: …]: the header's names in the file's order, and the rows, with text cells, checked as records or maps according to their use; duplicate headers, ragged rows and cells used as non-text are refused at the decode.",
        codecs::builtin_from_csv,
    )
    .with_diagnostic(BuiltinDiagnostic::Decoder),
    BuiltinEntry::boundary(
        Cow::Borrowed("env"),
        scheme::from_json,
        "env  — read the host environment under the `within [env: …]` overlay as a record or map checked against its use at each call; PWD and OLDPWD are absent, and `cwd` reads the working directory.",
        ambient::builtin_env,
    ),
];
pub static BOUNDARY_BUILTINS: &[BuiltinEntry] = &BOUNDARY_BUILTINS_ARR;

/// Builtin sets for runtime installation and checking. A
/// [`Builtins`](crate::Builtins) lists these before host-specific sets.
pub(crate) static CORE_SETS: [&[BuiltinEntry]; 3] =
    [CORE_BUILTINS, BOUNDARY_BUILTINS, CORE_ARGV_BUILTINS];

/// `watch` — spawn a worker and stream `` `watch [label, line] `` events to
/// the session's deferred sink. Without a sink, output lines are dropped.
/// An unbound `watch` dispatches as an external command and rejects thunks.
static WATCH_BUILTIN_ARR: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("watch"),
    scheme::watch,
    "watch <label> <thunk>  — spawn a concurrent block whose output lines surface live to the host, each labelled with the given label.",
    BuiltinBody::Static(concurrency::builtin_watch),
)];
pub static WATCH_BUILTIN: &[BuiltinEntry] = &WATCH_BUILTIN_ARR;

/// `surface` — forward a tagged variant event if a sink is installed.
/// Always returns `Unit`.
static SURFACE_BUILTIN_ARR: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("surface"),
    scheme::surface_op,
    "surface <event>  — forward a tagged variant event to the host's structured-event sink; the identity when no host is installed.",
    BuiltinBody::Static(misc::builtin_surface),
)];
pub static SURFACE_BUILTIN: &[BuiltinEntry] = &SURFACE_BUILTIN_ARR;

/// `detach` — a host-installed Unix builtin. The live grant must permit
/// detachment. Returns a receipt, not a handle; the double-forked process
/// survives session teardown and is reparented to init.
#[cfg(unix)]
static DETACH_BUILTIN_ARR: [BuiltinEntry; 1] = [BuiltinEntry::new(
    Cow::Borrowed("detach"),
    scheme::detach,
    "detach <desc> <program> <args>  — start <program> with the argument list <args> as a process that keeps running after this session is over, as in `detach 'docs server' python3 [-m, http.server, 8000]`, and return its receipt [pid: Int, desc: String]. The receipt is data, not a handle: await, poll, race and cancel do not apply, and nothing in ral can stop the process once it is born. It is also mute. Its stdin, stdout and stderr are all /dev/null, and its exit status is unrecoverable, since init reaps it and nothing here can ever wait for it: if it dies at startup (port already in use, bad flag, a missing import) nothing observes that, and a returned pid says only that the program was exec'd, never that it is alive or that it worked. The one way to learn whether it is running is to probe whatever it serves: connect to the port, fetch the URL, read the file it writes. Give it its own logging if you want a record of what it did. The pid is the name it had at birth, not a capability over it; pids are recycled, so that number may later name something else entirely. <program> is looked up like `^program`, bypassing bindings, handlers and argv builtins. Only cwd and env cross into it, from the enclosing `within`; bindings and the audit tree do not. `detach` is an ordinary function: to stub it, bind the name, `let detach = { |desc program args| return [pid: $[0], desc: $desc] }`. A grant you birth it inside confines it for the rest of its life: it keeps the limits on files, programs and the network in force at that moment, and nothing later can widen them, since nothing later can name it. Each grant's children live in their own process namespace, so a later grant cannot `ps` or `kill` a survivor an earlier one detached; control from inside a later grant must use whatever the survivor serves. A grant may also withhold the verb outright by denying `` `detach ``, or leaving it out of an `allow: [shell: …]`, in which case the call is refused and no process is born. <desc> is required, single-line and non-empty: once this session is gone it is all that says what the pid was for.",
    BuiltinBody::Static(concurrency::builtin_detach),
)];
#[cfg(unix)]
pub static DETACH_BUILTIN: &[BuiltinEntry] = &DETACH_BUILTIN_ARR;
