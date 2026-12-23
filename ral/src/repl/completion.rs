//! Frontend-neutral tab/menu completion.
//!
//! The completion *engine*, owned by no frontend: it classifies the token
//! under the cursor (a `$`-variable, a command-position name, or a path),
//! asks the engine for what that position offers, and matches.  Only the
//! `PATH` enumeration is kept between requests, in a [`PathScan`].
//!
//! A request gathers one pool of names and [`matching`] runs once over it:
//! names extending the typed text, alphabetically, else fuzzy matches.

use ral_core::carrier::Transport;
use ral_core::path::CwdPath;
use ral_core::path::complete::{PartialPath, TildeReading, spell_entry};
use ral_core::protocol::probe::PathEntry;
use ral_core::shell::runtime::{Candidate, CommandAt};
use ral_core::source::{Span as ByteSpan, Spanned};
use ral_core::syntax::lexer::{Lexeme, StringPart, Token, lex_open};
use ral_core::syntax::{is_bare_word, quote_word};
use ral_core::text::{byte_to_char, char_to_byte, rank};
use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::site::{Silent, site};

// ── Commands ─────────────────────────────────────────────────────────────────

/// How long an enumeration of `PATH` is trusted: `cargo install foo` then
/// `foo<Tab>` has to work, and each entry of the walk is judged.
const SCAN_TTL: Duration = Duration::from_mins(1);

/// The executables on `PATH`, kept from the last Tab that asked.  A stale scan
/// misinforms a menu and never a spawn, which looks its command up afresh.
#[derive(Default)]
pub(super) struct PathScan(RefCell<Option<Scanned>>);

struct Scanned {
    /// The search list, and the cwd its relative entries are read from.
    key: (String, PathBuf),
    names: Rc<[String]>,
    taken: Instant,
}

impl PathScan {
    fn names(&self, engine: &dyn Transport, now: Instant) -> Rc<[String]> {
        let key = (
            engine.env_var("PATH").ok().flatten().unwrap_or_default(),
            engine.cwd().ok().flatten().unwrap_or_default(),
        );
        let mut scan = self.0.borrow_mut();
        if let Some(scan) = scan
            .as_ref()
            .filter(|scan| scan.key == key && now.duration_since(scan.taken) < SCAN_TTL)
        {
            return scan.names.clone();
        }
        let cwd = CwdPath::new(key.1.clone()).ok();
        let names: Rc<[String]> = ral_core::path::path_dirs(&key.0, cwd.as_ref())
            .into_iter()
            .flat_map(|dir| entries(engine, &dir))
            // A name that is no bare word heads no command.
            .filter(|e| e.exec && is_bare_word(&e.name))
            .map(|e| e.name)
            .collect();
        *scan = Some(Scanned {
            key,
            names: names.clone(),
            taken: now,
        });
        names
    }
}

/// The names not hidden behind a leading `_`.
fn public(names: Vec<String>) -> impl Iterator<Item = String> {
    names.into_iter().filter(|name| !name.starts_with('_'))
}

/// Every name offerable at command position, once each.
fn command_names(engine: &dyn Transport, scan: &PathScan) -> Vec<String> {
    let (bindings, handlers) = engine
        .completion_names()
        .map_or_else(|_| Default::default(), |n| (n.bindings, n.handlers));
    let builtins = engine.builtin_names().unwrap_or_default();
    let mut names: Vec<String> = [bindings, handlers, builtins]
        .into_iter()
        .flat_map(public)
        .chain(scan.names(engine, Instant::now()).iter().cloned())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// `dir`'s entries in the engine's filesystem; none, if it will not say or
/// `dir` has no UTF-8 spelling to ask in.
fn entries(engine: &dyn Transport, dir: &Path) -> Vec<PathEntry> {
    ral_core::path::utf8(dir)
        .ok()
        .and_then(|dir| engine.path_entries(dir).ok())
        .unwrap_or_default()
}

// ── The entry point ──────────────────────────────────────────────────────────

/// Complete the atom under the cursor at byte offset `pos` in `line`: the byte
/// offset the replacement starts at, and the matching candidates.
///
/// The atom is the last lexeme of `line[..pos]` touching `pos`, within the
/// `$[…]` and `"…"` open there; it is at command position when what precedes it
/// is nothing or a separator.  A path candidate replaces the whole atom, so it
/// is one atom again — words that touch do not parse.
pub(super) fn complete(
    line: &str,
    pos: usize,
    engine: &dyn Transport,
    scan: &PathScan,
) -> (usize, Vec<Candidate>) {
    let nothing = (pos, vec![]);
    let Some((tokens, _)) = lex_open(&line[..pos]) else {
        return nothing;
    };
    let seen = &tokens[..tokens.len() - 1]; // Exclude EOF.
    let (atom, before) =
        innermost(seen, pos).map_or((None, seen), |(atom, before)| (Some(atom), before));
    let at_command = before.last().is_none_or(|l| separates(&l.token));
    let home = home();
    // Only a bare `~` is read here: in `'…'` it is itself, in `"…"` a splice.
    let (start, partial) = match atom.map(|l| (&l.token, l.span)) {
        None => (pos, PartialPath::of("", TildeReading::Literal)),
        Some((Token::Word(_), span)) => (
            span.start as usize,
            PartialPath::of(
                &line[span.start as usize..span.end as usize],
                TildeReading::Home(home.as_deref()),
            ),
        ),
        Some((Token::SingleQuoted(body), span)) => (
            span.start as usize,
            PartialPath::of(body, TildeReading::Literal),
        ),
        // A splice's value is not known here.
        Some((Token::DoubleQuoted(parts), span)) => {
            let body = match &parts[..] {
                [] => "",
                [
                    Spanned {
                        item: StringPart::Literal(body),
                        ..
                    },
                ] => body,
                _ => return nothing,
            };
            (
                span.start as usize,
                PartialPath::of(body, TildeReading::Literal),
            )
        }
        // A `$(name)` here is closed, as no open one lexes.
        Some((
            Token::Variable {
                name,
                delimited: false,
            },
            span,
        )) => {
            let bindings = engine.completion_names().map_or_default(|n| n.bindings);
            let bindings: Vec<String> = public(bindings).collect();
            return (
                span.start as usize + 1,
                offer(name, bindings.iter().map(|v| Item::Name(v))),
            );
        }
        Some(_) => return nothing,
    };
    let Some(listing) = partial.listing() else {
        return (start, vec![]);
    };
    // The engine anchors a relative directory against its logical cwd.
    let found = entries(engine, &listing);
    let command = at_command && partial.is_bare();
    // At command position, only a directory: it may lead to an executable (`dir/cmd`).
    let paths = found
        .iter()
        .filter(|e| partial.offers(&e.name) && (e.dir || !command))
        .map(|entry| Item::Path {
            partial: &partial,
            entry,
        });
    let names = if command {
        command_names(engine, scan)
    } else {
        Vec::new()
    };
    let pool = names.iter().map(|n| Item::Name(n)).chain(paths);
    (start, offer(partial.needle(), pool))
}

/// The lexeme touching `pos` and those before it, among those of the innermost
/// open `$[…]` or string splice around it.
fn innermost<'t, 's>(
    seen: &'t [Lexeme<'s>],
    pos: usize,
) -> Option<(&'t Lexeme<'s>, &'t [Lexeme<'s>])> {
    let (last, before) = seen
        .split_last()
        .filter(|(l, _)| l.span.end as usize >= pos && !separates(&l.token))?;
    let inner = match &last.token {
        Token::Expr(inner) => Some(inner),
        Token::DoubleQuoted(parts) => match parts.last().map(|p| &p.item) {
            Some(StringPart::Splice(inner)) => Some(inner),
            _ => None,
        },
        _ => None,
    };
    // Nothing inside a closed one touches `pos`.
    inner
        .and_then(|inner| innermost(inner, pos))
        .or(Some((last, before)))
}

/// The launching user's home, for a typed `~`.
fn home() -> Option<String> {
    site!(Silent::CompletionHome, ral_core::host::home())
}

/// One offerable name, borrowed from the pool it was gathered from.
enum Item<'a> {
    Name(&'a str),
    Path {
        partial: &'a PartialPath<'a>,
        entry: &'a PathEntry,
    },
}

impl AsRef<str> for Item<'_> {
    fn as_ref(&self) -> &str {
        match self {
            Item::Name(n) => n,
            Item::Path { entry, .. } => &entry.name,
        }
    }
}

impl Item<'_> {
    /// A path replaces the whole atom, [`PartialPath::completed`], quoted
    /// unless a bare word; one that needs quoting has its `~` expanded first,
    /// since a quoted `~` would not expand.
    fn candidate(self) -> Candidate {
        match self {
            Item::Name(n) => Candidate {
                display: n.to_owned(),
                replacement: n.to_owned(),
            },
            Item::Path { partial, entry } => {
                let display = spell_entry(&entry.name, entry.dir);
                let full = partial.completed(&display);
                let full = if matches!(quote_word(&full), Cow::Owned(_)) {
                    partial.expand(&full).unwrap_or(full)
                } else {
                    full
                };
                Candidate {
                    replacement: quote_word(&full).into_owned(),
                    display,
                }
            }
        }
    }
}

fn offer<'a>(needle: &str, pool: impl IntoIterator<Item = Item<'a>>) -> Vec<Candidate> {
    matching(needle, pool.into_iter().collect())
        .into_iter()
        .map(Item::candidate)
        .collect()
}

/// The `pool` items whose name extends `needle`, alphabetically; failing any,
/// the fuzzy matches, best first.  One decision over the whole pool: rustyline
/// splices the candidates' common prefix, so a mixed list would never extend
/// what was typed.
fn matching<T: AsRef<str>>(needle: &str, pool: Vec<T>) -> Vec<T> {
    let (mut hits, misses): (Vec<T>, Vec<T>) =
        pool.into_iter().partition(|i| extends(i.as_ref(), needle));
    if hits.is_empty() {
        return rank(needle, misses);
    }
    hits.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
    hits
}

/// Smart case, as `rank` matches: a needle with no capital ignores case.
fn extends(name: &str, needle: &str) -> bool {
    if needle.chars().any(char::is_uppercase) {
        return name.starts_with(needle);
    }
    let mut name = name.chars().flat_map(char::to_lowercase);
    needle
        .chars()
        .flat_map(char::to_lowercase)
        .all(|c| name.next() == Some(c))
}

// ── The simple command at the cursor ─────────────────────────────────────────

/// Boundaries of the editor's simple command.
fn separates(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::Pipe
            | Token::Question
            | Token::Semi
            | Token::Newline
            | Token::LBrace
            | Token::RBrace
    )
}

/// True for token kinds that carry word-like content (command names,
/// arguments, variable references) as opposed to pure syntax (pipes,
/// braces, separators) that only delimit them.
fn is_word_token(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::Word(_)
            | Token::SingleQuoted(_)
            | Token::DoubleQuoted(_)
            | Token::Tag(_)
            | Token::Variable { .. }
            | Token::Expr(_)
    )
}

/// Single- and hash-quoted bodies are literal. Double-quoted bodies retain
/// the source spelling of escapes and splices, without any written quotes.
fn word_text(text: &str, tok: &Token<'_>, span: ByteSpan, unclosed: Option<ByteSpan>) -> String {
    if let Token::SingleQuoted(s) = tok {
        return s.to_string();
    }
    let (start, end) = (span.start as usize, span.end as usize);
    match tok {
        Token::DoubleQuoted(_) => {
            text[start + 1..end - usize::from(unclosed != Some(span))].to_owned()
        }
        _ => text[start..end].to_owned(),
    }
}

/// The words of the simple command around character offset `cursor`. The first
/// word with `offset <= cursor <= end` supplies `current` and the written span
/// `offset..end` in characters, including quote fences. A gap inserts an empty
/// word and span at the cursor.
///
/// `prefix` is the text of the last word lexed to the left of the cursor if
/// it starts at the selected word's start, otherwise empty. At EOF it is the
/// selected word's full text. A fault in only the left slice yields an empty
/// prefix; a full-buffer fault returns `None`. Open strings and groups are
/// admitted without adding closing bytes.
pub(super) fn parse_at(text: &str, cursor: usize) -> Option<CommandAt> {
    let at = char_to_byte(text, cursor);
    let (tokens, unclosed_string) = lex_open(text)?;
    let start = tokens
        .iter()
        .rposition(|l| separates(&l.token) && l.span.end as usize <= at)
        .map_or(0, |i| i + 1);
    let end = tokens[start..]
        .iter()
        .position(|l| separates(&l.token))
        .map_or(tokens.len(), |i| start + i);
    let (spans, mut words): (Vec<(usize, usize)>, Vec<String>) = tokens[start..end]
        .iter()
        .filter(|l| is_word_token(&l.token))
        .map(|Lexeme { token, span }| {
            (
                (span.start as usize, span.end as usize),
                word_text(text, token, *span, unclosed_string),
            )
        })
        .unzip();
    if let Some(i) = spans.iter().position(|&(s, e)| s <= at && at <= e) {
        let (start, end) = spans[i];
        let prefix = if at == text.len() {
            words[i].clone()
        } else {
            let left = &text[..at];
            lex_open(left)
                .and_then(|(tokens, unclosed)| {
                    let word = tokens.iter().rfind(|l| is_word_token(&l.token))?;
                    (word.span.start as usize == start)
                        .then(|| word_text(left, &word.token, word.span, unclosed))
                })
                .unwrap_or_default()
        };
        return Some(CommandAt {
            words,
            current: i,
            offset: byte_to_char(text, start),
            prefix,
            end: byte_to_char(text, end),
        });
    }
    let i = spans.iter().take_while(|&&(_, e)| e < at).count();
    words.insert(i, String::new());
    Some(CommandAt {
        words,
        current: i,
        offset: cursor,
        prefix: String::new(),
        end: cursor,
    })
}

// ── Tests ─────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::carrier::IdentityTransport;
    use ral_core::environ::EnvVars;
    use ral_core::path::EnginePath;
    use ral_core::protocol::{Attach, EngineSpec, FreshSession};

    /// An engine whose `PATH` is exactly `path` and whose logical cwd is `cwd`.
    fn engine_at(path: &str, cwd: &Path) -> IdentityTransport {
        let attach = Attach::fresh(
            EngineSpec::new(crate::testkit::TEST_TAG),
            FreshSession {
                env: EnvVars::from_pairs([("PATH", path)]).unwrap(),
                ..FreshSession::new(EnginePath::Host(cwd.into()))
            },
        );
        let runtime = ral_core::HostSurface::default()
            .runtime(ral_core::io::terminal::TerminalState::default())
            .expect("a test host resolves its baseline");
        crate::testkit::engine_at(&attach, runtime, |_| {})
    }

    fn displays(cands: &[Candidate]) -> Vec<&str> {
        cands.iter().map(|c| c.display.as_str()).collect()
    }

    // ── The lazy PATH scan ──────────────────────────────────────────────

    /// A program `name` in `dir`, made with it.
    fn plant(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// The names a command-position completion of `planted` offers on `engine`.
    fn planted(scan: &PathScan, engine: &IdentityTransport) -> Vec<String> {
        let found = complete("planted", 7, engine, scan).1;
        found.into_iter().map(|c| c.display).collect()
    }

    /// The scan is taken against the search list and the cwd its relative
    /// entries are read from, and read as the launch reads it: `..` lexically.
    #[test]
    fn a_scan_answers_only_for_its_own_path_and_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        plant(&a.join("bin"), "planted-a");
        plant(&b.join("bin"), "planted-b");
        let whole = a.join("bin").to_str().unwrap().to_owned();
        let scan = PathScan::default();
        assert_eq!(planted(&scan, &engine_at(&whole, &b)), ["planted-a"]);
        assert_eq!(planted(&scan, &engine_at("./bin", &b)), ["planted-b"]);
        assert_eq!(planted(&scan, &engine_at("./bin", &a)), ["planted-a"]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(b.join("bin"), a.join("link")).unwrap();
            let engine = engine_at("./link/../bin", &a);
            assert_eq!(planted(&scan, &engine), ["planted-a"]);
        }
    }

    #[test]
    fn a_scan_outlives_a_new_binding_until_it_is_aged() {
        let tmp = tempfile::tempdir().unwrap();
        plant(tmp.path(), "planted");
        let engine = engine_at(tmp.path().to_str().unwrap(), tmp.path());
        let scan = PathScan::default();
        assert_eq!(planted(&scan, &engine), ["planted"]);
        // No earlier than the scan's own stamp.
        let taken = Instant::now();

        crate::testkit::run_line(&engine, "let planted-too = ()\nlet planted = ()");
        let (_, both) = complete("planted", 7, &engine, &scan);
        assert_eq!(
            displays(&both),
            ["planted", "planted-too"],
            "one of each name"
        );

        plant(tmp.path(), "planted-later");
        assert_eq!(scan.names(&engine, taken + SCAN_TTL / 2).len(), 1);
        assert_eq!(scan.names(&engine, taken + SCAN_TTL).len(), 2);
    }

    #[test]
    fn variable_and_path_completion_do_not_walk_path() {
        let tmp = tempfile::tempdir().unwrap();
        let scan = PathScan::default();
        let engine = engine_at(tmp.path().to_str().unwrap(), tmp.path());
        for line in ["echo $da", "ls al", "ls ./al", "ls 'al", "ls \"al"] {
            complete(line, line.len(), &engine, &scan);
            assert!(scan.0.borrow().is_none(), "{line:?} walked PATH");
        }
    }

    // ── What is offered, and where it is spliced ────────────────────────

    // The engine's own names are offered too, so those of a test begin `zz`,
    // as none of them does.

    /// An engine with the variables `zzdirs` and `zzdata`, in a cwd that holds
    /// `files`, a directory where the name ends in `/`; and a scan of `PATH`
    /// that found `commands`.
    struct Fixture {
        cwd: tempfile::TempDir,
        engine: IdentityTransport,
        scan: PathScan,
    }

    impl Fixture {
        fn new(commands: &[&str], files: &[&str]) -> Self {
            let cwd = tempfile::tempdir().unwrap();
            for file in files {
                let path = cwd.path().join(file);
                if file.ends_with('/') {
                    std::fs::create_dir_all(path).unwrap();
                } else {
                    std::fs::write(path, "").unwrap();
                }
            }
            let engine = engine_at("", cwd.path());
            crate::testkit::run_line(&engine, "let zzdirs = 1\nlet zzdata = 2");
            let scan = PathScan(RefCell::new(Some(Scanned {
                key: (String::new(), cwd.path().to_owned()),
                names: commands.iter().map(ToString::to_string).collect(),
                taken: Instant::now(),
            })));
            Self { cwd, engine, scan }
        }

        /// Complete at the end of `line`, `CWD` standing for the cwd.
        fn completed(&self, line: &str) -> (usize, Vec<Candidate>) {
            let line = line.replace("CWD", &ral_core::path::shown(self.cwd.path()));
            complete(&line, line.len(), &self.engine, &self.scan)
        }
    }

    /// Command position is nothing before the atom, or a separator; there a
    /// name is a command or a directory, and anywhere else a path.
    #[test]
    fn complete_classifies_the_atom_by_its_position() {
        let fixture = Fixture::new(&["zzgit"], &["zzgizmo", "zzgdir/", "sub/", "sub/gamma"]);
        let command = &["zzgdir/", "zzgit"][..];
        let path = &["zzgdir/", "zzgizmo"][..];
        let variable = &["zzdata"][..];
        for (line, start, offered) in [
            ("zzg", 0, command),
            ("foo | zzg", 6, command),
            ("if true { zzg", 10, command),
            ("foo; zzg", 5, command),
            ("foo zzg", 4, path),
            ("ls sub/", 3, &["gamma"]),
            ("ls CWD/sub/", 3, &["gamma"]),
            // The splice is after the `$`.
            ("echo $zzda", 6, variable),
            // An open string or `$[…]` is entered.
            ("cat \"zzg", 4, path),
            ("cat \"", 4, &["sub/", "zzgdir/", "zzgizmo"]),
            ("echo \"$zzda", 7, variable),
            ("echo $[$zzda", 8, variable),
            ("echo \"$[$zzda", 9, variable),
            ("echo \"!{zzg", 8, command),
            ("echo \"$zzdirs/zzg", 17, &[]),
            // A closed one is not, nor a closed `$(…)`.
            ("echo $(zzda)", 12, &[]),
            ("echo \"$zzdirs\"", 14, &[]),
            ("echo $[$zzdirs]", 15, &[]),
            // The lexer refuses U+2003, and no offset may split it.
            ("\u{2003}zzg", 6, &[]),
        ] {
            let (at, found) = fixture.completed(line);
            assert_eq!(
                (at, displays(&found)),
                (start, offered.to_vec()),
                "{line:?}"
            );
        }
    }

    /// A capital makes the match exact, and one prefix match anywhere in the
    /// pool leaves the fuzzy ones out, which rank the whole pool as one.
    #[test]
    fn matching_prefers_prefixes_and_ranks_what_is_left() {
        let names = [
            "Foobar", "aFoobar", "foobaz", "ripgrep", "grep", "carbonic", "sorcery",
        ];
        for (needle, more, offered) in [
            ("foo", &[][..], &["Foobar", "foobaz"][..]),
            ("Foo", &[], &["Foobar"]),
            ("gr", &[], &["grep"]),
            ("rgp", &[], &["ripgrep"]),
            ("src", &[], &["sorcery"]),
            ("src", &["src"], &["src"]),
            ("rc", &["src"], &["sorcery", "src", "carbonic"]),
        ] {
            let pool = [&names[..], more].concat();
            assert_eq!(
                matching(needle, pool),
                offered,
                "{needle:?} beside {more:?}"
            );
        }
    }

    /// A path replaces the whole atom, quoted when it is no bare word: `dir/'a
    /// b'` would not parse.
    #[test]
    fn a_path_replaces_the_whole_atom_with_one_word() {
        for (file, line, replacement) in [
            ("a b.txt", "ls ", "'a b.txt'"),
            ("plain.txt", "ls ", "plain.txt"),
            ("sub/", "ls ", "sub/"),
            ("my dir/", "ls 'my di", "'my dir/'"),
        ] {
            let (start, found) = Fixture::new(&[], &[file]).completed(line);
            assert_eq!((start, displays(&found)), (3, vec![file]), "{line:?}");
            assert_eq!(found[0].replacement, replacement, "{line:?}");
        }
        let (start, found) = Fixture::new(&[], &["dir/", "dir/a b"]).completed("ls dir/a");
        assert_eq!((start, displays(&found)), (3, vec!["a b"]));
        assert_eq!(found[0].replacement, "'dir/a b'");
    }

    // ── The command at the cursor ───────────────────────────────────────

    /// [`parse_at`] the `▮` of `marked`.
    fn parse(marked: &str) -> Option<CommandAt> {
        let at = marked.find('▮').expect("a cursor mark");
        parse_at(&marked.replace('▮', ""), marked[..at].chars().count())
    }

    #[test]
    fn parse_at_reads_the_simple_command_at_the_cursor() {
        for (marked, words, current, offset, prefix, end) in [
            ("ssh me@h**▮", &["ssh", "me@h**"][..], 1, 4, "me@h**", 10),
            ("ls -l | ssh h▮ ; cd x", &["ssh", "h"], 1, 12, "h", 13),
            ("ls▮| wc", &["ls"], 0, 0, "ls", 2),
            ("cat a▮bc d", &["cat", "abc", "d"], 1, 4, "a", 7),
            ("cat ab▮'c'", &["cat", "ab", "c"], 1, 4, "ab", 6),
            ("echo é漢🦀 z▮oo", &["echo", "é漢🦀", "zoo"], 2, 9, "z", 12),
            // A gap takes an empty word.
            ("▮", &[""], 0, 0, "", 0),
            ("cp a ▮ b", &["cp", "a", "", "b"], 2, 5, "", 5),
            ("ls | ssh ▮", &["ssh", ""], 1, 9, "", 9),
            ("ls #**▮", &["ls", ""], 1, 6, "", 6),
            // Open groups are read inside.
            ("try { cd ~/pr▮", &["cd", "~/pr"], 1, 9, "~/pr", 13),
            ("within [dir: a] {\n  ssh ▮", &["ssh", ""], 1, 24, "", 24),
            ("echo $[1 +▮", &["echo", "$[1 +"], 1, 5, "$[1 +", 10),
            ("{ # tail▮", &[""], 0, 8, "", 8),
            // A word's text drops its fences, its extent keeps them.
            ("echo ▮'tail", &["echo", "tail"], 1, 5, "", 10),
            ("echo ▮\"tail", &["echo", "tail"], 1, 5, "", 10),
            ("echo ##▮'猫'##", &["echo", "猫"], 1, 5, "", 12),
            ("echo '▮", &["echo", ""], 1, 5, "", 6),
            ("echo ##'é漢▮🦀", &["echo", "é漢🦀"], 1, 5, "é漢", 11),
            ("echo ##'猫'#▮", &["echo", "猫'#"], 1, 5, "猫'#", 11),
            ("echo ##'猫'##▮", &["echo", "猫"], 1, 5, "猫", 12),
            ("echo \"ab▮\" | wc", &["echo", "ab"], 1, 5, "ab", 9),
            ("echo \"ab\"▮ | wc", &["echo", "ab"], 1, 5, "ab", 9),
            // Double quotes keep their escapes and splices as written.
            (r#"echo "a\"▮"#, &["echo", r#"a\""#], 1, 5, r#"a\""#, 9),
            (
                r#"echo "é\n$n▮/m""#,
                &["echo", r"é\n$n/m"],
                1,
                5,
                r"é\n$n",
                14,
            ),
            (
                "echo \"!{cmd # t▮",
                &["echo", "!{cmd # t"],
                1,
                5,
                "!{cmd # t",
                15,
            ),
            // Only the text left of the cursor fails to lex.
            (r#"ls "a\x▮41""#, &["ls", r"a\x41"], 1, 3, "", 10),
        ] {
            let at = parse(marked).unwrap_or_else(|| panic!("cannot lex {marked:?}"));
            assert_eq!(
                (
                    &at.words[..],
                    at.current,
                    at.offset,
                    at.prefix.as_str(),
                    at.end
                ),
                (
                    &words.iter().map(ToString::to_string).collect::<Vec<_>>()[..],
                    current,
                    offset,
                    prefix,
                    end
                ),
                "{marked:?}"
            );
        }
        for marked in [r#"ls "bad\q**▮"#, "ls ▮$(name"] {
            assert!(parse(marked).is_none(), "{marked:?}");
        }
    }
}
