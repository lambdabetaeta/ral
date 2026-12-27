//! Glob patterns: a regular language over the names beneath a literal head,
//! run along the walk as an automaton ([`Filter`]).
//!
//! A pattern is lexed as a path is ([`parse_bytes`]).  Its head and the names
//! before the first wildcard are a path, kept as written and resolved as any
//! path is: a cwd is never pattern syntax.  Past it,
//! names are matched as listed, a literal one byte for byte.  A head the
//! lexer reads whole (exact verbatim, device, malformed) is the pattern
//! entire.  A name the pattern follows with a separator is a directory: a
//! trailing one, or one before a `**` that matches nothing, asks for one.
//!
//! A wildcard matches no hidden name, unless the pattern writes the leading
//! dot or takes [`hidden_too`](Glob::hidden_too).  `**` never passes beneath
//! a link; a literal name, or a link another step takes, does.

use super::{Filter, Walk, WalkEntry, hidden};
use crate::fact::GlobFailure;
use crate::path::lex::{names_a_dir, parse_bytes};
use crate::path::{EntryName, Kind, LexicalPath, PathRules, Stat};
use globset::{GlobBuilder, GlobMatcher};
use regex::bytes::{Regex, RegexBuilder};
use regex_syntax::ast::{Ast, parse::Parser};
use std::ffi::OsStr;

enum Step {
    Literal(String),
    Wild(Wildcard),
    /// `**`: zero or more names.
    Any,
}

struct Wildcard {
    whole: GlobMatcher,
    /// Those of its alternatives that write a leading dot.
    dotted: Option<Regex>,
}

impl Wildcard {
    fn matches(&self, name: &OsStr, hidden: bool) -> bool {
        if hidden {
            (self.dotted.as_ref()).is_some_and(|dotted| dotted.is_match(name.as_encoded_bytes()))
        } else {
            self.whole.is_match(name)
        }
    }
}

/// How an entry matches: not at all, by its name, or as a directory, which
/// a separator after its name asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Match {
    No,
    Name,
    Dir,
}

pub(crate) struct Glob {
    /// The head and the names before the first wildcard, as written.
    prefix: String,
    /// The names up to the first wildcard that does not match its own
    /// spelling, as written.
    unmatched: Option<String>,
    steps: Vec<Step>,
    /// Spelled with a trailing separator: every match is a directory.
    dirs_only: bool,
    /// Wildcards match hidden names as any other.
    hidden_too: bool,
}

impl Glob {
    /// `raw` compiled as written, before anything resolves its prefix.
    ///
    /// # Errors
    /// An invalid wildcard, or `..` after a wildcard, which no walked name is.
    pub(crate) fn parse(raw: &str) -> Result<Self, GlobFailure> {
        let head = parse_bytes(raw.as_bytes(), PathRules::HOST).head_len;
        let (mut prefix, mut unmatched, mut steps) = (head, None, Vec::new());
        for (end, name) in names(raw, head) {
            match name {
                "" => {}
                _ if steps.is_empty() && !is_wild(name) => prefix = end,
                "." => {}
                ".." => return Err(GlobFailure::ParentAfterWildcard),
                _ => {
                    let step = compile(name)?;
                    if matches!(&step, Step::Wild(wildcard) if !wildcard.whole.is_match(name)) {
                        unmatched.get_or_insert_with(|| raw[..end].to_owned());
                    }
                    steps.push(step);
                }
            }
        }
        Ok(Self {
            prefix: raw[..prefix].to_owned(),
            unmatched,
            steps,
            dirs_only: names_a_dir(raw.as_ref()),
            hidden_too: false,
        })
    }

    /// The same pattern, its wildcards matching hidden names as any other.
    pub(crate) fn hidden_too(self, hidden_too: bool) -> Self {
        Self { hidden_too, ..self }
    }

    /// The literal head: a path, the spelling of the walk's root.
    pub(crate) fn prefix(&self) -> &str {
        &self.prefix
    }

    /// A path that the pattern begins by spelling and does not match: `c[1]`
    /// of `c[1]/*`.
    pub(crate) fn unmatched_path(&self) -> Option<&str> {
        self.unmatched.as_deref()
    }

    /// The walk over the candidates beneath `root`, the prefix resolved,
    /// entering only directories a match can lie beneath.
    pub(crate) fn walk(&self, root: &LexicalPath) -> Walk<&Self> {
        Walk::all(root).follow_links().filter(self)
    }

    /// Whether `entry`, which a walk this glob filtered yielded and could
    /// read, matches: beneath the root, by yielding; the root only where the
    /// prefix spells it.
    pub(crate) fn matches(&self, entry: &WalkEntry) -> bool {
        entry.depth() > 0 || (!self.prefix.is_empty() && self.yields(&self.root(), entry.is_dir()))
    }

    /// How a name matches that last took step `last`, if any, and left the
    /// steps `at`.
    fn verdict(&self, last: Option<usize>, at: &[usize]) -> Match {
        let len = self.steps.len();
        let matched = if last.map_or(len == 0, |i| i + 1 == len) {
            Match::Name
        } else if at.contains(&len) {
            Match::Dir
        } else {
            Match::No
        };
        if self.dirs_only && matched == Match::Name {
            Match::Dir
        } else {
            matched
        }
    }

    /// How `name` matches past the steps `at`, and the steps it leaves,
    /// closed under `**` matching nothing; `**` takes `name` only where `any`.
    fn past(&self, at: &[usize], name: &EntryName, hidden: bool, any: bool) -> (Match, Vec<usize>) {
        let name = name.as_os_str();
        let taken: Vec<(usize, usize)> = (at.iter())
            .filter_map(|&i| match self.steps.get(i)? {
                Step::Literal(literal) => (name == literal.as_str()).then_some((i, i + 1)),
                Step::Wild(m) => m.matches(name, hidden).then_some((i, i + 1)),
                Step::Any => (any && !hidden).then_some((i, i)),
            })
            .collect();
        let left = self.close(taken.iter().map(|&(_, next)| next));
        let last = taken.iter().map(|&(i, _)| i).max();
        (self.verdict(last, &left), left)
    }

    fn close(&self, states: impl IntoIterator<Item = usize>) -> Vec<usize> {
        let mut closed: Vec<usize> = states
            .into_iter()
            .flat_map(|i| {
                std::iter::successors(Some(i), |&j| {
                    matches!(self.steps.get(j), Some(Step::Any)).then_some(j + 1)
                })
            })
            .collect();
        closed.sort_unstable();
        closed.dedup();
        closed
    }

    /// Whether a name beneath can take a step from `at`.
    fn continues(&self, at: &[usize]) -> bool {
        at.iter().any(|&i| i < self.steps.len())
    }
}

/// The state is how the entry matches, and the steps a name beneath it may
/// take: past a link, none that `**` took it by.
impl Filter for &Glob {
    type State = (Match, Vec<usize>);

    fn root(&self) -> Self::State {
        let at = self.close([0]);
        (self.verdict(None, &at), at)
    }

    fn step(
        &self,
        (_, at): &Self::State,
        name: &EntryName,
        stat: Option<&Stat>,
    ) -> Option<Self::State> {
        let hidden = !self.hidden_too && hidden(name, stat);
        let link = stat.is_some_and(|stat| stat.kind == Kind::Symlink);
        let (matched, onward) = self.past(at, name, hidden, true);
        let onward = if link {
            self.past(at, name, hidden, false).1
        } else {
            onward
        };
        (matched != Match::No || self.continues(&onward)).then_some((matched, onward))
    }

    fn yields(&self, (matched, _): &Self::State, is_dir: bool) -> bool {
        *matched == Match::Name || (*matched == Match::Dir && is_dir)
    }

    fn enters(&self, (_, at): &Self::State) -> bool {
        self.continues(at)
    }
}

/// The names of `raw` past byte `from`, each with the offset it ends at.
fn names(raw: &str, from: usize) -> impl Iterator<Item = (usize, &str)> {
    (raw[from..].split(|c| PathRules::HOST.is_separator(c))).scan(from, |at, name| {
        let end = *at + name.len();
        *at = end + 1;
        Some((end, name))
    })
}

fn is_wild(name: &str) -> bool {
    name.contains(['*', '?', '[', '{'])
}

fn compile(name: &str) -> Result<Step, GlobFailure> {
    if !is_wild(name) {
        return Ok(Step::Literal(name.to_owned()));
    }
    if name == "**" {
        return Ok(Step::Any);
    }
    let refused = |detail| GlobFailure::Syntax {
        component: name.into(),
        detail,
    };
    let glob = (GlobBuilder::new(name).backslash_escape(false).build())
        .map_err(|error| refused(error.kind().to_string()))?;
    let ast = (Parser::new().parse(glob.regex())).map_err(|e| refused(e.kind().to_string()))?;
    let regex = |ast: Ast| (RegexBuilder::new(&ast.to_string()).dot_matches_new_line(true)).build();
    let dotted = (dotted(ast).map(regex).transpose()).map_err(|e| refused(e.to_string()))?;
    Ok(Step::Wild(Wildcard {
        whole: glob.compile_matcher(),
        dotted,
    }))
}

/// `ast` without the alternatives that do not begin by writing a dot.
fn dotted(mut ast: Ast) -> Option<Ast> {
    match &mut ast {
        Ast::Literal(literal) => return (literal.c == '.').then_some(ast),
        Ast::Group(group) => *group.ast = dotted((*group.ast).clone())?,
        Ast::Alternation(either) => {
            either.asts = either.asts.drain(..).filter_map(dotted).collect();
            if either.asts.is_empty() {
                return None;
            }
        }
        Ast::Concat(concat) => {
            let first = (concat.asts.iter_mut())
                .find(|ast| !matches!(ast, Ast::Flags(_) | Ast::Assertion(_)))?;
            *first = dotted(first.clone())?;
        }
        _ => return None,
    }
    Some(ast)
}

#[cfg(test)]
mod tests {
    use super::{Glob, GlobFailure, Step, compile};

    fn rooted(rest: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\{}", rest.replace('/', r"\"))
        } else {
            format!("/{rest}")
        }
    }

    /// The prefix is the pattern's text up to its last literal name, as
    /// written: no cwd or expansion is in it, and nothing is re-spelled.
    #[test]
    fn the_prefix_is_the_literal_head_as_written() {
        for (raw, prefix, steps, dirs_only) in [
            ("*.txt", "", 1, false),
            ("./src//sub/*.rs", "./src//sub", 1, false),
            ("~/x/[ab]/*", "~/x", 2, false),
            ("xdg:config/*.toml", "xdg:config", 1, false),
            ("a/../b/**/c", "a/../b", 2, false),
            ("cwd[1]/x", "", 2, false),
            ("src", "src", 0, false),
            ("src/", "src", 0, true),
            ("*/", "", 1, true),
            ("*/./x", "", 2, false),
        ] {
            let glob = Glob::parse(raw).unwrap();
            assert_eq!(
                (glob.prefix(), glob.steps.len(), glob.dirs_only),
                (prefix, steps, dirs_only),
                "{raw}"
            );
        }
        let absolute = rooted("a/b/*");
        let glob = Glob::parse(&absolute).unwrap();
        assert_eq!(glob.prefix(), &absolute[..absolute.len() - 2]);
    }

    /// A head the lexer reads whole is no pattern; a drive past the head is
    /// a name, never a root to re-root onto.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_head_is_literal_and_a_drive_name_does_not_reroot() {
        let glob = Glob::parse(r"\\?\C:\work\*.txt").unwrap();
        assert_eq!((glob.prefix(), glob.steps.len()), (r"\\?\C:\work\*.txt", 0));
        assert_eq!(Glob::parse("a/C:/b/*").unwrap().prefix(), "a/C:/b");
    }

    #[test]
    fn a_parent_after_a_wildcard_is_refused() {
        assert!(matches!(
            Glob::parse("*/../x"),
            Err(GlobFailure::ParentAfterWildcard)
        ));
        assert!(Glob::parse("../x").is_ok());
        assert!(Glob::parse("a/../*").is_ok());
    }

    #[test]
    fn a_path_the_pattern_spells_but_does_not_match_is_found() {
        for (raw, unmatched) in [
            ("c[1]/*", Some("c[1]")),
            ("./a/{x,y}//z", Some("./a/{x,y}")),
            ("a*/c[1]/[2]", Some("a*/c[1]")),
            ("x/[id].tsx", Some("x/[id].tsx")),
            ("**/[id]/x", Some("**/[id]")),
            ("**/*?/x*", None),
            ("{c[1]}/*", Some("{c[1]}")),
            ("src/x", None),
        ] {
            let glob = Glob::parse(raw).unwrap();
            assert_eq!(glob.unmatched_path(), unmatched, "{raw}");
        }
    }

    #[test]
    fn a_wildcard_nested_too_deep_is_refused() {
        let deep = format!("{}z{}", "{x,a".repeat(90), "}".repeat(90));
        assert!(Glob::parse(&deep).is_err());
    }

    #[test]
    fn a_wildcard_matches_a_leading_dot_that_the_pattern_writes() {
        for (pattern, name, matches) in [
            (".e*", ".env", true),
            (".*", ".env", true),
            ("{.env,x}", ".env", true),
            ("{.env,*}", ".env", true),
            ("{.env,*}", ".git", false),
            ("{{[,}],.g*},x}t", ".git", true),
            ("{[!!],.env}", ".env", true),
            ("{[[:digit:],.*,],*}", ".git", false),
            (".{e,g}*", ".git", true),
            (".*", ".a\nb", true),
            ("{,.}env", ".env", true),
            ("*", ".env", false),
            ("?env", ".env", false),
            ("[.]env", ".env", false),
            ("{a,b}.env", ".env", false),
        ] {
            let Step::Wild(wildcard) = compile(pattern).unwrap() else {
                panic!("{pattern} is a wildcard")
            };
            assert_eq!(
                wildcard.matches(name.as_ref(), true),
                matches,
                "{pattern} {name}"
            );
        }
    }
}
