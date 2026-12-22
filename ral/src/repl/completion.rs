//! Frontend-neutral tab/menu completion.
//!
//! The completion *engine*, owned by no frontend: it classifies the token
//! under the cursor (a `$`-variable, a command-position name, or a path),
//! gathers candidates from a [`Sources`] view the engine's probes answer,
//! and matches them.  The rustyline helper ([`super::complete::RalHelper`]) calls [`complete`] against a shared
//! [`SourceCache`]; neither owns the classification, the candidate sources,
//! or the matching.
//!
//! The sources are split in two by cost.  The cheap half — bindings,
//! builtins, handlers, the logical cwd — is recomputed once per prompt, so a
//! new `let` binding is offerable on the next line.  The expensive half is the
//! `PATH` enumeration, which lists every entry on the search list; that
//! one is lazy, taken on the first completion request that needs it and reused
//! until [`SCAN_TTL`] runs out or the search list moves.  A prompt therefore
//! reaches the screen without touching the disk, which where `PATH` holds
//! thousands of files is the difference between a prompt that appears and one
//! that arrives.
//!
//! A request gathers one pool of names and [`matching`] runs once over it:
//! names extending the typed text, alphabetically, else fuzzy matches.

use ral_core::carrier::Transport;
use ral_core::path::CwdPath;
use ral_core::path::complete::{PartialPath, TildeReading, spell_entry};
use ral_core::protocol::probe::PathEntry;
use ral_core::shell::runtime::{Candidate, CommandAt};
use ral_core::source::Span as ByteSpan;
use ral_core::syntax::lexer::{Lexeme, Token, lex_open};
use ral_core::syntax::quote_word;
use ral_core::text::{byte_to_char, char_to_byte, rank};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::site::{Silent, site};

// ── Sources ──────────────────────────────────────────────────────────────────

/// What one completion request draws on: the [`SourceCache`] and the engine
/// whose filesystem path completion lists — relative directories anchored
/// against its logical cwd, since `cd` moves only that.
///
/// Borrowed rather than owned, because the `PATH` half runs to thousands of
/// names and an owned merge would clone every one of them per Tab.
pub(super) struct Sources<'a> {
    cache: &'a SourceCache,
    engine: &'a dyn Transport,
}

impl Sources<'_> {
    /// Every name offerable at command position, deduplicated across the two
    /// halves as well as within them: a binding name is also a command-position
    /// name, and the `PATH` scan repeats a name once per directory holding it.
    /// Only the references are sorted, and that order is not load-bearing —
    /// [`matching`] re-sorts.
    ///
    /// The one place `PATH` is enumerated, if this is the first request since
    /// the scan was dropped.  It walks `locate`'s own directory list, read
    /// against the engine's cwd, and requires the executable bit.  Dispatch
    /// still goes through the fresh `locate`, so a scan gone stale can only
    /// misinform a menu, never misdirect a spawn.
    fn command_names(&self) -> Vec<&String> {
        let scan = self.cache.scan.get_or_init(|| PathScan {
            names: self.cache.key.path.as_deref().map_or_default(|path| {
                let cwd = CwdPath::new(self.cache.key.cwd.clone()).ok();
                ral_core::path::path_dirs(path, cwd.as_ref())
                    .into_iter()
                    .flat_map(|dir| entries(self.engine, &dir))
                    .filter_map(|e| e.exec.then_some(e.name))
                    .collect()
            }),
            taken: Instant::now(),
        });
        let mut names: Vec<&String> = scan
            .names
            .iter()
            .chain(&self.cache.shell_commands)
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }
}

/// How long an enumeration of `PATH` is trusted.
///
/// Not forever, because `cargo install foo` then `foo<Tab>` has to start
/// working without restarting the shell; not shorter, because the walk costs
/// hundreds of milliseconds on a large `PATH`.  Ageing is *checked* at a prompt
/// refresh and the re-walk happens at the next completion request, so the cost
/// lands on a Tab the user asked for rather than on a prompt they are waiting
/// for.
const SCAN_TTL: Duration = Duration::from_mins(1);

/// The completion sources a frontend owns across prompts: the cheap engine
/// state, refreshed every prompt, and the lazily-taken `PATH` enumeration.
///
/// One type shared by both frontends, so the two cannot drift on the freshness
/// contract.
pub(super) struct SourceCache {
    shell_commands: Vec<String>,
    variables: Vec<String>,
    /// What the scan was taken against, captured at refresh.
    key: PathKey,
    /// The `PATH` walk, absent until the first request that needs it.
    ///
    /// A [`OnceCell`] and not a `RefCell`: `get_or_init` hands back a plain
    /// reference tied to `&self`, so the borrowed [`Sources`] composes with no
    /// guard to keep alive and no `BorrowMutError` however the line editor
    /// chooses to call in.  Invalidation happens only under the `&mut self` of
    /// [`SourceCache::refresh_at`], which installs a fresh cell, so the cell's
    /// lack of a shared-reference reset costs nothing.
    scan: OnceCell<PathScan>,
}

/// Everything an enumeration of `PATH` depends on.
///
/// `path` is the whole effective search list, which makes a
/// `within [shell: PATH=…]` override correct by construction: a block with its
/// own list asks a different question and gets its own answer.  It is an
/// `Option` so that an unset `PATH` is a key of its own rather than a hole that
/// looks cold on every Tab.  `cwd` is here because the walk anchors relative
/// entries (`./bin`) against it.
#[derive(Default, PartialEq, Eq)]
struct PathKey {
    path: Option<String>,
    cwd: PathBuf,
}

/// One enumeration of `PATH`, stamped so [`SCAN_TTL`] can age it out.
struct PathScan {
    names: Vec<String>,
    taken: Instant,
}

/// The names not hidden behind a leading `_`.
fn public(names: Vec<String>) -> impl Iterator<Item = String> {
    names.into_iter().filter(|name| !name.starts_with('_'))
}

impl SourceCache {
    /// A cache that has touched no disk: constructing a frontend must not walk
    /// `PATH`, or startup pays the disk-walk cost each prompt otherwise avoids.
    pub(super) fn new() -> Self {
        Self {
            shell_commands: Vec::new(),
            variables: Vec::new(),
            key: PathKey::default(),
            scan: OnceCell::new(),
        }
    }

    /// Recompute the cheap completion state from the engine, and age the
    /// `PATH` scan.  Called once per prompt.
    pub(super) fn refresh(&mut self, engine: &dyn Transport) {
        self.refresh_at(engine, Instant::now());
    }

    /// [`SourceCache::refresh`] with the clock passed in, so [`SCAN_TTL`] is
    /// testable without sleeping through it.
    fn refresh_at(&mut self, engine: &dyn Transport, now: Instant) {
        // The cheap half, eagerly: no I/O, so "a new binding completes
        // immediately" stays true for free.  Holding it in its own fields is
        // also what makes it impossible for a binding change to invalidate a
        // `PATH` enumeration.
        let (bindings, handlers) = engine
            .completion_names()
            .map_or_else(|_| Default::default(), |n| (n.bindings, n.handlers));
        self.variables = public(bindings).collect();
        let mut shell_commands: Vec<String> = self
            .variables
            .iter()
            .cloned()
            .chain(public(engine.builtin_names().unwrap_or_default()))
            .chain(public(handlers))
            .collect();
        shell_commands.sort();
        shell_commands.dedup();
        self.shell_commands = shell_commands;

        // The expensive half is only invalidated here, never taken: a prompt
        // must not read a directory.  The search list comes through the dynamic
        // env overlay, so a `within [shell: PATH=…]` override keys differently
        // and drops the enclosing scope's answer.
        let key = PathKey {
            path: engine.env_var("PATH").ok().flatten(),
            cwd: engine.cwd().ok().flatten().unwrap_or_default(),
        };
        let aged = self
            .scan
            .get()
            .is_some_and(|scan| now.duration_since(scan.taken) >= SCAN_TTL);
        if key != self.key || aged {
            self.key = key;
            self.scan = OnceCell::new();
        }
    }
    /// The view one completion request ranks against.  Reads nothing: the
    /// `PATH` walk waits for [`Sources::command_names`].
    pub(super) fn sources<'a>(&'a self, engine: &'a dyn Transport) -> Sources<'a> {
        Sources {
            cache: self,
            engine,
        }
    }

    /// Whether the `PATH` walk has been paid since the scan was last dropped.
    /// The cell's occupancy *is* the enumeration counter, so a test can assert
    /// "this read no directories" without timing anything and without
    /// instrumentation in the shipped binary.
    #[cfg(test)]
    fn has_scanned(&self) -> bool {
        self.scan.get().is_some()
    }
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

/// Complete the atom under the cursor at byte offset `pos` in `line`.  Returns
/// the byte offset the replacement starts at (where a frontend splices the
/// chosen `replacement`) and the matching candidates.
///
/// Classification reads the lexer's own tokens of `line[..pos]`: the atom is
/// the last lexeme touching `pos`, and it is at command position when what
/// precedes it is nothing or a separator.  A path candidate replaces the whole
/// atom, so it is one atom again — words that touch do not parse.
pub(super) fn complete(line: &str, pos: usize, sources: &Sources<'_>) -> (usize, Vec<Candidate>) {
    let Some((tokens, _)) = lex_open(&line[..pos]) else {
        return (pos, vec![]);
    };
    let seen = &tokens[..tokens.len() - 1]; // Exclude EOF.
    let atom = seen
        .last()
        .filter(|l| l.span.end as usize >= pos && !separates(&l.token));
    let at_command = seen
        .len()
        .checked_sub(1 + usize::from(atom.is_some()))
        .is_none_or(|i| separates(&seen[i].token));
    let home = home();
    // A quoted atom does not expand `~`.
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
        Some((Token::Variable { name, delimited }, span)) => {
            let pool = sources.cache.variables.iter().map(|v| Item::Name(v));
            return (
                span.start as usize + 1 + usize::from(*delimited),
                offer(name, pool),
            );
        }
        Some(_) => return (pos, vec![]),
    };
    let Some(listing) = partial.listing() else {
        return (start, vec![]);
    };
    // The engine anchors a relative directory against its logical cwd.
    let found = entries(sources.engine, &listing);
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
        sources.command_names()
    } else {
        Vec::new()
    };
    let pool = names.iter().map(|n| Item::Name(n)).chain(paths);
    (start, offer(partial.needle(), pool))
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
            EngineSpec::new(crate::testkit::TEST_TAG, EnginePath::Host(cwd.into())),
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

    /// The names a command-position completion of `planted` offers after a
    /// prompt on `engine`.
    fn planted(cache: &mut SourceCache, engine: &IdentityTransport) -> Vec<String> {
        cache.refresh(engine);
        assert!(
            !cache.has_scanned(),
            "a prompt read PATH, or kept a stale scan"
        );
        let found = complete("planted", 7, &cache.sources(engine)).1;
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
        let mut cache = SourceCache::new();
        assert_eq!(planted(&mut cache, &engine_at(&whole, &b)), ["planted-a"]);
        assert_eq!(planted(&mut cache, &engine_at("./bin", &b)), ["planted-b"]);
        assert_eq!(planted(&mut cache, &engine_at("./bin", &a)), ["planted-a"]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(b.join("bin"), a.join("link")).unwrap();
            let engine = engine_at("./link/../bin", &a);
            assert_eq!(planted(&mut cache, &engine), ["planted-a"]);
        }
    }

    #[test]
    fn a_scan_outlives_a_new_binding_until_it_is_aged() {
        let tmp = tempfile::tempdir().unwrap();
        plant(tmp.path(), "planted");
        let engine = engine_at(tmp.path().to_str().unwrap(), tmp.path());
        let mut cache = SourceCache::new();
        assert_eq!(planted(&mut cache, &engine), ["planted"]);
        // No earlier than the scan's own stamp.
        let taken = Instant::now();

        crate::testkit::run_line(&engine, "let planted-too = ()\nlet planted = ()");
        cache.refresh_at(&engine, taken + SCAN_TTL / 2);
        assert!(cache.has_scanned());
        let (_, both) = complete("planted", 7, &cache.sources(&engine));
        assert_eq!(
            displays(&both),
            ["planted", "planted-too"],
            "one of each name"
        );

        cache.refresh_at(&engine, taken + SCAN_TTL);
        assert!(!cache.has_scanned());
    }

    #[test]
    fn variable_and_path_completion_do_not_walk_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cache = SourceCache::new();
        let engine = engine_at(tmp.path().to_str().unwrap(), tmp.path());
        cache.refresh(&engine);
        for line in ["echo $da", "ls al", "ls ./al", "ls 'al"] {
            complete(line, line.len(), &cache.sources(&engine));
            assert!(!cache.has_scanned(), "{line:?} walked PATH");
        }
    }

    // ── What is offered, and where it is spliced ────────────────────────

    /// Complete at the end of `line` where the commands are `commands`, the
    /// variables `dirs` and `data`, and the cwd holds `files`, a directory
    /// where the name ends in `/`.
    fn completed(commands: &[&str], files: &[&str], line: &str) -> (usize, Vec<Candidate>) {
        let cwd = tempfile::tempdir().unwrap();
        for file in files {
            let path = cwd.path().join(file);
            if file.ends_with('/') {
                std::fs::create_dir_all(path).unwrap();
            } else {
                std::fs::write(path, "").unwrap();
            }
        }
        let line = line.replace("CWD", &ral_core::path::shown(cwd.path()));
        let cache = SourceCache {
            shell_commands: commands.iter().map(ToString::to_string).collect(),
            variables: vec!["dirs".into(), "data".into()],
            ..SourceCache::new()
        };
        let engine = engine_at("", cwd.path());
        complete(&line, line.len(), &cache.sources(&engine))
    }

    /// Command position is nothing before the atom, or a separator; there a
    /// name is a command or a directory, and anywhere else a path.
    #[test]
    fn complete_classifies_the_atom_by_its_position() {
        let files = ["gizmo", "gdir/", "sub/", "sub/gamma"];
        for (line, start, offered) in [
            ("g", 0, &["gdir/", "git"][..]),
            ("foo | g", 6, &["gdir/", "git"]),
            ("if true { g", 10, &["gdir/", "git"]),
            ("foo; g", 5, &["gdir/", "git"]),
            ("foo g", 4, &["gdir/", "gizmo"]),
            ("ls sub/", 3, &["gamma"]),
            ("ls CWD/sub/", 3, &["gamma"]),
            // The splice is after the `$`.
            ("echo $da", 6, &["data"]),
            // The lexer refuses U+2003, and no offset may split it.
            ("\u{2003}g", 4, &[]),
        ] {
            let (at, found) = completed(&["git"], &files, line);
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
    fn complete_prefers_prefixes_and_ranks_what_is_left() {
        let commands = [
            "Foobar", "aFoobar", "foobaz", "ripgrep", "grep", "carbonic", "sorcery",
        ];
        for (needle, files, offered) in [
            ("foo", &[][..], &["Foobar", "foobaz"][..]),
            ("Foo", &[], &["Foobar"]),
            ("gr", &[], &["grep"]),
            ("rgp", &[], &["ripgrep"]),
            ("src", &[], &["sorcery"]),
            ("src", &["src/"], &["src/"]),
            ("rc", &["src/"], &["sorcery", "src/", "carbonic"]),
        ] {
            let (_, found) = completed(&commands, files, needle);
            assert_eq!(displays(&found), offered, "{needle:?} beside {files:?}");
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
            let (start, found) = completed(&[], &[file], line);
            assert_eq!((start, displays(&found)), (3, vec![file]), "{line:?}");
            assert_eq!(found[0].replacement, replacement, "{line:?}");
        }
        let (start, found) = completed(&[], &["dir/", "dir/a b"], "ls dir/a");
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
