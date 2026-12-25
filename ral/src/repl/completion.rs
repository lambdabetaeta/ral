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
use ral_core::shell::runtime::Candidate;
use ral_core::source::Spanned;
use ral_core::syntax::ast::Word;
use ral_core::syntax::lexer::{Lexeme, StringPart, Token, lex_open};
use ral_core::syntax::{escape_for_interpolation, heads_command, quote_word};
use ral_core::text::rank;
use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::command_at::separates;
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
            .filter(|e| e.exec && heads_command(&e.name))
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
    complete_for(home().as_deref(), line, pos, engine, scan)
}

/// [`complete`] for the user whose home is `home`.
fn complete_for(
    home: Option<&str>,
    line: &str,
    pos: usize,
    engine: &dyn Transport,
    scan: &PathScan,
) -> (usize, Vec<Candidate>) {
    let nothing = (pos, vec![]);
    // A name may hold a `-` but not end in one, so those just typed lex apart.
    if let Some(start) = variable_at(line[..pos].trim_end_matches('-')) {
        let bindings = engine.completion_names().map_or_default(|n| n.bindings);
        let bindings: Vec<String> = public(bindings).collect();
        let names = bindings.iter().map(|v| Item::Name(v));
        return (start, offer(&line[start..pos], names));
    }
    let Some((tokens, _)) = lex_open(&line[..pos]) else {
        return nothing;
    };
    let seen = &tokens[..tokens.len() - 1]; // Exclude EOF.
    let (atom, before) =
        innermost(seen, pos).map_or((None, seen), |(atom, before)| (Some(atom), before));
    let at_command = before.last().is_none_or(|l| separates(&l.token));
    let quoted =
        atom.is_some_and(|l| matches!(l.token, Token::SingleQuoted(_) | Token::DoubleQuoted(_)));
    // A `~` is home in a bare word and at the head of `"…"`, where it lexes as a
    // splice; in `'…'` it is itself.
    let mut head = "";
    let typed;
    let (start, partial) = match atom.map(|l| (&l.token, l.span)) {
        None => (pos, PartialPath::of("", TildeReading::Literal)),
        Some((Token::Word(_), span)) => (
            span.start as usize,
            PartialPath::of(
                &line[span.start as usize..span.end as usize],
                TildeReading::Home(home),
            ),
        ),
        Some((Token::SingleQuoted(body), span)) => (
            span.start as usize,
            PartialPath::of(body, TildeReading::Literal),
        ),
        // A splice's value is not known here.
        Some((Token::DoubleQuoted(parts), span)) => {
            let rest = match &parts[..] {
                [first, rest @ ..] if let Some(at) = abbreviation(first) => {
                    head = &line[at];
                    rest
                }
                all => all,
            };
            let body = match rest {
                [] => "",
                [
                    Spanned {
                        item: StringPart::Literal(body),
                        ..
                    },
                ] => body,
                _ => return nothing,
            };
            typed = format!("{head}{body}");
            let reading = if head.is_empty() {
                TildeReading::Literal
            } else {
                TildeReading::Home(home)
            };
            (span.start as usize, PartialPath::of(&typed, reading))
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
            quoted,
            head,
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

/// Where the abbreviation a `"…"` reads at its head stands, if `part` is it.
fn abbreviation(part: &Spanned<StringPart<'_>>) -> Option<std::ops::Range<usize>> {
    let StringPart::Splice(inner) = &part.item else {
        return None;
    };
    let [
        Lexeme {
            token: Token::Word(Word::Abbrev(_)),
            span,
        },
    ] = inner[..]
    else {
        return None;
    };
    Some(span.start as usize..span.end as usize)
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

/// Where the name of a `$name` that ends `text` starts.  A `$(name)` here is
/// closed, as no open one lexes.
fn variable_at(text: &str) -> Option<usize> {
    let (tokens, _) = lex_open(text)?;
    let seen = &tokens[..tokens.len() - 1]; // Exclude EOF.
    let (atom, _) = innermost(seen, text.len())?;
    matches!(
        atom.token,
        Token::Variable {
            delimited: false,
            ..
        }
    )
    .then(|| atom.span.start as usize + 1)
}

/// The launching user's home, for a typed `~`.
fn home() -> Option<String> {
    site!(Silent::CompletionHome, ral_core::host::home())
}

/// One offerable name, borrowed from the pool it was gathered from.
enum Item<'a> {
    Name(&'a str),
    Path {
        /// The atom stands in quotes.
        quoted: bool,
        /// The `~` or `xdg:NAME` read at the head of a `"…"`, else empty.
        head: &'a str,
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
    /// since a quoted `~` would not expand; but one typed at the head of a
    /// `"…"` stays there, where it does.  A word shaped like a number keeps
    /// the quotes it was given: in `$[…]` or as an index it is text only so.
    fn candidate(self) -> Candidate {
        match self {
            Item::Name(n) => Candidate {
                display: n.to_owned(),
                replacement: n.to_owned(),
            },
            Item::Path {
                quoted,
                head,
                partial,
                entry,
            } => {
                let display = spell_entry(&entry.name, entry.dir);
                let full = partial.completed(&display);
                if !head.is_empty()
                    && let Some(rest) = full.strip_prefix(head)
                {
                    let replacement = format!("\"{head}{}\"", escape_for_interpolation(rest));
                    return Candidate {
                        replacement,
                        display,
                    };
                }
                let full = if matches!(quote_word(&full), Cow::Owned(_)) {
                    partial.expand(&full).unwrap_or(full)
                } else {
                    full
                };
                let replacement = if quoted && !heads_command(&full) {
                    ral_core::syntax::quoted(&full, 0)
                } else {
                    quote_word(&full).into_owned()
                };
                Candidate {
                    replacement,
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

    /// A `~` heading `"…"` is home, and the completed word keeps both.
    #[test]
    fn a_quoted_home_path_completes_in_its_quotes() {
        let fixture = Fixture::new(&[], &["proj/", "proj/a $b"]);
        let home = ral_core::path::shown(fixture.cwd.path());
        for (line, replacement) in [
            (r#"cat "~/pro"#, r#""~/proj/""#),
            (r#"cat "~/pro""#, r#""~/proj/""#),
            (r#"cat "~""#, r#""~/proj/""#),
            (r#"cat "~/proj/a"#, r#""~/proj/a \$b""#),
        ] {
            let (engine, scan) = (&fixture.engine, &fixture.scan);
            let (at, found) = complete_for(Some(&home), line, line.len(), engine, scan);
            let found: Vec<&str> = found.iter().map(|c| c.replacement.as_str()).collect();
            assert_eq!((at, found), (4, vec![replacement]), "{line:?}");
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

    #[test]
    fn a_variable_completes_after_a_hyphen() {
        let fixture = Fixture::new(&[], &[]);
        crate::testkit::run_line(&fixture.engine, "let zz-one = 1");
        for (line, start) in [("echo $zz-", 6), ("echo \"$zz-", 7)] {
            let (at, found) = fixture.completed(line);
            assert_eq!((at, displays(&found)), (start, vec!["zz-one"]), "{line:?}");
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
            ("plain.txt", "ls 'pl", "plain.txt"),
            ("0077", "ls 00", "0077"),
            ("0077", "$[['00", "'0077'"),
        ] {
            let (start, found) = Fixture::new(&[], &[file]).completed(line);
            assert_eq!((start, displays(&found)), (3, vec![file]), "{line:?}");
            assert_eq!(found[0].replacement, replacement, "{line:?}");
        }
        let (start, found) = Fixture::new(&[], &["dir/", "dir/a b"]).completed("ls dir/a");
        assert_eq!((start, displays(&found)), (3, vec!["a b"]));
        assert_eq!(found[0].replacement, "'dir/a b'");
    }
}
