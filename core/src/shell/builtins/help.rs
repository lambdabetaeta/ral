//! `help` prints the language and command index.
//!
//! `explain <name>` resolves one language form, user definition, builtin,
//! prelude function, or host-installed library entry to its documentation and
//! place in the shell.

use crate::authority::policy::Program;
use crate::io::ansi::{BOLD, CYAN, DIM, RESET};
use crate::path::shown;
use crate::prelude_manifest::PRELUDE_DOCS;
use crate::shell::exec::command::{Command, LookupFailure};
use crate::shell::runtime::{Binding, HandlerLookup, Settled, Shell, Value};
use crate::typecheck::builtin_type_hint;
use crate::typecheck::builtins::split_usage;
use std::fmt::{self, Write};
use std::path::PathBuf;

/// Parser forms documented by `help`. Keep in sync with `syntax::is_keyword`
/// and `LANGUAGE_CONSTANTS`.
static LANGUAGE_DOCS: &[(&str, &str)] = &[
    (
        "audit",
        "audit { body }  — run a block and return its outcome and a structured trail instead of failing. To read an exit status alone, use `passes` or `exits`.",
    ),
    (
        "case",
        "case <variant> [`tag: { |payload| body }, ...]  — run the arm matching a variant's tag.",
    ),
    (
        "else",
        "else { body }  — supply the fallback branch of an `if`.",
    ),
    (
        "elsif",
        "elsif <condition> { body }  — add another condition and branch to an `if`.",
    ),
    (
        "exits",
        "exits [<status>, ...] { body } { |status| handler }  — hand over an exit status that is an answer.\n\n\
         The handler runs only if the body fails with a listed status, each 1 to 255. Any other ending passes on. ral's own failures have 125, so a 1 is the answer of a program, or of a `fail` that says so.\n\n\
         `passes { body }` answers true or false for a test such as `grep -q`, and `tolerate [1] { body }` lets a status count as success.\n\n\
         Example:\n  exits [1] { diff old new } { |_| echo changed }",
    ),
    ("false", "false  — the Boolean false value."),
    (
        "gather",
        "gather { body }  — run a block that owns the workers spawned inside it: nothing it started outlives it.",
    ),
    (
        "grant",
        "grant [capabilities] { body }  — run a block with reduced authority.\n\n\
         A grant is `[allow: subjects, deny: subjects]`, the same subjects on both sides: `read`, `write`, `run`, `net`, `env`, `gpu`, `editor`, `shell`. `allow` is complete about each subject that it names and silent about the others, which stay as they were, as if it listed `` `any `` (`read` and `write` are one subject, the files). `deny` only takes away, and wins. Nested grants intersect, and no grant can restore authority withheld outside it. `grant [] { body }` changes nothing. Work spawned inside inherits the active grant.\n\n\
         The outer brackets are syntax, not a collection literal: write `allow` and `deny` there, with no bound bundle or spread (`grant $caps { ... }` is a parse error). Lists may be computed; a misspelled key is a static error. `[]` is the empty option set; `[:]`, an empty map, is refused. The capability fields also describe a restricted sub-environment's grant record.\n\n\
         `run` lists programs: a bare command (`name git), every tool built into ral and no host file (`bundled), one executable at a place (`cwd tools/lint), every executable under a place or selector (`dir `cwd tools, `dir `path), or `any. There is no argument filtering. The selectors are `path`, each folder of `PATH`; `system`; and what a package manager installs: `homebrew`, `macports`, `nix`, `pkgsrc`, `rustup`, `cargo`, `go`, `nvm`, `fnm`, `volta`, `pnpm`, `npm`, `bun`, `deno`, `pyenv`, `uv`, `pipx`, `poetry`, `pdm`, `pipenv`, `hatch`, `virtualenvwrapper`, `conda`, `rbenv`, `ghcup`, `cabal`, `stack`, `opam`, `elan`, `juliaup`, `sdkman`, `jdk`, `asdf`, `mise`, `dotnet`, `coursier`, `texlive`, `scoop`, `chocolatey` and `winget`.\n\n\
         `read` and `write` list places; writing also permits reading, and denying to read also denies writing and running there, while `deny: [write: …]` stops writing alone. An `allow` that names either grants no unlisted reads or writes. Places are tagged anchors: `absolute /path, `cwd relative, `home relative, `tempdir relative, `scratch relative, `gitdir relative (the repository's git directory, which linked worktrees share), and `xdg-config relative, `xdg-data relative, `xdg-cache relative, `xdg-state relative, or `xdg-bin relative. Relative anchors and symlinks are resolved when the grant begins. `deny` takes no `any for files or programs.\n\n\
         `net` and `gpu` list `any or nothing, but that an `allow` may name MCP servers in `net`: `deny: [net: [`any]]` denies child networking, `deny: [gpu: [`any]]` the GPU (Linux and macOS; Windows cannot withhold the GPU, and there it changes nothing). `allow: [net: [`mcp 'https://…']]` allows that server alone, which the host calls itself; child networking stays denied. `env` lists the names of host variables, as strings: `allow: [env: ['GITHUB_TOKEN']]`. Where `allow` names `env`, what is not listed is not there, but for the variables that every grant gives (`HOME`, `PATH`, the locale and the like), which `deny` does not take; what `within [env: …]` sets is passed on. `editor` lists verbs from `read, `write, `tui, and `shell` from `chdir, `detach, or `any. `allow: [shell: [`chdir]]` withholds `detach`.\n\n\
         Allow named commands and system executables, exclude `rm` and `.git`, and write only under `build`:\n  grant [\n    allow: [\n      read: [`cwd .],\n      write: [`cwd build],\n      run: [`name git, `name rg, `dir `system],\n      editor: [`read, `write, `tui],\n      shell: [`chdir],\n    ],\n    deny: [read: [`cwd .git], run: [`name rm], net: [`any], gpu: [`any]],\n  ] {\n    rg TODO src\n  }\n\n\
         Compute a path while keeping the key names explicit; `.` names an anchor itself:\n  let subtree = 'src'\n  grant [allow: [read: [`cwd $subtree]], deny: [net: [`any]]] {\n    from-string < \"$subtree/lib.rs\"\n  }",
    ),
    (
        "guard",
        "guard { acquire } { |resource| body } { |resource end| release }  — acquire a resource, run body, then release it however body ends.",
    ),
    (
        "if",
        "if <Bool> { body } [elsif <Bool> { body } ...] [else { body }]  — choose the first true branch.",
    ),
    (
        "let",
        "let <pattern> = <command>  — evaluate a command and bind its result for the rest of the surrounding scope.",
    ),
    (
        "return",
        "return [value]  — finish successfully with a value; without one, return `()`.",
    ),
    (
        "spawn",
        "spawn \"title\" { body }  — run a block on a worker thread and return its handle at once.",
    ),
    ("true", "true  — the Boolean true value."),
    (
        "try",
        "try { body } { |error| handler }  — recover from a failure raised while running body. For a status that is an answer, as of `grep` or `diff`, use `passes`, `tolerate` or `exits`.",
    ),
    (
        "use",
        "use <written-path>  — link a module and return a record of its public definitions.",
    ),
    (
        "within",
        "within [options] { body }  — run a block with a temporary dynamic environment.\n\n\
         Options are `dir: path`, `env: [:, NAME: 'value', ...]`, `handlers: [:, name: handler, ...]`, and `handler: catch-all`. `dir` changes the logical working directory; `env` overlays variables, each a string. Named handlers receive the command's argument list. The catch-all receives the unresolved command name and then its argument list. Options compose, and the previous dynamic environment is restored when the body finishes.\n\n\
         The outer brackets are syntax: write option names in place, with computed values such as `within [dir: $d] { ... }`. A bound option bundle or spread is a parse error; a misspelled option is a static error. `[]` names no options; `[:]`, an empty map, is refused.\n\n\
         `handlers:` is an ordinary map value: write `[:, name: handler]`, pass a bound map, or spread another map into it. Each entry is a one-argument block or a name holding one. The catch-all `handler:` is a two-argument function, written inline or bound. For a bare head with no value binding, search frames innermost-first. Each frame tries its named arm, then its catch-all unless the name is a base command such as `echo`. While an arm runs, its frame and every nearer frame are hidden. The caller's directory and environment stay in effect. `^name` bypasses handlers and runs the binary. A handler is a stub, not a sandbox.\n\n\
         Example:\n  within [\n    dir: project,\n    env: [:, MODE: test],\n    handlers: [:, notify: { |args| echo ...$args }],\n  ] {\n    notify building\n    make check\n  }",
    ),
];

/// What is written with signs, under a sign or a word that finds it.
static LANGUAGE_GUIDES: &[(&str, &str)] = &[
    (
        "redirects",
        "< file, << text, > file (atomic), >> file, >~ file (streamed), 2> file, 2>> file, 2>&1  — bind a computation's standard streams.",
    ),
    (
        "|",
        "a | b  — run both at once, the output of `a` being the input of `b`. It fails if either does, but `a` may be cut off once `b` has read enough. Bytes cross, not values: `to-json $v | jq . | from-json`.",
    ),
    (
        "?",
        "a ? b  — run `b` only if `a` failed: `cat VERSION ? echo unknown`. An `exit` is no failure. To look at the error, use `try`.",
    ),
    (
        "!",
        "!{ body }, !$f  — run a block where a value is wanted: `echo \"today is !{date +%F}\"`, `[count: !{length $xs}]`. Negation is `not`: `$[not !{exists f}]`.",
    ),
    (
        "$",
        "$name, $(name), $[expression]  — a bound value; the same inside a longer word in double quotes, `\"$(name)-old\"`; arithmetic, comparison, `&&`, `||` and `not`, in which bare digits are a number: `$[$n * 2 > 10]`.",
    ),
    (
        "^",
        "^name args  — run the program `name` itself, past any binding, handler or builtin of that name. It also runs what a quoted path names: `^'./my tools/x'`, `^\"$dir/x\"`.",
    ),
    (
        "...",
        "...$xs  — put the elements of a list in place, among arguments or in a list, or the entries of a map in a map: `ls ...!{glob '*.txt'}`, `[...$xs, last]`. In a pattern it takes the rest: `let [first, ...rest] = $xs`.",
    ),
];

/// A checked `let` installs its generalised scheme beside the value, so a
/// definition's most general type reads straight off its binding — the baked
/// prelude's `Bind` nodes carry theirs too.  `None` without a binding.
fn scheme_of(binding: Option<&Binding>) -> Option<String> {
    binding?.scheme.as_deref().map(ToString::to_string)
}

fn prelude_doc(name: &str) -> Option<&'static str> {
    PRELUDE_DOCS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|&(_, doc)| doc)
}

fn doc_in(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    table.iter().find(|(n, _)| *n == name).map(|&(_, doc)| doc)
}

/// The documented prelude function names.  An embedding host folds these into
/// its own command index beside [`Shell::builtin_names`].
pub fn prelude_names() -> Vec<&'static str> {
    PRELUDE_DOCS.iter().map(|&(name, _)| name).collect()
}

fn by_name<'a>(mut rows: Vec<(&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
    rows.sort_unstable_by_key(|&(name, _)| name);
    rows
}

/// Every documented registry, in `help`'s print order: language syntax, the
/// builtin manifest, the prelude, then whatever a host installed with
/// [`Runtime::install_library_docs`](crate::shell::runtime::Runtime::install_library_docs)
/// — which is empty until one does.  `explain`'s fallback
/// search sweeps the same four.
///
/// A leading `_` marks a name internal: it is kept out of the index and out
/// of the search, though `explain` named it exactly still answers.
fn registries(shell: &Shell) -> [(&'static str, Vec<(&str, &str)>); 4] {
    [
        (
            "Language",
            by_name(
                LANGUAGE_DOCS
                    .iter()
                    .chain(LANGUAGE_GUIDES)
                    .copied()
                    .collect(),
            ),
        ),
        (
            "Builtins",
            by_name(
                shell
                    .builtin_names()
                    .filter(|name| !name.starts_with('_'))
                    .filter_map(|name| {
                        shell
                            .lookup_builtin(name)
                            .map(|entry| (name, entry.decl.doc))
                    })
                    .collect(),
            ),
        ),
        // `build.rs` emits these name-sorted.
        (
            "Prelude",
            PRELUDE_DOCS
                .iter()
                .copied()
                .filter(|(name, _)| !name.starts_with('_'))
                .collect(),
        ),
        (
            "Library",
            by_name(
                shell
                    .session
                    .runtime
                    .library_docs
                    .iter()
                    .map(|(name, doc)| (name.as_str(), doc.as_str()))
                    .collect(),
            ),
        ),
    ]
}

/// The palette for one render, every field empty when color is off.
#[derive(Clone, Copy)]
struct Colors {
    bold: &'static str,
    cyan: &'static str,
    dim: &'static str,
    reset: &'static str,
}

impl Colors {
    fn current(shell: &Shell) -> Self {
        if shell.dynamic.control.io.stdout.takes_color() {
            Self {
                bold: BOLD,
                cyan: CYAN,
                dim: DIM,
                reset: RESET,
            }
        } else {
            Self {
                bold: "",
                cyan: "",
                dim: "",
                reset: "",
            }
        }
    }
}

/// The lead paragraph of a doc: everything before the first blank line, as
/// `build.rs` already scrapes the prelude's.
fn lead_paragraph(doc: &str) -> &str {
    doc.split_once("\n\n").map_or(doc, |(head, _)| head)
}

/// One `explain` entry: a readable guide, then labelled facts about the name.
fn fmt_entry(
    name: &str,
    origin: Option<&str>,
    doc: Option<&str>,
    facts: &[(&str, String)],
    Colors {
        bold,
        cyan,
        dim,
        reset,
    }: Colors,
) -> String {
    let mut out = format!("{bold}{name}{reset}");
    if let Some(origin) = origin {
        let _ = write!(out, " {dim}·{reset} {cyan}{origin}{reset}");
    }
    out.push('\n');
    let (usage, description) = doc.map_or((None, None), |doc| {
        split_usage(doc).map_or((None, Some(doc)), |(head, body)| {
            (Some(("usage", head)), Some(body))
        })
    });
    if let Some(description) = description {
        let _ = writeln!(out, "  {}", description.replace('\n', "\n  "));
    }
    for (i, (label, value)) in usage
        .into_iter()
        .chain(facts.iter().map(|(label, value)| (*label, value.as_str())))
        .enumerate()
    {
        if i == 0 && doc.is_some() {
            out.push('\n');
        }
        let _ = writeln!(out, "  {dim}{label:7}{reset} {value}");
    }
    out.push('\n');
    out
}

/// One row of the `help` index.
fn fmt_line(
    name: &str,
    doc: &str,
    Colors {
        cyan, dim, reset, ..
    }: Colors,
) -> String {
    let summary = lead_paragraph(doc);
    match summary.strip_prefix(name) {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => {
            format!("  {cyan}{name}{reset}{rest}\n")
        }
        _ => format!("  {cyan}{name}{reset} {dim}—{reset} {summary}\n"),
    }
}

pub(super) fn builtin_help(_args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let colors = Colors::current(shell);
    let Colors {
        bold, dim, reset, ..
    } = colors;

    let index = registries(shell)
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .fold(String::new(), |mut index, (heading, rows)| {
            let _ = writeln!(index, "{bold}{heading}:{reset}");
            index.extend(rows.iter().map(|&(name, doc)| fmt_line(name, doc, colors)));
            index
        });
    let out = format!(
        "{index}{dim}──{reset}\n\
         {dim}Use `explain <name>` for a name's whole doc, type when applicable, source, and shadowing details.{reset}\n"
    );

    shell.write_stdout(out.as_bytes())?;
    Ok(Value::UNIT)
}

pub(super) fn builtin_explain(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let out = explanation(&args[0].to_string(), shell, Colors::current(shell));
    shell.write_stdout(out.as_bytes())?;
    Ok(Value::UNIT)
}

/// Print the resolved entry, omitting unavailable facts. If no entry resolves,
/// search the whole index.
fn explanation(name: &str, shell: &Shell, colors: Colors) -> String {
    let syntax = |doc| fmt_entry(name, Some("language syntax"), Some(doc), &[], colors);
    if let Some(doc) = doc_in(LANGUAGE_DOCS, name) {
        return syntax(doc);
    }
    let sites = locate_all(name, shell);
    let (doc, ty) = documented(name, sites.first(), shell);
    if sites.is_empty() && doc.is_none() && ty.is_none() {
        // A guide's name is no reserved word: it comes only where nothing does.
        return doc_in(LANGUAGE_GUIDES, name).map_or_else(|| search(name, shell, colors), syntax);
    }
    let origin = sites.first().map(|site| match site {
        Where::DeniedByGrant(_) => "denied by grant".to_owned(),
        _ => site.to_string(),
    });
    let mut facts: Vec<_> = ty.map(|ty| ("type", ty)).into_iter().collect();
    if let Some(Where::DeniedByGrant(at)) = sites.first() {
        facts.push(("path", at.clone()));
    }
    if let [_, shadowed @ ..] = sites.as_slice()
        && !shadowed.is_empty()
    {
        let names: Vec<String> = shadowed.iter().map(Where::to_string).collect();
        facts.push(("shadows", names.join(", ")));
    }
    fmt_entry(name, origin.as_deref(), doc.as_deref(), &facts, colors)
}

/// The doc and type held by the registry that owns `name`.
///
/// Session bindings use the library docs. Other bindings search the documented
/// registries, so a handler over a native inherits the native's doc.
fn documented(name: &str, site: Option<&Where>, shell: &Shell) -> (Option<String>, Option<String>) {
    let manifest = || builtin_type_hint(shell.session.runtime.builtins.manifest(), name);
    let library_doc = || shell.session.runtime.library_docs.get(name).cloned();

    if matches!(site, Some(Where::Session)) {
        return (library_doc(), scheme_of(shell.env.binding(name)));
    }
    shell
        .lookup_builtin(name)
        .map(|entry| (Some(entry.decl.doc.to_owned()), manifest()))
        .or_else(|| {
            prelude_doc(name).map(|doc| {
                let ty = scheme_of(shell.sig().prelude_binding(name)).or_else(manifest);
                (Some(doc.to_owned()), ty)
            })
        })
        .or_else(|| library_doc().map(|doc| (Some(doc), manifest())))
        .unwrap_or_default()
}

/// The fallback `explain` runs when no registry knows the name: every
/// documented entry whose name matches, as `help`'s one-line rows.
fn search(pattern: &str, shell: &Shell, colors: Colors) -> String {
    let matches = matcher(pattern);
    let hits: String = registries(shell)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .filter(|&(name, _)| matches(name))
        .map(|(name, doc)| fmt_line(name, doc, colors))
        .collect();
    if hits.is_empty() {
        format!("explain: {pattern}: not found\n")
    } else {
        hits
    }
}

/// Match the index with a case-insensitive regex, falling back to a substring
/// match for invalid patterns.
fn matcher(pattern: &str) -> impl Fn(&str) -> bool {
    let regex = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .ok();
    let lowered = pattern.to_lowercase();
    move |name| match &regex {
        Some(regex) => regex.is_match(name),
        None => name.to_lowercase().contains(&lowered),
    }
}

/// The runtime resolution used for `explain`'s source line and doc lookup.
enum Where {
    Session,
    Prelude,
    Handler,
    ArgvBuiltin,
    Builtin,
    Bundled,
    Path(PathBuf),
    DeniedByGrant(String),
}

impl fmt::Display for Where {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session => f.write_str("session"),
            Self::Prelude => f.write_str("prelude"),
            Self::Handler => f.write_str("handler"),
            Self::ArgvBuiltin | Self::Builtin => f.write_str("builtin"),
            Self::Bundled => f.write_str("bundled"),
            Self::Path(path) => write!(f, "{}", shown(path)),
            Self::DeniedByGrant(at) => write!(f, "denied by grant ({at})"),
        }
    }
}

/// Every registry holding `name`, in the order the runtime resolves it: the
/// first is what runs, the rest are shadowed.
///
/// Bare-head order (`resolve::Resolution::of`'s): session, prelude, the value
/// half of the manifest (a native — the env hit), then the handler stack, then
/// `PATH`.  A native's own arm is unreachable from any bare head or `^` (A-1′),
/// so it reports as `builtin`, and an arm stacked over it reports separately,
/// under `shadows`.
fn locate_all(name: &str, shell: &Shell) -> Vec<Where> {
    let mut sites = Vec::new();
    if shell.env.binding(name).is_some() {
        sites.push(Where::Session);
    }
    if shell.sig().prelude_binding(name).is_some() {
        sites.push(Where::Prelude);
    }
    if shell
        .session
        .runtime
        .builtins
        .manifest()
        .value(name)
        .is_some()
    {
        sites.push(Where::Builtin);
    }
    // A path reaches no handler, not even a catch-all.
    let stacked = (!crate::path::names_a_path(name))
        .then(|| shell.lookup_handler(name))
        .flatten()
        .map(|found| match found {
            HandlerLookup::Arm { .. } => Where::Handler,
            HandlerLookup::ArgvBuiltin(..) => Where::ArgvBuiltin,
        });
    let found_argv_builtin = matches!(stacked, Some(Where::ArgvBuiltin));
    sites.extend(stacked);
    // Include argv builtins shadowed by a handler.
    if !found_argv_builtin && shell.session.runtime.builtins.argv_builtin(name).is_some() {
        sites.push(Where::Builtin);
    }
    match Command::find(name, shell).state() {
        Ok(admitted) => sites.push(match admitted.program() {
            Program::File { arg0, .. } => Where::Path(arg0.clone()),
            Program::Tool(_) => Where::Bundled,
        }),
        Err(LookupFailure::Missing(_)) => {}
        Err(LookupFailure::Refused { at, .. }) => sites.push(Where::DeniedByGrant(at.clone())),
    }
    sites
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// A candidate the grant withholds is named whether or not it exists, by
    /// its name on `PATH` and by its path.
    #[test]
    fn explain_names_a_refused_candidate_whether_or_not_it_exists() {
        use crate::authority::grant::value::{Grant, Side, listed};
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::test_helper::real(tmp.path());
        let dir = root.as_path().join("withheld");
        let name = "ral-explain-probe.exe";
        let at = shown(dir.join(name));
        let mut shell = crate::test_helper::core_shell();
        shell
            .ambient_mut()
            .set_env_var("PATH", shown(&dir))
            .unwrap();
        for name in [name, &at] {
            assert!(
                locate_all(name, &shell).is_empty(),
                "{name}: ungranted and absent"
            );
        }
        let layer = crate::test_helper::layer(Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            ..Grant::default()
        });
        shell.with_layer(layer, |shell| {
            for present in [false, true] {
                if present {
                    std::fs::create_dir(&dir).unwrap();
                    std::fs::write(&at, "").unwrap();
                }
                for name in [name, &at] {
                    let sites = locate_all(name, shell);
                    assert!(
                        matches!(sites.as_slice(), [Where::DeniedByGrant(found)] if found == &at),
                        "{name}: present={present}"
                    );
                }
            }
        });
    }

    /// §6: a path consults no handler.
    #[cfg(unix)]
    #[test]
    fn explain_looks_no_path_up_among_the_handlers() {
        let run = crate::protocol::Run::captured(
            "within [handler: { |_ _| return () }] { explain /bin/sh }",
            crate::source::SourceOrigin::named("<explain>"),
        );
        let mut shell = crate::test_helper::core_shell();
        let crate::shell::run::RunReport::Ran { captured, .. } = shell.run(run) else {
            panic!("did not run")
        };
        let said = String::from_utf8(captured.expect("a captured run").stdout.bytes).unwrap();
        assert!(said.starts_with("/bin/sh · /bin/sh"), "{said}");
    }

    #[cfg(feature = "coreutils")]
    #[test]
    fn a_bundled_tool_is_explained_after_the_native_that_shadows_it() {
        let shell = crate::test_helper::core_shell();
        assert!(matches!(locate_all("wc", &shell)[..], [Where::Bundled]));
        assert!(matches!(
            locate_all("env", &shell)[..],
            [Where::Builtin, Where::Bundled]
        ));
    }

    /// A guide's name is no reserved word, so a binding of it comes first.
    #[test]
    fn explain_tells_of_a_binding_before_the_guide_of_its_name() {
        let explained = |src: &str| {
            let run = crate::protocol::Run::captured(
                src,
                crate::source::SourceOrigin::named("<explain>"),
            );
            let mut shell = crate::test_helper::core_shell();
            let crate::shell::run::RunReport::Ran { captured, .. } = shell.run(run) else {
                panic!("{src}: did not run")
            };
            String::from_utf8(captured.expect("a captured run").stdout.bytes).unwrap()
        };
        let bare = explained("explain redirects");
        assert!(bare.contains("language syntax"), "{bare}");
        let bound = explained("let redirects = $[5]; explain redirects");
        assert!(
            !bound.contains("language syntax") && bound.contains("Int"),
            "{bound}"
        );
    }

    #[test]
    fn language_docs_cover_every_keyword_and_constant() {
        let constants = crate::typecheck::builtins::LANGUAGE_CONSTANTS;
        let mut expected: Vec<&str> = crate::syntax::CONTROL_OPERATORS.into_iter().collect();
        expected.extend(crate::syntax::FLOW_KEYWORDS);
        expected.extend(constants);
        expected.sort_unstable();
        let documented: Vec<&str> = LANGUAGE_DOCS.iter().map(|&(name, _)| name).collect();
        assert_eq!(documented, expected);
    }

    /// `build.rs` joins a doc's wrapped lines.
    #[test]
    fn a_wrapped_prelude_doc_is_joined() {
        let doc = prelude_doc("extension").expect("extension has a doc comment");
        assert!(
            doc.starts_with("The extension of a path's last component"),
            "{doc:?}"
        );
        assert!(
            doc.contains("`a.tar.gz` has `` `some 'gz'``, while"),
            "{doc:?}"
        );
    }

    /// `help` lists the lead paragraph of what a host installed, under a
    /// heading a bare shell lacks; `explain` prints the whole doc.
    #[test]
    fn a_hosts_library_docs_are_summarised_by_help_and_printed_by_explain() {
        let help = |shell: &mut Shell| {
            let (sink, written) = crate::io::new_buffer();
            shell.control_mut().io_mut().stdout = sink;
            builtin_help(&[], shell).expect("a buffer sink cannot fail");
            String::from_utf8(written.take().bytes).unwrap()
        };
        assert!(!help(&mut crate::test_helper::core_shell()).contains("Library:"));

        let full = "frob the widget.\n\nHandle with care.";
        let mut runtime = crate::test_helper::core_runtime();
        runtime.install_library_docs(vec![("frob".into(), full.into())]);
        let mut shell = Shell::fresh(runtime.into(), crate::test_helper::process_cwd(), true);
        let index = help(&mut shell);
        let (_, library) = index.split_once("Library:").expect("a Library section");
        assert!(
            library.contains("frob the widget.") && !library.contains("care"),
            "{library}"
        );
        assert_eq!(documented("frob", None, &shell).0.as_deref(), Some(full));
    }
}
