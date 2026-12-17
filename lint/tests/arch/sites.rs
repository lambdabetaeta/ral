//! What clippy cannot say about its own bans: which exemptions exist, whether a
//! lint group silences them, and whether every member is bound by them.  And the
//! caller set that stays pinned (ADR `261022_typed-sites`, ADR
//! `261021_one-path`, ADR `261022_own-files`).
//!
//! `clippy.toml` bans every filesystem, process, network and lock constructor,
//! and the raw wrappers the walk is made of, under the one lint
//! `clippy::disallowed_methods`, which the workspace denies.  Clippy resolves
//! the names, aliases and imports included, and CI runs it on Linux, macOS and
//! Windows, so no call escapes a ban on any platform's `cfg`.  A legitimate
//! call is exempt only as a typed site (`lint/site.rs`): `site!` wraps exactly
//! one call, its first argument is a variant of the crate's `Surface` or
//! `Silent` enum, which names the place and says why it is exempt, and the
//! exemption it emits is an `#[expect]`, so a site that wraps no banned call is
//! an error.  The enums are the manifest, and `dead_code` reports a variant no
//! site uses; nothing here keeps a list of them.
//!
//! What clippy cannot say is that no *other* exemption exists: the lint is one
//! lint for every ban, and a hand-written `allow` over any call silences it.
//! [`no_other_exemption_exists`] parses the Rust sources of every workspace
//! member but `vendor/` with `syn`, and every attribute (or macro body) naming
//! the lint, its old spelling included, must be one of four.
//!
//!   (a) In `lint/site.rs`, which emits the `#[expect]` of a site.  Every crate
//!       `include!`s it, and the scan skips it.
//!   (b) An inner `#![allow(…, reason = "…")]` among the leading attributes of
//!       a file that is a whole unit of non-production code: an integration-test
//!       crate root (`<crate>/tests/*.rs` or `<crate>/tests/*/main.rs`), an
//!       example (`<crate>/examples/*.rs`), a `build.rs`, the crate root of
//!       `ral-lint`, which only scans source, or the crate root of `ral-guest`,
//!       a guest init program whose whole job is the syscalls the bans route
//!       and which links no ral shell.  The modules such a root includes carry
//!       none of their own.
//!   (c) An outer `#[allow(…, reason = "test code")]` on a `mod` item whose own
//!       attributes include a test-only `#[cfg(…)]` (Kleene `False` under
//!       `test = False`, `feature = "test-util" = False`).  Any `any(…)` that
//!       holds in a production build (`any(test, unix)` does) is refused.  The
//!       blanket is on the declaration, and nothing inside the module carries
//!       one.
//!   (d) The one third-party-codegen exception: the `#[expect(…)]` on the
//!       `let context = tauri::generate_context!()` statement of each product's
//!       `main.rs` (`synod`, `exarch-gui`), whose expansion exits the process
//!       on a panic, and `site!` wraps calls, not macro invocations.
//!
//! A failure names `file:line` and the rule the occurrence breaks.  This file
//! never spells the lint or its groups as identifiers in code, only in
//! comments and split string literals, so it does not flag itself.
//!
//! Two more facts close the ways round the lint's own name.
//!
//!   - **No group silences the lint.**  `disallowed_methods` belongs to clippy's
//!     `style` group, which `clippy::all` holds, so an `allow`, `expect` or
//!     `warn` of either group would silence every ban without naming the lint.
//!     [`no_group_silences_the_lint`] inspects every attribute and macro body in
//!     the same sources, and flags, with its `file:line`, every non-`deny`,
//!     non-`forbid` mention of either group.
//!   - **Every member is bound.**  The bans and their `deny` live in the
//!     workspace's lints, which a member takes only through `[lints]` with
//!     `workspace = true` in its `Cargo.toml`.
//!     [`every_member_inherits_the_workspace_lints`] reads the manifest of every
//!     workspace member but `vendor/`'s, and fails the one that lacks it.
//!
//! One count stays pinned, since a ban cannot scope itself to a module or count
//! anything:
//!
//!   - **The string containment helpers gain no caller.**
//!     [`STRING_CONTAINMENT_CALLERS`] pins, outside `path/`, each file that
//!     calls `starts_with_identity`, `path_within_str`, `proper_ancestors`,
//!     `Rendered::holds_spelled` or `Rendered::rebased`, and how often, counted
//!     over `production_tokens`. Bwrap's envelope names can be surface spellings
//!     through links; Seatbelt's firmlink spellings have ancestors that are not
//!     renderings of a position's ancestors. These are lexical names, so the
//!     helpers stay and gain no caller.
//!
//! `authority::policy::Ungoverned`'s authority-minting methods are banned by clippy,
//! including aliases and function-item references. Legitimate reads and
//! `own`'s crate-private writes require documented typed sites, not text counts.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use ral_lint::{cfg_is_test_only, parse_production, production_tokens, rust_files, workspace_root};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use syn::punctuated::Punctuated;
use syn::visit::Visit;

/// The lint's name, in two pieces: this file's code never holds it whole.
const LINT: &str = concat!("clippy::disallowed_", "methods");

/// The lint's old name, in two pieces like [`LINT`].  Clippy still honours it,
/// with a rename warning, so an `allow` of it silences the lint as the current
/// name does.
const OLD_LINT: &str = concat!("clippy::disallowed_", "method");

/// The other lint the one third-party exception silences.
const MACROS_LINT: &str = "clippy::disallowed_macros";

/// The lint groups that hold the lint: `style`, where clippy files it, and
/// `all`, which holds `style`.  Spelled in pieces, like [`LINT`].
const LINT_GROUPS: [&str; 2] = [concat!("clippy::", "style"), concat!("clippy::", "all")];

/// The files that hold the one third-party-codegen exception.
const TAURI_FILES: &[&str] = &["synod/src/main.rs", "exarch-gui/src/main.rs"];

/// The crate roots, outside `tests/`, `examples/` and `build.rs`, that carry a
/// crate-wide blanket: a guest init program and the source scanner, both
/// outside the discipline.
const NON_PRODUCTION_ROOTS: &[&str] = &["ral-guest/src/main.rs", "lint/src/lib.rs"];

/// The typed-site vocabulary, exempt by rule (a).
const SITE_FILE: &str = "lint/site.rs";

/// Production source roots, crate-relative to the workspace root.  The
/// vendored `ral-ripgrep-core` opts out of the workspace clippy lints (it
/// stays upstream-diffable) so it is *not* governed by this discipline.
const SRC_ROOTS: &[&str] = &[
    "core/src",
    "desktop/src",
    "exarch/src",
    "exarch-gui/src",
    "netgate/src",
    "ral/src",
    "synod/src",
];

/// The build scripts.  Each carries a blanket under rule (b), since
/// `ral/build.rs` spawns `git`, so the bans do not govern them; they count as
/// production only for the pinned caller set below.
const BUILD_SCRIPTS: &[&str] = &["core/build.rs", "ral/build.rs", "exarch/build.rs"];

/// The string containment helpers, which `path/` exports for the sandbox
/// renderers that still hold names as strings: each file outside `path/` that
/// calls one, with the helper and how many times.  Nothing new may join this
/// list.
const STRING_CONTAINMENT_CALLERS: &[(&str, &str, usize)] = &[
    ("core/src/authority/sandbox/linux.rs", ".holds_spelled(", 1),
    (
        "core/src/authority/sandbox/linux/shown.rs",
        ".holds_spelled(",
        1,
    ),
    ("core/src/authority/sandbox/linux/shown.rs", ".rebased(", 1),
];

/// Free-function containment helpers counted by identifier token.
const FREE_CONTAINMENT_HELPERS: &[&str] = &[
    "starts_with_identity",
    "path_within_str",
    "proper_ancestors",
];

/// Method containment helpers counted by `.name(` token sequences.
const METHOD_CONTAINMENT_HELPERS: &[(&str, &str)] = &[
    ("holds_spelled", ".holds_spelled("),
    ("rebased", ".rebased("),
];

// ── The sources ───────────────────────────────────────────────────────

/// A Rust source file of a workspace member.
struct SourceFile {
    /// Relative to the workspace root, `/`-separated.
    rel: String,
    /// Relative to its member's directory, `/`-separated.
    within: String,
    /// Absolute path on disk.
    path: PathBuf,
}

/// The workspace's members but `vendor/`'s, as the directories the root
/// manifest's `members` list names.
fn members(root: &Path) -> Vec<String> {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml"))
        .expect("the workspace manifest is readable");
    let list = manifest
        .split_once("members = [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .expect("the workspace manifest lists its members")
        .0;
    let members: Vec<String> = list
        .lines()
        .filter_map(|line| line.split('#').next()?.split('"').nth(1))
        .filter(|member| !member.starts_with("vendor/"))
        .map(str::to_owned)
        .collect();
    assert!(
        members.iter().any(|member| member == "core"),
        "the members list was not read: {members:?}"
    );
    members
}

/// Every Rust source of every workspace member but `vendor/`, and but [`SITE_FILE`].
fn workspace_sources() -> Vec<SourceFile> {
    let root = workspace_root();
    let mut sources = Vec::new();
    for member in members(&root) {
        for path in rust_files(&root.join(&member)) {
            let rel = path
                .strip_prefix(&root)
                .expect("file is under the workspace root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel == SITE_FILE {
                continue;
            }
            let within = rel
                .strip_prefix(&format!("{member}/"))
                .expect("file is under its member")
                .to_owned();
            sources.push(SourceFile { rel, within, path });
        }
    }
    sources
}

/// Whether `rel` is production code: below a production source root but not in
/// a unit-test module, which lives out of line as `tests.rs` or under a
/// `tests/` directory and is scaffolding; or a build script.
fn is_production(rel: &str) -> bool {
    BUILD_SCRIPTS.contains(&rel)
        || SRC_ROOTS.iter().any(|root| {
            rel.strip_prefix(root)
                .and_then(|below| below.strip_prefix('/'))
                .is_some_and(|below| !below.split('/').any(|p| p == "tests" || p == "tests.rs"))
        })
}

/// The production sources, the ones whose callers are pinned.
fn production_sources() -> Vec<SourceFile> {
    workspace_sources()
        .into_iter()
        .filter(|source| is_production(&source.rel))
        .collect()
}

fn parse_file(path: &Path, rel: &str) -> syn::File {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("parse {rel}: {e}"))
}

// ── Attribute inspection over `syn` ASTs ──────────────────────────────

fn path_string(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|seg| seg.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn is_colon2(tts: &[TokenTree], at: usize) -> bool {
    matches!(
        (tts.get(at), tts.get(at + 1)),
        (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
            if a.as_char() == ':' && a.spacing() == Spacing::Joint && b.as_char() == ':'
    )
}

/// First `(line, "clippy::<name>")` occurrence in `tokens` matching `targets`.
fn tokens_mention_clippy(tokens: TokenStream, targets: &[&str]) -> Option<(usize, String)> {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) if id == "clippy" && is_colon2(&tts, i + 1) => {
                if let Some(TokenTree::Ident(name)) = tts.get(i + 3) {
                    let full = format!("clippy::{name}");
                    if targets.contains(&full.as_str()) {
                        return Some((id.span().start().line, full));
                    }
                }
            }
            TokenTree::Group(g) => {
                if let Some(hit) = tokens_mention_clippy(g.stream(), targets) {
                    return Some(hit);
                }
            }
            _ => {}
        }
    }
    None
}

struct ParsedLintAttr {
    name: String,
    lints: Vec<String>,
    reason: Option<String>,
    malformed: bool,
}

fn parse_lint_attr(attr: &syn::Attribute) -> Option<ParsedLintAttr> {
    let syn::Meta::List(list) = &attr.meta else {
        return None;
    };
    let name = path_string(&list.path);
    let Ok(items) = list.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
    else {
        return Some(ParsedLintAttr {
            name,
            lints: Vec::new(),
            reason: None,
            malformed: true,
        });
    };
    let mut lints = Vec::new();
    let mut reason = None;
    let mut malformed = false;
    for item in &items {
        match item {
            syn::Meta::Path(p) => lints.push(path_string(p)),
            syn::Meta::NameValue(nv) if nv.path.is_ident("reason") => {
                if reason.is_some() {
                    malformed = true;
                } else if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = &nv.value
                {
                    reason = Some(s.value());
                } else {
                    malformed = true;
                }
            }
            _ => malformed = true,
        }
    }
    Some(ParsedLintAttr {
        name,
        lints,
        reason,
        malformed,
    })
}

fn is_tauri_context_local(local: &syn::Local) -> bool {
    let syn::Pat::Ident(pi) = &local.pat else {
        return false;
    };
    if pi.by_ref.is_some()
        || pi.mutability.is_some()
        || pi.subpat.is_some()
        || pi.ident != "context"
    {
        return false;
    }
    let Some(init) = &local.init else {
        return false;
    };
    init.diverge.is_none()
        && matches!(
            init.expr.as_ref(),
            syn::Expr::Macro(em) if path_string(&em.mac.path) == "tauri::generate_context"
        )
}

// ── The rules ─────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum SiteContext<'a> {
    FileHead,
    Mod(&'a [syn::Attribute]),
    TauriLocal,
    Other,
}

fn verdict(rule: &str, unmet: &[String]) -> Result<(), String> {
    if unmet.is_empty() {
        Ok(())
    } else {
        Err(format!("breaks rule {rule}: {}", unmet.join("; ")))
    }
}

fn is_lint(name: &str) -> bool {
    name == LINT || name == OLD_LINT
}

fn is_plain_allow(parsed: &ParsedLintAttr) -> bool {
    !parsed.malformed
        && parsed.name == "allow"
        && matches!(parsed.lints.as_slice(), [lint] if is_lint(lint))
}

fn is_blanket_root(rel: &str, within: &str) -> bool {
    let parts: Vec<&str> = within.split('/').collect();
    matches!(
        parts.as_slice(),
        ["tests" | "examples", _] | ["tests", _, "main.rs"] | ["build.rs"]
    ) || NON_PRODUCTION_ROOTS.contains(&rel)
}

/// Rule (b): an inner `allow` among the leading attributes of a blanket root.
fn rule_b(
    rel: &str,
    within: &str,
    parsed: &ParsedLintAttr,
    ctx: SiteContext<'_>,
) -> Result<(), String> {
    let mut unmet = Vec::new();
    if !is_plain_allow(parsed) {
        unmet.push(format!("it is not an `allow` of {LINT} alone"));
    }
    if parsed.reason.as_deref().is_none_or(str::is_empty) {
        unmet.push("it gives no reason".to_owned());
    }
    if !matches!(ctx, SiteContext::FileHead) {
        unmet.push("it is not among the file's leading inner attributes".to_owned());
    }
    if !is_blanket_root(rel, within) {
        unmet.push(
            "the file is not an integration-test root (`<crate>/tests/*.rs`), an example, \
             a `build.rs`, or the crate root of ral-guest"
                .to_owned(),
        );
    }
    verdict("(b), an inner allow", &unmet)
}

/// Rule (c): an outer `allow` with the reason "test code", on a `mod` item
/// whose `#[cfg]` attributes are test-only.
fn rule_c(parsed: &ParsedLintAttr, ctx: SiteContext<'_>) -> Result<(), String> {
    let mut unmet = Vec::new();
    if !is_plain_allow(parsed) || parsed.reason.as_deref() != Some("test code") {
        unmet.push(format!(
            "it is not `#[allow({LINT}, reason = \"test code\")]`"
        ));
    }
    if let SiteContext::Mod(mod_attrs) = ctx {
        if !cfg_is_test_only(mod_attrs) {
            unmet.push(
                "the module has no test-only `#[cfg(…)]` (Kleene `False` under `test = False` \
                 and `feature = \"test-util\" = False`)"
                    .to_owned(),
            );
        }
    } else {
        unmet.push("it is not on a `mod` item".to_owned());
    }
    verdict("(c), an outer allow", &unmet)
}

/// Rule (d): the `expect` on `let context = tauri::generate_context!()` in
/// `synod/src/main.rs` and `exarch-gui/src/main.rs`.
fn rule_d(rel: &str, parsed: &ParsedLintAttr, ctx: SiteContext<'_>) -> Result<(), String> {
    let mut unmet = Vec::new();
    if parsed.name != "expect" {
        unmet.push("it is not an `expect`".to_owned());
    }
    if parsed.malformed
        || parsed.lints.len() != 2
        || !parsed.lints.iter().any(|named| is_lint(named))
        || !parsed.lints.iter().any(|named| named == MACROS_LINT)
    {
        unmet.push(format!("it does not name exactly {LINT} and {MACROS_LINT}"));
    }
    if !TAURI_FILES.contains(&rel) {
        unmet.push(format!("the file is not one of {}", TAURI_FILES.join(", ")));
    }
    if !matches!(ctx, SiteContext::TauriLocal) {
        unmet.push("it does not precede `let context = tauri::generate_context!()`".to_owned());
    }
    verdict("(d), the third-party-codegen exception", &unmet)
}

fn judge_attr(
    rel: &str,
    within: &str,
    attr: &syn::Attribute,
    ctx: SiteContext<'_>,
) -> Result<(), String> {
    let Some(parsed) = parse_lint_attr(attr) else {
        return Err(
            "names the lint outside an `allow` or `expect` attribute: a call is exempt \
             only as a typed site (`lint/site.rs`) or under a blanket"
                .to_owned(),
        );
    };
    if matches!(attr.style, syn::AttrStyle::Inner(_)) {
        rule_b(rel, within, &parsed, ctx)
    } else if parsed.name == "expect" {
        rule_d(rel, &parsed, ctx)
    } else {
        rule_c(&parsed, ctx)
    }
}

struct ExemptionChecker<'a> {
    rel: &'a str,
    within: &'a str,
    failures: Vec<String>,
}

impl ExemptionChecker<'_> {
    fn check_attr(&mut self, attr: &syn::Attribute, ctx: SiteContext<'_>) {
        if attr.path().is_ident("doc") {
            return;
        }
        if tokens_mention_clippy(attr.meta.to_token_stream(), &[LINT, OLD_LINT]).is_none() {
            return;
        }
        if let Err(why) = judge_attr(self.rel, self.within, attr, ctx) {
            let line = attr.pound_token.span.start().line;
            self.failures.push(format!("{}:{line}: {why}", self.rel));
        }
    }
}

impl<'ast> Visit<'ast> for ExemptionChecker<'_> {
    fn visit_file(&mut self, file: &'ast syn::File) {
        for attr in &file.attrs {
            self.check_attr(attr, SiteContext::FileHead);
        }
        for item in &file.items {
            self.visit_item(item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        for attr in &item.attrs {
            let ctx = match attr.style {
                syn::AttrStyle::Outer => SiteContext::Mod(&item.attrs),
                syn::AttrStyle::Inner(_) => SiteContext::Other,
            };
            self.check_attr(attr, ctx);
        }
        self.visit_visibility(&item.vis);
        self.visit_ident(&item.ident);
        if let Some((_, items)) = &item.content {
            for inner in items {
                self.visit_item(inner);
            }
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let ctx = if is_tauri_context_local(local) {
            SiteContext::TauriLocal
        } else {
            SiteContext::Other
        };
        for attr in &local.attrs {
            self.check_attr(attr, ctx);
        }
        self.visit_pat(&local.pat);
        if let Some(init) = &local.init {
            self.visit_local_init(init);
        }
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.check_attr(attr, SiteContext::Other);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some((line, _)) = tokens_mention_clippy(mac.tokens.clone(), &[LINT, OLD_LINT]) {
            self.failures.push(format!(
                "{}:{line}: names the lint inside a macro: a call is exempt only as a typed \
                 site (`lint/site.rs`) or under a blanket",
                self.rel
            ));
        }
    }
}

fn check_exemptions(rel: &str, within: &str, file: &syn::File) -> Vec<String> {
    let mut checker = ExemptionChecker {
        rel,
        within,
        failures: Vec::new(),
    };
    checker.visit_file(file);
    checker.failures
}

struct GroupChecker<'a> {
    rel: &'a str,
    failures: Vec<String>,
}

impl GroupChecker<'_> {
    fn check_meta(&mut self, meta: &syn::Meta) {
        match meta {
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                if let Ok(items) =
                    list.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                {
                    for nested in items.iter().skip(1) {
                        self.check_meta(nested);
                    }
                } else if let Some((line, group)) =
                    tokens_mention_clippy(list.tokens.clone(), &LINT_GROUPS)
                {
                    self.push_failure(line, "cfg_attr", &group);
                }
            }
            syn::Meta::List(list) => {
                let name = path_string(&list.path);
                if matches!(name.as_str(), "deny" | "forbid") {
                    return;
                }
                if let Some((line, group)) =
                    tokens_mention_clippy(list.tokens.clone(), &LINT_GROUPS)
                {
                    self.push_failure(line, &name, &group);
                }
            }
            _ => {
                if let Some((line, group)) =
                    tokens_mention_clippy(meta.to_token_stream(), &LINT_GROUPS)
                {
                    let name = path_string(meta.path());
                    self.push_failure(line, &name, &group);
                }
            }
        }
    }

    fn push_failure(&mut self, line: usize, attr_name: &str, group: &str) {
        self.failures.push(format!(
            "{}:{line}: breaks the group rule: `#[{attr_name}(…)]` names {group}, which holds \
             {LINT}; only `deny` and `forbid` may name the group, since any other level silences \
             the lint unseen",
            self.rel
        ));
    }
}

impl<'ast> Visit<'ast> for GroupChecker<'_> {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if attr.path().is_ident("doc") {
            return;
        }
        self.check_meta(&attr.meta);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some((line, group)) = tokens_mention_clippy(mac.tokens.clone(), &LINT_GROUPS) {
            self.failures.push(format!(
                "{}:{line}: breaks the group rule: macro tokens name {group}, which holds {LINT}",
                self.rel
            ));
        }
    }
}

fn check_groups(rel: &str, file: &syn::File) -> Vec<String> {
    let mut checker = GroupChecker {
        rel,
        failures: Vec::new(),
    };
    checker.visit_file(file);
    checker.failures
}

#[test]
fn no_other_exemption_exists() {
    let mut failures = Vec::new();
    for source in workspace_sources() {
        let ast = parse_file(&source.path, &source.rel);
        failures.extend(check_exemptions(&source.rel, &source.within, &ast));
    }
    assert!(
        failures.is_empty(),
        "{} exemption(s) beyond typed sites and the blankets:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn no_group_silences_the_lint() {
    let mut failures = Vec::new();
    for source in workspace_sources() {
        let ast = parse_file(&source.path, &source.rel);
        failures.extend(check_groups(&source.rel, &ast));
    }
    assert!(
        failures.is_empty(),
        "{} attribute(s) silence the lint through its group:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Whether `manifest` has a `[lints]` table that holds `workspace = true`.
fn inherits_workspace_lints(manifest: &str) -> bool {
    let mut in_lints = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_lints = line == "[lints]";
        } else if in_lints && line.replace(' ', "") == "workspace=true" {
            return true;
        }
    }
    false
}

#[test]
fn every_member_inherits_the_workspace_lints() {
    let root = workspace_root();
    let unbound: Vec<String> = members(&root)
        .into_iter()
        .map(|member| format!("{member}/Cargo.toml"))
        .filter(|manifest| {
            let text = std::fs::read_to_string(root.join(manifest))
                .unwrap_or_else(|e| panic!("read {manifest}: {e}"));
            !inherits_workspace_lints(&text)
        })
        .collect();
    assert!(
        unbound.is_empty(),
        "{} member(s) break the workspace-lints rule: no `[lints]` table with `workspace = true`, \
         so the workspace's bans do not bind them:\n{}",
        unbound.len(),
        unbound.join("\n")
    );
}

fn count_containment_helpers(tokens: TokenStream, counts: &mut BTreeMap<&'static str, usize>) {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tt) in tts.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) => {
                for &name in FREE_CONTAINMENT_HELPERS {
                    if id == name {
                        *counts.entry(name).or_insert(0) += 1;
                    }
                }
            }
            TokenTree::Punct(p) if p.as_char() == '.' => {
                if let (Some(TokenTree::Ident(id)), Some(TokenTree::Group(g))) =
                    (tts.get(i + 1), tts.get(i + 2))
                    && g.delimiter() == Delimiter::Parenthesis
                {
                    for &(method, label) in METHOD_CONTAINMENT_HELPERS {
                        if id == method {
                            *counts.entry(label).or_insert(0) += 1;
                        }
                    }
                }
            }
            TokenTree::Group(g) => count_containment_helpers(g.stream(), counts),
            _ => {}
        }
    }
}

#[test]
fn the_string_containment_helpers_gain_no_caller() {
    let mut counted: BTreeMap<(String, &'static str), usize> = BTreeMap::new();

    for source in production_sources() {
        if source.rel.starts_with("core/src/path/") || source.rel == "core/src/path.rs" {
            continue;
        }
        let tokens = production_tokens(&parse_production(&source.path));
        let mut per_file = BTreeMap::new();
        count_containment_helpers(tokens, &mut per_file);
        for (name, n) in per_file {
            counted.insert((source.rel.clone(), name), n);
        }
    }

    let pinned: BTreeMap<(String, &'static str), usize> = STRING_CONTAINMENT_CALLERS
        .iter()
        .map(|(f, name, n)| (((*f).to_owned(), *name), *n))
        .collect();
    assert_eq!(
        counted, pinned,
        "a string containment helper gained or lost a caller outside path/: these helpers serve \
         bwrap's envelope names (including surface spellings through links) and Seatbelt's \
         rendered firmlink ancestors, which are lexical names, not RealPath positions; no new \
         caller is admitted — update STRING_CONTAINMENT_CALLERS only when a caller goes."
    );
}

// ── The scanner itself ────────────────────────────────────────────────
//
// Every rule above passes on a tree with no violation, so a parser that
// accepts everything passes too. These feed it source it must judge.

/// `text` with `<lint>` spelled as the lint, which this file never spells whole.
fn lint(text: &str) -> String {
    text.replace("<lint>", LINT)
}

fn check_fixture(rel: &str, within: &str, text: &str) -> Vec<String> {
    let expanded = lint(text);
    let ast = syn::parse_file(&expanded).expect("valid Rust fixture");
    check_exemptions(rel, within, &ast)
}

fn check_in_tests(text: &str) -> Vec<String> {
    check_fixture("core/tests/x.rs", "tests/x.rs", text)
}

fn check_in_src(text: &str) -> Vec<String> {
    check_fixture("core/src/x.rs", "src/x.rs", text)
}

#[test]
fn inherits_workspace_lints_reads_only_the_lints_table() {
    assert!(inherits_workspace_lints(
        "[package]\nname = \"x\"\n\n[lints]\nworkspace = true # yes\n"
    ));
    assert!(inherits_workspace_lints("[lints]\nworkspace=true"));
    for unbound in [
        "[package]\nname = \"x\"\n",
        "[package]\nworkspace = true\n",
        "[dependencies]\nworkspace = true\n[lints]\n",
        "[lints]\nworkspace = false\n",
        "[lints.clippy]\nworkspace = true\n",
        "[lints]\n# workspace = true\n",
        "",
    ] {
        assert!(!inherits_workspace_lints(unbound), "{unbound:?}");
    }
}

#[test]
fn macro_exemption_is_refused() {
    let failures = check_in_tests("macro_rules! bypass { () => { #[allow(<lint>)] fn f() {} }; }");
    assert!(!failures.is_empty(), "expected macro exemption to fail");
}

#[test]
fn rule_b_admits_a_leading_inner_allow_of_a_blanket_root() {
    for (rel, within) in [
        ("core/tests/x.rs", "tests/x.rs"),
        ("ral/examples/y.rs", "examples/y.rs"),
        ("core/build.rs", "build.rs"),
        ("ral-guest/src/main.rs", "src/main.rs"),
    ] {
        let text = "//! doc\n#![allow(<lint>, reason = \"test code\")]\n#![deny(x)]\nfn main() {}";
        assert!(check_fixture(rel, within, text).is_empty(), "{rel}");
    }
    let old = lint("#![allow(<lint>, reason = \"r\")]").replace(LINT, OLD_LINT);
    let ast = syn::parse_file(&old).expect("valid fixture");
    let failures = check_exemptions("core/tests/x.rs", "tests/x.rs", &ast);
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn rule_b_refuses_what_is_not_a_leading_plain_allow_of_a_blanket_root() {
    for text in [
        "#![allow(<lint>)]",
        "#![allow(<lint>, reason = \"\")]",
        "#![allow(<lint>, other, reason = \"r\")]",
        "#![expect(<lint>, reason = \"r\")]",
        "#![warn(<lint>, reason = \"r\")]",
        "mod inner { #![allow(<lint>, reason = \"r\")] }",
        "fn f() { #![allow(<lint>, reason = \"r\")] }",
        "#[allow(<lint>, reason = \"r\")]\nfn f() {}",
    ] {
        assert!(!check_in_tests(text).is_empty(), "{text}");
    }
    assert!(
        !check_in_src("#![allow(<lint>, reason = \"r\")]").is_empty(),
        "inner allow in src"
    );
    assert!(
        !check_fixture(
            "core/tests/sub/x.rs",
            "tests/sub/x.rs",
            "#![allow(<lint>, reason = \"r\")]"
        )
        .is_empty(),
        "nested test module"
    );
    assert!(
        !check_fixture(
            "core/src/main.rs",
            "src/main.rs",
            "#![allow(<lint>, reason = \"r\")]"
        )
        .is_empty(),
        "non-blanket main.rs"
    );
}

#[test]
fn rule_c_admits_a_test_code_allow_on_a_test_mod() {
    for text in [
        "#[cfg(test)]\n#[allow(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[allow(<lint>, reason = \"test code\")]\n#[cfg(test)]\nmod tests;",
        "#[cfg(all(test, unix))]\n#[allow(<lint>, reason = \"test code\")]\npub(crate) mod tests {}",
        "#[cfg(any(test, feature = \"test-util\"))]\n#[allow(<lint>, reason = \"test code\")]\npub mod t {}",
        "#[cfg(test)]\n#[path = \"x.rs\"]\n#[allow(<lint>, reason = \"test code\")]\nmod tests;",
    ] {
        assert!(check_in_src(text).is_empty(), "{text}");
    }
}

#[test]
fn rule_c_refuses_an_allow_that_could_reach_production() {
    for text in [
        "#[cfg(any(test, unix))]\n#[allow(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[allow(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[cfg(unix)]\n#[allow(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[cfg(not(test))]\n#[allow(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[cfg(test)]\n#[allow(<lint>, reason = \"test code\")]\nfn f() {}",
        "#[cfg(test)]\n#[allow(<lint>, reason = \"test code\")]\nimpl X {}",
        "#[cfg(test)]\n#[allow(<lint>, reason = \"because\")]\nmod tests {}",
        "#[cfg(test)]\n#[allow(<lint>)]\nmod tests {}",
        "#[cfg(test)]\n#[allow(<lint>, other, reason = \"test code\")]\nmod tests {}",
        "#[cfg(test)]\n#[warn(<lint>, reason = \"test code\")]\nmod tests {}",
        "#[cfg_attr(test, allow(<lint>, reason = \"test code\"))]\nmod tests {}",
    ] {
        assert!(!check_in_src(text).is_empty(), "{text}");
    }
}

#[test]
fn rule_d_admits_only_the_tauri_context_expect() {
    let expect = "#[expect(<lint>, <macros>, reason = \"codegen\")]\n";
    let body = format!("fn main() {{\n{expect}let context = tauri::generate_context!();\n}}")
        .replace("<macros>", MACROS_LINT);
    let check_in = |rel: &str, text: &str| check_fixture(rel, "src/main.rs", text);
    for tauri_file in TAURI_FILES {
        let failures = check_in(tauri_file, &body);
        assert!(failures.is_empty(), "{tauri_file}: {failures:?}");
    }

    assert!(
        !check_in("core/src/main.rs", &body).is_empty(),
        "another file"
    );
    let other_statement = body.replace("generate_context", "other_macro");
    for tauri_file in TAURI_FILES {
        assert!(
            !check_in(tauri_file, &other_statement).is_empty(),
            "another statement"
        );
    }
    let one_lint = "fn main() {\n#[expect(<lint>, reason = \"r\")]\nlet context = tauri::generate_context!();\n}";
    for tauri_file in TAURI_FILES {
        assert!(!check_in(tauri_file, one_lint).is_empty(), "one lint only");
    }
    let three = body.replace(", reason", ", extra, reason");
    for tauri_file in TAURI_FILES {
        assert!(!check_in(tauri_file, &three).is_empty(), "three lints");
    }
    let allow = body.replace("#[expect", "#[allow");
    for tauri_file in TAURI_FILES {
        assert!(
            !check_in(tauri_file, &allow).is_empty(),
            "{tauri_file}: allow is not expect"
        );
    }
}

#[test]
fn group_rule_rejects_silencing_levels_and_admits_deny_or_forbid() {
    let group = |text: &str| {
        let expanded = text
            .replace("<style>", LINT_GROUPS[0])
            .replace("<all>", LINT_GROUPS[1]);
        let ast = syn::parse_file(&expanded).expect("valid fixture");
        check_groups("core/src/x.rs", &ast)
    };
    for bad in [
        "#[allow(<style>)] fn f() {}",
        "#![allow(<all>)]",
        "#[expect(<style>)] fn f() {}",
        "#[warn(<all>)] fn f() {}",
        "#[cfg_attr(test, allow(<style>))] fn f() {}",
        "macro_rules! m { () => { #[allow(<all>)] fn f() {} }; }",
    ] {
        assert!(!group(bad).is_empty(), "{bad}");
    }
    for ok in [
        "#[deny(<style>)] fn f() {}",
        "#[forbid(<all>)] fn f() {}",
        "#[cfg_attr(test, deny(<all>))] fn f() {}",
        "#[allow(<style>_longer)] fn f() {}",
        "/// <style> <all>\nfn f() {}",
    ] {
        assert!(group(ok).is_empty(), "{ok}");
    }
}

#[test]
fn containment_counter_ignores_comments_strings_and_tests() {
    let src = r#"
        /// `starts_with_identity` `x.holds_spelled("a")`
        fn prod(x: &X) {
            let _ = "starts_with_identity .holds_spelled("; // path_within_str
            /* proper_ancestors x.rebased(a, b) */
            let _ = x.holds_spelled("/proc");
            let _ = x.rebased(a, b);
        }
        #[cfg(test)]
        mod tests {
            fn t(x: &X) {
                let _ = starts_with_identity();
                let _ = x.holds_spelled("/tmp");
            }
        }
    "#;
    let tokens = production_tokens(&ral_lint::parse_production_str(src));
    let mut counts = BTreeMap::new();
    count_containment_helpers(tokens, &mut counts);
    assert_eq!(
        counts,
        BTreeMap::from([(".holds_spelled(", 1), (".rebased(", 1)])
    );
}
