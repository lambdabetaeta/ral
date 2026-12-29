//! Architecture token guards for the boundary between core and its hosts.
//!
//! [[invariants/ral-core-is-synchronous]] makes the run entry
//! (`Shell::run`) / `RunRequest` / `RunReport` the only host-facing
//! evaluation boundary. These scans hold two lexical consequences:
//!
//!   - `ral_core` names no async runtime — tokio never enters core; the boundary
//!     is a synchronous `EventSink` taking a `Value`, and the host owns its
//!     concurrency model.
//!   - `ral_core` names no host builtin or `$EXARCH_` variable — host builtins
//!     live in `ral` and `exarch` and attach their own hints via
//!     `Error::with_hint`, so core never string-matches a host builtin name or
//!     host environment variable.
//!
//! A third holds `core`, `ral` and a place's two ends to spawns that can be
//! refused.
//!
//! This test file lives under `lint/tests/`, outside every scanned `src/`
//! tree, so it never matches itself.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens as _;
use ral_lint::{
    ProductionFile, is_colon2, parse_production, production_files, production_tokens, shown_path,
    workspace_root,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use syn::visit::Visit;

/// The 1-based line of every identifier in `tokens` that is one of `banned`.
fn ident_lines(tokens: TokenStream, banned: &[&str], out: &mut Vec<usize>) {
    for tt in tokens {
        match tt {
            TokenTree::Ident(id) if banned.iter().any(|b| id == b) => {
                out.push(id.span().start().line);
            }
            TokenTree::Group(g) => ident_lines(g.stream(), banned, out),
            _ => {}
        }
    }
}

/// Production source files reachable from `<crate_dir>/src/lib.rs` and/or
/// `<crate_dir>/src/main.rs`.
fn crate_production_files(crate_dir: &Path) -> Vec<ProductionFile> {
    let files: Vec<_> = ["src/lib.rs", "src/main.rs"]
        .map(|entry| crate_dir.join(entry))
        .iter()
        .filter(|root| root.is_file())
        .flat_map(|root| production_files(root))
        .collect();
    assert!(
        !files.is_empty(),
        "no crate root (`src/lib.rs` or `src/main.rs`) under {}",
        crate_dir.display()
    );
    files
}

/// Assert that no production code of crate `<root>/<crate_name>` holds an
/// identifier in `banned`; on failure, list the offending sites.
fn assert_absent(crate_name: &str, banned: &[&str]) {
    let root = workspace_root();
    let mut sites = Vec::new();
    for ProductionFile { path, ast, .. } in crate_production_files(&root.join(crate_name)) {
        let mut lines = Vec::new();
        ident_lines(ast.into_token_stream(), banned, &mut lines);
        let shown = shown_path(&root, &path);
        sites.extend(lines.iter().map(|line| format!("  {shown}:{line}")));
    }
    assert!(
        sites.is_empty(),
        "{banned:?} must not appear in `{crate_name}` (a run is one blocking call):\n{}",
        sites.join("\n"),
    );
}

/// Tokio never enters `ral_core`. The boundary is a synchronous `EventSink`; the
/// host owns the runtime. `tokio` is the decisive token: banning it transitively
/// bans `tokio::select!`, `tokio::sync::mpsc` and `tokio::task::spawn_blocking`.
/// Bare `mpsc`/`select` are *not* banned: core's structured concurrency
/// (`spawn`/`await`) is built on `std::sync::mpsc`, and "select" occurs in
/// sandbox path names, neither being the async runtime.
#[test]
fn ral_core_names_no_async_runtime() {
    assert_absent("core", &["tokio", "spawn_blocking"]);
}

/// A spawn that cannot be refused panics where the system has no thread to
/// give, so `ral_core`, `ral`, the place keeper and `exarch window` use one that
/// answers.
#[test]
fn core_ral_and_a_places_ends_never_panic_for_want_of_a_thread() {
    let root = workspace_root();
    let mut sites = Vec::new();
    for (crate_name, under) in [
        ("core", "core/src"),
        ("ral", "ral/src"),
        ("exarch", "exarch/src/place"),
        ("exarch", "exarch/src/window/attach.rs"),
    ] {
        for ProductionFile { path, ast, .. } in crate_production_files(&root.join(crate_name)) {
            if !path.starts_with(root.join(under)) {
                continue;
            }
            let mut lines = Vec::new();
            thread_spawn_lines(ast.into_token_stream(), &mut lines);
            let shown = shown_path(&root, &path);
            sites.extend(lines.iter().map(|line| format!("  {shown}:{line}")));
        }
    }
    assert!(
        sites.is_empty(),
        "use `std::thread::Builder::spawn`: `thread::spawn` panics where the system has no \
         thread to give:\n{}",
        sites.join("\n"),
    );
}

/// The 1-based line of every `thread::spawn` in `tokens`.
fn thread_spawn_lines(tokens: TokenStream, out: &mut Vec<usize>) {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id)
                if id == "thread"
                    && is_colon2(&tts, i + 1)
                    && matches!(tts.get(i + 3), Some(TokenTree::Ident(f)) if f == "spawn") =>
            {
                out.push(id.span().start().line);
            }
            TokenTree::Group(g) => thread_spawn_lines(g.stream(), out),
            _ => {}
        }
    }
}

// ── Host builtins & `$EXARCH_` isolation ──────────────────────────────

const HOST_BUILTIN_CRATES: [&str; 2] = ["ral", "exarch"];

const BUILTIN_CTORS: [&str; 3] = ["new", "boundary", "argv"];

const SENTINEL_HOST_BUILTINS: [&str; 7] = [
    "exarch-agents",
    "exarch-context",
    "exarch-pins",
    "view-text",
    "_ed-state",
    "_external-editor",
    "_ral-boot",
];

const EXARCH_ENV_PREFIX: &str = "$EXARCH_";

const MAX_CONST_DEPTH: usize = 8;

/// If `path` names `BuiltinEntry::{new, boundary, argv}` (bare or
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

/// Host builtin names registered by `BuiltinEntry::{new, boundary, argv}`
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

/// Every `(1-based line, value)` for a string literal in `tokens` that equals a host builtin name or contains
/// `$EXARCH_`.
fn forbidden_core_literals(
    tokens: TokenStream,
    host_builtins: &BTreeSet<String>,
) -> Vec<(usize, String)> {
    string_literals(tokens)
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
            let (names, lines) = host_builtins_in_file(&file.ast);
            host_builtins.extend(names);
            let shown = shown_path(&root, &file.path);
            unresolved.extend(lines.into_iter().map(|line| format!("  {shown}:{line}")));
        }
    }
    assert!(
        unresolved.is_empty(),
        "unresolved `BuiltinEntry` name argument in host production code \
         (extend the extractor in `lint/tests/arch/host.rs`):\n{}",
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
        let shown = shown_path(&root, &file.path);
        violations.extend(
            forbidden_core_literals(file.ast.into_token_stream(), &host_builtins)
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

fn host_builtins(src: &str) -> (BTreeSet<String>, Vec<usize>) {
    host_builtins_in_file(&parse_production(src).expect("valid fixture"))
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
            BuiltinEntry::argv(Cow::Borrowed("argv-fn"), "", b),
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
    let (names, unresolved) = host_builtins(src);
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
        "argv-fn",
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
    let (dyn_names, dyn_unresolved) = host_builtins(dynamic);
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
                ral_core::builtin::BuiltinEntry::argv(Cow::Borrowed(LOCAL_CONST), "", b),
            ];
            let _ = wrapper!(vec![BuiltinEntry::new(Cow::Borrowed("nested-macro"), s, "", b)]);
            a
        }

        #[cfg(test)]
        fn ignored(name: &'static str) -> Vec<BuiltinEntry> {
            vec![BuiltinEntry::new(Cow::Borrowed(name), s, "", b)]
        }
    "#;
    let (names, unresolved) = host_builtins(src);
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
    let (u_names, u_unresolved) = host_builtins(unresolvable);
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
    let hits = forbidden_core_literals(production_tokens(src), &host_builtins);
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
