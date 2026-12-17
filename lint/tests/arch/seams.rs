//! Architecture token guards for the host/core seams.
//!
//! [[decisions/260618_run-turn-is-host-api]] makes the run entry
//! (`Shell::run`) / `RunRequest` / `RunReport` the only host-facing
//! evaluation seam. These scans hold three lexical consequences of that
//! boundary:
//!
//!   - `ral_core` names no async runtime — tokio never enters core; the seam
//!     is a synchronous `EventSink` taking a `Value`, and the host owns its
//!     concurrency model.
//!   - host crates (`ral`, `exarch`) name no `arm_lifetime` — a host states a
//!     wall clock in its `RunRequest` and core arms the process lifetime
//!     from it, so no host reaches past it into core's reaper to time a
//!     run by hand.
//!   - `ral_core` names no host builtin or `$EXARCH_` variable — host builtins
//!     live in `ral` and `exarch` and attach their own hints via
//!     `Error::with_hint`, so core never string-matches a host builtin name or
//!     host environment variable.
//!
//! This test file lives under `lint/tests/`, outside every scanned `src/`
//! tree, so it never matches itself.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use ral_lint::{
    is_colon2, parse_production, parse_production_str, production_files, production_tokens,
    shown_path, workspace_root,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::visit::Visit;

/// Every 1-based line in `tokens` carrying an identifier equal to `needle`.
fn ident_lines(tokens: TokenStream, needle: &str) -> Vec<usize> {
    fn go(tokens: TokenStream, needle: &str, out: &mut Vec<usize>) {
        for tt in tokens {
            match tt {
                TokenTree::Ident(id) if id == needle => out.push(id.span().start().line),
                TokenTree::Group(g) => go(g.stream(), needle, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(tokens, needle, &mut out);
    out
}

/// Production source files reachable from `<crate_dir>/src/lib.rs` and/or
/// `<crate_dir>/src/main.rs`.
fn crate_production_files(crate_dir: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    let mut found_root = false;
    for entry in ["src/lib.rs", "src/main.rs"] {
        let crate_root = crate_dir.join(entry);
        if crate_root.is_file() {
            found_root = true;
            files.extend(production_files(&crate_root).into_iter().map(|(_, f)| f));
        }
    }
    assert!(
        found_root,
        "no crate root (`src/lib.rs` or `src/main.rs`) under {}",
        crate_dir.display()
    );
    files
}

/// Collect `path:line` for every production identifier equal to `needle` in
/// crate `<root>/<crate_name>`.
fn scan(crate_name: &str, needle: &str) -> Vec<String> {
    let root = workspace_root();
    let mut sites = Vec::new();
    for file in crate_production_files(&root.join(crate_name)) {
        let shown = shown_path(&root, &file);
        let tokens = production_tokens(&parse_production(&file));
        for line in ident_lines(tokens, needle) {
            sites.push(format!("  {shown}:{line}"));
        }
    }
    sites
}

/// Assert no production `.rs` file in crate `<root>/<crate_name>` contains an
/// identifier equal to `needle`; on failure, list the offending sites.
fn assert_absent(crate_name: &str, needle: &str) {
    let sites = scan(crate_name, needle);
    assert!(
        sites.is_empty(),
        "`{needle}` must not appear in `{crate_name}` (run-turn-is-host-api cutover):\n{}",
        sites.join("\n"),
    );
}

/// The host-loop ADR's invariant: tokio never enters `ral_core`. The seam is
/// a synchronous `EventSink`; the host owns the runtime. `tokio` is the
/// decisive token — banning it transitively bans `tokio::select!`,
/// `tokio::sync::mpsc`, and `tokio::task::spawn_blocking`, the three the ADR
/// lists. Bare `mpsc`/`select` are *not* banned: core's structured
/// concurrency (`spawn`/`await`) is built on `std::sync::mpsc`, and "select"
/// occurs in sandbox path names — neither is the async runtime.
#[test]
fn ral_core_names_no_async_runtime() {
    assert_absent("core", "tokio");
    assert_absent("core", "spawn_blocking");
}

/// Hosts are request suppliers: they build a `RunRequest`, call the run entry,
/// and render a `RunReport`. A run's wall clock rides the request, and the
/// core arms the process lifetime from it — so `arm_lifetime`, which core
/// exports for its own use, must never be reached from a host.
#[test]
fn hosts_do_not_arm_process_lifetimes() {
    for host in ["ral", "exarch", "desktop", "synod", "exarch-gui"] {
        assert_absent(host, "arm_lifetime");
    }
}

// ── Host builtins & `$EXARCH_` isolation ──────────────────────────────

const HOST_BUILTIN_CRATES: [&str; 2] = ["ral", "exarch"];

const BUILTIN_CTORS: [&str; 3] = ["new", "boundary", "base_frame"];

const SENTINEL_HOST_BUILTINS: [&str; 7] = [
    "exarch-agents",
    "exarch-pins",
    "exarch-transcript",
    "view-text",
    "_ed-state",
    "_external-editor",
    "_ral-boot",
];

const EXARCH_ENV_PREFIX: &str = "$EXARCH_";

const MAX_CONST_DEPTH: usize = 8;

/// If `path` names `BuiltinEntry::{new, boundary, base_frame}` (bare or
/// qualified), return the 1-based line of the constructor identifier.
fn builtin_entry_ctor_line(path: &syn::Path) -> Option<usize> {
    let mut segs = path.segments.iter().rev();
    let ctor = segs.next()?;
    let ty = segs.next()?;
    if ty.ident == "BuiltinEntry" && BUILTIN_CTORS.iter().any(|&name| ctor.ident == name) {
        Some(ctor.ident.span().start().line)
    } else {
        None
    }
}

/// Whether `path` wraps a string expression as a `Cow` or `String`
/// (`Cow::{Borrowed, Owned, from}`, `String::from`, or bare `Borrowed`).
fn is_str_wrapper_ctor(path: &syn::Path) -> bool {
    let mut segs = path.segments.iter().rev();
    let Some(last) = segs.next() else {
        return false;
    };
    match segs.next() {
        Some(prev) => {
            (prev.ident == "Cow"
                && ["Borrowed", "Owned", "from"]
                    .iter()
                    .any(|&m| last.ident == m))
                || (prev.ident == "String" && last.ident == "from")
        }
        None => last.ident == "Borrowed",
    }
}

fn consts_in_items(items: &[syn::Item]) -> BTreeMap<String, &syn::Expr> {
    items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Const(c) => Some((c.ident.to_string(), c.expr.as_ref())),
            _ => None,
        })
        .collect()
}

fn consts_in_stmts(stmts: &[syn::Stmt]) -> BTreeMap<String, &syn::Expr> {
    stmts
        .iter()
        .filter_map(|stmt| match stmt {
            syn::Stmt::Item(syn::Item::Const(c)) => Some((c.ident.to_string(), c.expr.as_ref())),
            _ => None,
        })
        .collect()
}

fn resolve_str_expr(
    expr: &syn::Expr,
    scopes: &[BTreeMap<String, &syn::Expr>],
    depth: usize,
) -> Option<String> {
    if depth == 0 {
        return None;
    }
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Paren(p) => resolve_str_expr(&p.expr, scopes, depth - 1),
        syn::Expr::Group(g) => resolve_str_expr(&g.expr, scopes, depth - 1),
        syn::Expr::Reference(r) => resolve_str_expr(&r.expr, scopes, depth - 1),
        syn::Expr::Call(call)
            if call.args.len() == 1
                && matches!(
                    call.func.as_ref(),
                    syn::Expr::Path(ep) if ep.qself.is_none() && is_str_wrapper_ctor(&ep.path)
                ) =>
        {
            resolve_str_expr(call.args.first()?, scopes, depth - 1)
        }
        syn::Expr::MethodCall(call)
            if call.args.is_empty()
                && ["into", "to_owned", "to_string"]
                    .iter()
                    .any(|&m| call.method == m) =>
        {
            resolve_str_expr(&call.receiver, scopes, depth - 1)
        }
        syn::Expr::Path(ep) if ep.qself.is_none() => {
            let ident = ep.path.get_ident()?.to_string();
            let target = scopes
                .iter()
                .rev()
                .find_map(|scope| scope.get(&ident).copied())?;
            resolve_str_expr(target, scopes, depth - 1)
        }
        _ => None,
    }
}

fn parse_first_arg(args: TokenStream) -> Option<syn::Expr> {
    fn first_arg(input: syn::parse::ParseStream<'_>) -> syn::Result<syn::Expr> {
        let expr: syn::Expr = input.parse()?;
        if !input.is_empty() && !input.peek(syn::Token![,]) {
            return Err(input.error("expected `,` or end of argument list"));
        }
        // Drain trailing arguments without parsing them as expressions so a
        // macro body carrying `$body`-style metavariables still resolves arg 0.
        let _ = input.parse::<TokenStream>()?;
        Ok(expr)
    }
    syn::parse::Parser::parse2(first_arg, args).ok()
}

struct BuiltinExtractor<'ast> {
    scopes: Vec<BTreeMap<String, &'ast syn::Expr>>,
    names: BTreeSet<String>,
    unresolved_lines: Vec<usize>,
}

impl BuiltinExtractor<'_> {
    fn scan_macro_tokens(&mut self, tokens: TokenStream) {
        let tts: Vec<TokenTree> = tokens.into_iter().collect();
        let mut i = 0;
        while i < tts.len() {
            if let TokenTree::Ident(ty) = &tts[i]
                && ty == "BuiltinEntry"
                && is_colon2(&tts, i + 1)
                && let Some(TokenTree::Ident(ctor)) = tts.get(i + 3)
                && BUILTIN_CTORS.iter().any(|&name| ctor == name)
                && let Some(TokenTree::Group(args)) = tts.get(i + 4)
                && args.delimiter() == Delimiter::Parenthesis
            {
                let line = ctor.span().start().line;
                let resolved = parse_first_arg(args.stream())
                    .and_then(|arg| resolve_str_expr(&arg, &self.scopes, MAX_CONST_DEPTH));
                if let Some(name) = resolved {
                    self.names.insert(name);
                } else {
                    self.unresolved_lines.push(line);
                }
                self.scan_macro_tokens(args.stream());
                i += 5;
                continue;
            }
            if let TokenTree::Group(g) = &tts[i] {
                self.scan_macro_tokens(g.stream());
            }
            i += 1;
        }
    }
}

impl<'ast> Visit<'ast> for BuiltinExtractor<'ast> {
    fn visit_file(&mut self, file: &'ast syn::File) {
        self.scopes.push(consts_in_items(&file.items));
        syn::visit::visit_file(self, file);
        self.scopes.pop();
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if let Some((_, items)) = &item.content {
            self.scopes.push(consts_in_items(items));
            syn::visit::visit_item_mod(self, item);
            self.scopes.pop();
        } else {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let consts = consts_in_stmts(&block.stmts);
        if consts.is_empty() {
            syn::visit::visit_block(self, block);
        } else {
            self.scopes.push(consts);
            syn::visit::visit_block(self, block);
            self.scopes.pop();
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(ep) = call.func.as_ref()
            && ep.qself.is_none()
            && let Some(line) = builtin_entry_ctor_line(&ep.path)
        {
            if let Some(name) = call
                .args
                .first()
                .and_then(|arg| resolve_str_expr(arg, &self.scopes, MAX_CONST_DEPTH))
            {
                self.names.insert(name);
            } else {
                self.unresolved_lines.push(line);
            }
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.scan_macro_tokens(mac.tokens.clone());
        syn::visit::visit_macro(self, mac);
    }
}

/// Host builtin names registered by `BuiltinEntry::{new, boundary, base_frame}`
/// in `file`, paired with 1-based lines of any call whose name did not resolve
/// statically.
fn host_builtins_in_file(file: &syn::File) -> (BTreeSet<String>, Vec<usize>) {
    let mut extractor = BuiltinExtractor {
        scopes: Vec::new(),
        names: BTreeSet::new(),
        unresolved_lines: Vec::new(),
    };
    extractor.visit_file(file);
    (extractor.names, extractor.unresolved_lines)
}

/// Every string literal in `tokens`, as `(1-based line, unescaped value)`.
fn string_literals(tokens: TokenStream) -> Vec<(usize, String)> {
    fn go(tokens: TokenStream, out: &mut Vec<(usize, String)>) {
        for tt in tokens {
            match tt {
                TokenTree::Literal(lit) => {
                    let line = lit.span().start().line;
                    if let Ok(s) =
                        syn::parse2::<syn::LitStr>(TokenStream::from(TokenTree::Literal(lit)))
                    {
                        out.push((line, s.value()));
                    }
                }
                TokenTree::Group(g) => go(g.stream(), out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    go(tokens, &mut out);
    out
}

/// Every `(1-based line, value)` for a production string literal in `file`
/// (doc comments stripped) that equals a host builtin name or contains
/// `$EXARCH_`.
fn forbidden_core_literals(
    file: &syn::File,
    host_builtins: &BTreeSet<String>,
) -> Vec<(usize, String)> {
    string_literals(production_tokens(file))
        .into_iter()
        .filter(|(_, value)| host_builtins.contains(value) || value.contains(EXARCH_ENV_PREFIX))
        .collect()
}

/// Host builtins live in `ral` and `exarch` and carry their own hints via
/// `Error::with_hint`; `ral_core` must never string-match a host builtin name
/// or mention `$EXARCH_*` variables in production code.
#[test]
fn ral_core_names_no_host_builtin() {
    let root = workspace_root();
    let mut host_builtins = BTreeSet::new();
    let mut unresolved = Vec::new();
    for host in HOST_BUILTIN_CRATES {
        for file in crate_production_files(&root.join(host)) {
            let (names, lines) = host_builtins_in_file(&parse_production(&file));
            host_builtins.extend(names);
            let shown = shown_path(&root, &file);
            unresolved.extend(lines.into_iter().map(|line| format!("  {shown}:{line}")));
        }
    }
    assert!(
        unresolved.is_empty(),
        "unresolved `BuiltinEntry` name argument in host production code \
         (extend the extractor in `lint/tests/arch/seams.rs`):\n{}",
        unresolved.join("\n"),
    );
    for sentinel in SENTINEL_HOST_BUILTINS {
        assert!(
            host_builtins.contains(sentinel),
            "host builtin extractor missed sentinel `{sentinel}` (collected: {host_builtins:?})",
        );
    }

    let mut scanned = 0usize;
    let mut violations = Vec::new();
    for file in crate_production_files(&root.join("core")) {
        scanned += 1;
        let shown = shown_path(&root, &file);
        violations.extend(
            forbidden_core_literals(&parse_production(&file), &host_builtins)
                .into_iter()
                .map(|(line, value)| format!("  {shown}:{line}: {value:?}")),
        );
    }
    assert!(scanned > 0, "no source found under core/src");
    assert!(
        violations.is_empty(),
        "`ral_core` must not name host builtins or `{EXARCH_ENV_PREFIX}*` variables \
         (attach host hints via `Error::with_hint` in the host crate):\n{}",
        violations.join("\n"),
    );
}

#[test]
fn host_builtin_extractor_resolves_literals_cow_and_consts() {
    let src = r#"
        const FROM_STR: &str = "_const-str";
        const FROM_COW: std::borrow::Cow<'static, str> = Cow::Borrowed("_const-cow");
        const CHAIN_A: &str = "_chained";
        const CHAIN_B: &str = CHAIN_A;

        static ENTRIES: [BuiltinEntry; 8] = [
            BuiltinEntry::new("bare-lit", s, "", b),
            BuiltinEntry::new(Cow::Borrowed("inline-cow"), s, "", b),
            BuiltinEntry::new(std::borrow::Cow::Borrowed("std-cow"), s, "", b),
            BuiltinEntry::new(alloc::borrow::Cow::Borrowed("alloc-cow"), s, "", b),
            ral_core::builtin::BuiltinEntry::boundary(Cow::Borrowed("boundary-fn"), s, "", b),
            BuiltinEntry::base_frame(Cow::Borrowed("base-fn"), "", b),
            BuiltinEntry::new(Cow::Borrowed(FROM_STR), s, "", b),
            BuiltinEntry::new(FROM_COW, s, "", b),
        ];

        fn helper() -> BuiltinEntry {
            BuiltinEntry::new(Cow::Borrowed(CHAIN_B), s, "", b)
        }

        mod scoped {
            const FROM_STR: &str = "_mod-scoped";
            static SCOPED: BuiltinEntry = BuiltinEntry::new(Cow::Borrowed(FROM_STR), s, "", b);
        }

        #[cfg(test)]
        mod tests {
            static IGNORED: BuiltinEntry = BuiltinEntry::new(Cow::Borrowed("test-only"), s, "", b);
        }
    "#;
    let (names, unresolved) = host_builtins_in_file(&parse_production_str(src));
    assert!(
        unresolved.is_empty(),
        "unexpected unresolved: {unresolved:?}"
    );
    let expected: BTreeSet<String> = [
        "bare-lit",
        "inline-cow",
        "std-cow",
        "alloc-cow",
        "boundary-fn",
        "base-fn",
        "_const-str",
        "_const-cow",
        "_chained",
        "_mod-scoped",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(names, expected);

    let dynamic = r#"fn f(name: &'static str) -> BuiltinEntry {
    BuiltinEntry::new(Cow::Borrowed(name), s, "", b)
}"#;
    let (dyn_names, dyn_unresolved) = host_builtins_in_file(&parse_production_str(dynamic));
    assert!(dyn_names.is_empty());
    assert_eq!(dyn_unresolved, [2]);
}

#[test]
fn host_builtin_extractor_inspects_macro_bodies_and_fails_closed() {
    let src = r#"
        const FILE_CONST: &str = "_vec-const";

        fn entries() -> Vec<BuiltinEntry> {
            const LOCAL_CONST: &str = "_vec-local";
            let a = vec![
                BuiltinEntry::new("vec-lit", s, "", b),
                BuiltinEntry::boundary(Cow::Borrowed(FILE_CONST), s, "", b),
                ral_core::builtin::BuiltinEntry::base_frame(Cow::Borrowed(LOCAL_CONST), "", b),
            ];
            let _ = wrapper!(vec![BuiltinEntry::new(Cow::Borrowed("nested-macro"), s, "", b)]);
            a
        }

        #[cfg(test)]
        fn ignored(name: &'static str) -> Vec<BuiltinEntry> {
            vec![BuiltinEntry::new(Cow::Borrowed(name), s, "", b)]
        }
    "#;
    let (names, unresolved) = host_builtins_in_file(&parse_production_str(src));
    assert!(
        unresolved.is_empty(),
        "unexpected unresolved: {unresolved:?}"
    );
    let expected: BTreeSet<String> = ["vec-lit", "_vec-const", "_vec-local", "nested-macro"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(names, expected);

    let unresolvable = r#"fn f(name: &'static str) -> Vec<BuiltinEntry> {
    vec![
        BuiltinEntry::new("vec-ok", s, "", b),
        BuiltinEntry::new(Cow::Borrowed(name), s, "", b),
    ]
}
macro_rules! mk {
    ($n:expr) => {
        BuiltinEntry::new($n, s, "", b)
    };
}"#;
    let (u_names, u_unresolved) = host_builtins_in_file(&parse_production_str(unresolvable));
    assert_eq!(u_names, BTreeSet::from(["vec-ok".to_owned()]));
    assert_eq!(u_unresolved, [4, 9]);
}

#[test]
fn core_literal_scan_catches_builtins_and_exarch_vars_ignoring_docs_and_tests() {
    let host_builtins: BTreeSet<String> = ["view-text", "_ed-state", "exarch-agents"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let src = r#"//! Inner doc mentioning view-text and $EXARCH_ROOT.
/// Outer doc mentioning "_ed-state" and $EXARCH_SCRATCH.
#[doc = "view-text"]
fn production(op: &str, x: usize) {
    // "view-text" "$EXARCH_SCRATCH"
    /* "_ed-state" "$EXARCH_HOME" */
    let _ = (42, 'a', b"view-text");
    let _ = "view-text";
    let _ = "view-text-other";
    let _ = r"exarch-agents";
    match op {
        "_ed-state" => {}
        _ => {}
    }
    let _ = "missing $EXARCH_SCRATCH";
    let _ = format!("unset $EXARCH_HOME: {x}");
}

#[cfg(test)]
mod tests {
    const OK_BUILTIN: &str = "view-text";
    const OK_ENV: &str = "$EXARCH_SCRATCH";
}
"#;
    let hits = forbidden_core_literals(&parse_production_str(src), &host_builtins);
    assert_eq!(
        hits,
        [
            (8, "view-text".to_owned()),
            (10, "exarch-agents".to_owned()),
            (12, "_ed-state".to_owned()),
            (15, "missing $EXARCH_SCRATCH".to_owned()),
            (16, "unset $EXARCH_HOME: {x}".to_owned()),
        ]
    );
}
