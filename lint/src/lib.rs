//! `syn`-based source analysis for the architecture rules in `tests/arch`.

#![allow(
    clippy::disallowed_methods,
    reason = "source scans, not production code"
)]

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use syn::punctuated::Punctuated;
use syn::visit_mut::VisitMut;

/// A crate's module graph: each top-level module (`lib` for the crate root),
/// mapping every depended-on top-level module to a witness `file:line`.
///
/// The crate root (`lib`, depth 0) is top-of-DAG orchestration and re-export
/// wiring: bare relative module paths in `lib.rs` / `main.rs` are not recorded
/// as `lib -> submodule` edges, so submodules can reference root items
/// (`crate::PRELUDE`, `crate::DEFINITIONS`, etc.) as `submodule -> lib` without
/// creating cycles through `lib`.
pub type Graph = BTreeMap<String, BTreeMap<String, String>>;

/// The workspace root: the parent of this crate's directory.
///
/// # Panics
/// If the crate's directory has no parent.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("lint/ has a parent (the workspace root)")
        .to_path_buf()
}

/// Every `.rs` file under `dir`, sorted, skipping build output, dependencies
/// and hidden folders.
///
/// # Panics
/// If a directory cannot be read.
pub fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries =
            std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
        for entry in entries {
            let entry = entry.unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
            let (path, name) = (entry.path(), entry.file_name());
            if path.is_dir() {
                let skipped = name == "target" || name == "node_modules";
                if !skipped && !name.to_string_lossy().starts_with('.') {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

// ── Kleene `#[cfg]` evaluation ────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kleene {
    False,
    Unknown,
    True,
}

fn eval_cfg_meta(meta: &syn::Meta) -> Kleene {
    match meta {
        syn::Meta::Path(path) if path.is_ident("test") => Kleene::False,
        syn::Meta::NameValue(nv) if nv.path.is_ident("feature") => {
            if matches!(
                &nv.value,
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) if s.value() == "test-util"
            ) {
                Kleene::False
            } else {
                Kleene::Unknown
            }
        }
        syn::Meta::List(list) if list.path.is_ident("not") => {
            let Ok(inner) = list.parse_args::<syn::Meta>() else {
                return Kleene::Unknown;
            };
            match eval_cfg_meta(&inner) {
                Kleene::False => Kleene::True,
                Kleene::True => Kleene::False,
                Kleene::Unknown => Kleene::Unknown,
            }
        }
        syn::Meta::List(list) if list.path.is_ident("all") => {
            let Ok(items) =
                list.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            else {
                return Kleene::Unknown;
            };
            let mut acc = Kleene::True;
            for item in &items {
                match eval_cfg_meta(item) {
                    Kleene::False => return Kleene::False,
                    Kleene::Unknown => acc = Kleene::Unknown,
                    Kleene::True => {}
                }
            }
            acc
        }
        syn::Meta::List(list) if list.path.is_ident("any") => {
            let Ok(items) =
                list.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            else {
                return Kleene::Unknown;
            };
            let mut acc = Kleene::False;
            for item in &items {
                match eval_cfg_meta(item) {
                    Kleene::True => return Kleene::True,
                    Kleene::Unknown => acc = Kleene::Unknown,
                    Kleene::False => {}
                }
            }
            acc
        }
        _ => Kleene::Unknown,
    }
}

/// Whether any `#[cfg(...)]` in `attrs` evaluates to `False` under 3-valued
/// Kleene logic with `test = False`, `feature = "test-util" = False`, and every
/// other predicate `Unknown`.
pub fn cfg_is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| eval_cfg_meta(&meta) == Kleene::False)
    })
}

// ── Production AST pruning & tokenization ─────────────────────────────

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::ExternCrate(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::ForeignMod(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Macro(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::TraitAlias(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

fn impl_item_attrs(item: &syn::ImplItem) -> &[syn::Attribute] {
    match item {
        syn::ImplItem::Const(i) => &i.attrs,
        syn::ImplItem::Fn(i) => &i.attrs,
        syn::ImplItem::Type(i) => &i.attrs,
        syn::ImplItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn trait_item_attrs(item: &syn::TraitItem) -> &[syn::Attribute] {
    match item {
        syn::TraitItem::Const(i) => &i.attrs,
        syn::TraitItem::Fn(i) => &i.attrs,
        syn::TraitItem::Type(i) => &i.attrs,
        syn::TraitItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn foreign_item_attrs(item: &syn::ForeignItem) -> &[syn::Attribute] {
    match item {
        syn::ForeignItem::Fn(i) => &i.attrs,
        syn::ForeignItem::Static(i) => &i.attrs,
        syn::ForeignItem::Type(i) => &i.attrs,
        syn::ForeignItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn expr_attrs(expr: &syn::Expr) -> &[syn::Attribute] {
    match expr {
        syn::Expr::Array(e) => &e.attrs,
        syn::Expr::Assign(e) => &e.attrs,
        syn::Expr::Async(e) => &e.attrs,
        syn::Expr::Await(e) => &e.attrs,
        syn::Expr::Binary(e) => &e.attrs,
        syn::Expr::Block(e) => &e.attrs,
        syn::Expr::Break(e) => &e.attrs,
        syn::Expr::Call(e) => &e.attrs,
        syn::Expr::Cast(e) => &e.attrs,
        syn::Expr::Closure(e) => &e.attrs,
        syn::Expr::Const(e) => &e.attrs,
        syn::Expr::Continue(e) => &e.attrs,
        syn::Expr::Field(e) => &e.attrs,
        syn::Expr::ForLoop(e) => &e.attrs,
        syn::Expr::Group(e) => &e.attrs,
        syn::Expr::If(e) => &e.attrs,
        syn::Expr::Index(e) => &e.attrs,
        syn::Expr::Infer(e) => &e.attrs,
        syn::Expr::Let(e) => &e.attrs,
        syn::Expr::Lit(e) => &e.attrs,
        syn::Expr::Loop(e) => &e.attrs,
        syn::Expr::Macro(e) => &e.attrs,
        syn::Expr::Match(e) => &e.attrs,
        syn::Expr::MethodCall(e) => &e.attrs,
        syn::Expr::Paren(e) => &e.attrs,
        syn::Expr::Path(e) => &e.attrs,
        syn::Expr::Range(e) => &e.attrs,
        syn::Expr::RawAddr(e) => &e.attrs,
        syn::Expr::Reference(e) => &e.attrs,
        syn::Expr::Repeat(e) => &e.attrs,
        syn::Expr::Return(e) => &e.attrs,
        syn::Expr::Struct(e) => &e.attrs,
        syn::Expr::Try(e) => &e.attrs,
        syn::Expr::TryBlock(e) => &e.attrs,
        syn::Expr::Tuple(e) => &e.attrs,
        syn::Expr::Unary(e) => &e.attrs,
        syn::Expr::Unsafe(e) => &e.attrs,
        syn::Expr::While(e) => &e.attrs,
        syn::Expr::Yield(e) => &e.attrs,
        _ => &[],
    }
}

fn stmt_attrs(stmt: &syn::Stmt) -> &[syn::Attribute] {
    match stmt {
        syn::Stmt::Local(l) => &l.attrs,
        syn::Stmt::Item(i) => item_attrs(i),
        syn::Stmt::Expr(e, _) => expr_attrs(e),
        syn::Stmt::Macro(m) => &m.attrs,
    }
}

fn fn_arg_attrs(arg: &syn::FnArg) -> &[syn::Attribute] {
    match arg {
        syn::FnArg::Receiver(r) => &r.attrs,
        syn::FnArg::Typed(p) => &p.attrs,
    }
}

fn generic_param_attrs(param: &syn::GenericParam) -> &[syn::Attribute] {
    match param {
        syn::GenericParam::Lifetime(l) => &l.attrs,
        syn::GenericParam::Type(t) => &t.attrs,
        syn::GenericParam::Const(c) => &c.attrs,
    }
}

fn retain_punctuated<T, P: Default>(punct: &mut Punctuated<T, P>, keep: impl FnMut(&T) -> bool) {
    let taken = std::mem::take(punct);
    *punct = taken.into_iter().filter(keep).collect();
}

struct PruneTestCfg;

impl VisitMut for PruneTestCfg {
    fn visit_file_mut(&mut self, i: &mut syn::File) {
        if cfg_is_test_only(&i.attrs) {
            i.attrs.clear();
            i.items.clear();
            return;
        }
        i.items.retain(|item| !cfg_is_test_only(item_attrs(item)));
        syn::visit_mut::visit_file_mut(self, i);
    }

    fn visit_item_mod_mut(&mut self, i: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut i.content {
            items.retain(|item| !cfg_is_test_only(item_attrs(item)));
        }
        syn::visit_mut::visit_item_mod_mut(self, i);
    }

    fn visit_item_impl_mut(&mut self, i: &mut syn::ItemImpl) {
        i.items
            .retain(|item| !cfg_is_test_only(impl_item_attrs(item)));
        syn::visit_mut::visit_item_impl_mut(self, i);
    }

    fn visit_item_trait_mut(&mut self, i: &mut syn::ItemTrait) {
        i.items
            .retain(|item| !cfg_is_test_only(trait_item_attrs(item)));
        syn::visit_mut::visit_item_trait_mut(self, i);
    }

    fn visit_item_foreign_mod_mut(&mut self, i: &mut syn::ItemForeignMod) {
        i.items
            .retain(|item| !cfg_is_test_only(foreign_item_attrs(item)));
        syn::visit_mut::visit_item_foreign_mod_mut(self, i);
    }

    fn visit_block_mut(&mut self, i: &mut syn::Block) {
        i.stmts.retain(|stmt| !cfg_is_test_only(stmt_attrs(stmt)));
        syn::visit_mut::visit_block_mut(self, i);
    }

    fn visit_fields_named_mut(&mut self, i: &mut syn::FieldsNamed) {
        retain_punctuated(&mut i.named, |f| !cfg_is_test_only(&f.attrs));
        syn::visit_mut::visit_fields_named_mut(self, i);
    }

    fn visit_fields_unnamed_mut(&mut self, i: &mut syn::FieldsUnnamed) {
        retain_punctuated(&mut i.unnamed, |f| !cfg_is_test_only(&f.attrs));
        syn::visit_mut::visit_fields_unnamed_mut(self, i);
    }

    fn visit_item_enum_mut(&mut self, i: &mut syn::ItemEnum) {
        retain_punctuated(&mut i.variants, |v| !cfg_is_test_only(&v.attrs));
        syn::visit_mut::visit_item_enum_mut(self, i);
    }

    fn visit_expr_match_mut(&mut self, i: &mut syn::ExprMatch) {
        i.arms.retain(|arm| !cfg_is_test_only(&arm.attrs));
        syn::visit_mut::visit_expr_match_mut(self, i);
    }

    fn visit_expr_struct_mut(&mut self, i: &mut syn::ExprStruct) {
        retain_punctuated(&mut i.fields, |f| !cfg_is_test_only(&f.attrs));
        syn::visit_mut::visit_expr_struct_mut(self, i);
    }

    fn visit_pat_struct_mut(&mut self, i: &mut syn::PatStruct) {
        retain_punctuated(&mut i.fields, |f| !cfg_is_test_only(&f.attrs));
        syn::visit_mut::visit_pat_struct_mut(self, i);
    }

    fn visit_expr_call_mut(&mut self, i: &mut syn::ExprCall) {
        retain_punctuated(&mut i.args, |a| !cfg_is_test_only(expr_attrs(a)));
        syn::visit_mut::visit_expr_call_mut(self, i);
    }

    fn visit_expr_method_call_mut(&mut self, i: &mut syn::ExprMethodCall) {
        retain_punctuated(&mut i.args, |a| !cfg_is_test_only(expr_attrs(a)));
        syn::visit_mut::visit_expr_method_call_mut(self, i);
    }

    fn visit_expr_array_mut(&mut self, i: &mut syn::ExprArray) {
        retain_punctuated(&mut i.elems, |e| !cfg_is_test_only(expr_attrs(e)));
        syn::visit_mut::visit_expr_array_mut(self, i);
    }

    fn visit_expr_tuple_mut(&mut self, i: &mut syn::ExprTuple) {
        retain_punctuated(&mut i.elems, |e| !cfg_is_test_only(expr_attrs(e)));
        syn::visit_mut::visit_expr_tuple_mut(self, i);
    }

    fn visit_signature_mut(&mut self, i: &mut syn::Signature) {
        retain_punctuated(&mut i.inputs, |a| !cfg_is_test_only(fn_arg_attrs(a)));
        syn::visit_mut::visit_signature_mut(self, i);
    }

    fn visit_generics_mut(&mut self, i: &mut syn::Generics) {
        retain_punctuated(&mut i.params, |p| !cfg_is_test_only(generic_param_attrs(p)));
        syn::visit_mut::visit_generics_mut(self, i);
    }
}

struct StripDocs;

impl VisitMut for StripDocs {
    fn visit_attributes_mut(&mut self, attrs: &mut Vec<syn::Attribute>) {
        attrs.retain(|attr| !attr.path().is_ident("doc"));
        for attr in attrs {
            self.visit_attribute_mut(attr);
        }
    }
}

/// Parses Rust source text and drops every node gated by a test-only `#[cfg]`.
///
/// # Panics
/// If `src` does not parse as valid Rust.
pub fn parse_production_str(src: &str) -> syn::File {
    let mut file = syn::parse_file(src).unwrap_or_else(|e| panic!("parse source: {e}"));
    PruneTestCfg.visit_file_mut(&mut file);
    file
}

/// Reads and parses `path`, dropping every node gated by a test-only `#[cfg]`.
///
/// # Panics
/// If `path` cannot be read or does not parse as valid Rust.
pub fn parse_production(path: &Path) -> syn::File {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut file =
        syn::parse_file(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
    PruneTestCfg.visit_file_mut(&mut file);
    file
}

/// Real Rust tokens of `file` with `#[doc = ...]` attributes stripped and
/// 1-based line spans preserved (zero comments, intact string literals).
pub fn production_tokens(file: &syn::File) -> TokenStream {
    let mut stripped = file.clone();
    StripDocs.visit_file_mut(&mut stripped);
    stripped.to_token_stream()
}

// ── Crate module tree & dependency graph ──────────────────────────────

struct LoadedUnit {
    top_module: String,
    file: PathBuf,
    depth: usize,
    tokens: TokenStream,
}

enum RootRef {
    Name(String, usize),
    Glob(usize),
    Alias(usize),
}

struct CrateWalk {
    modules: BTreeSet<String>,
    root_names: BTreeMap<String, String>,
    root_faults: Vec<RootRef>,
    files: Vec<(String, PathBuf)>,
    seen_files: BTreeSet<PathBuf>,
    units: Vec<LoadedUnit>,
}

fn path_attr(attrs: &[syn::Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| {
        let syn::Meta::NameValue(nv) = &attr.meta else {
            return None;
        };
        if !nv.path.is_ident("path") {
            return None;
        }
        if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) = &nv.value
        {
            Some(s.value())
        } else {
            None
        }
    })
}

fn has_macro_export(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| attr.path().is_ident("macro_export"))
}

fn root_item_ident(item: &syn::Item) -> Option<String> {
    let ident = match item {
        syn::Item::Const(i) => &i.ident,
        syn::Item::Enum(i) => &i.ident,
        syn::Item::ExternCrate(i) => i.rename.as_ref().map_or(&i.ident, |(_, r)| r),
        syn::Item::Fn(i) => &i.sig.ident,
        syn::Item::Macro(i) => i.ident.as_ref()?,
        syn::Item::Static(i) => &i.ident,
        syn::Item::Struct(i) => &i.ident,
        syn::Item::Trait(i) => &i.ident,
        syn::Item::TraitAlias(i) => &i.ident,
        syn::Item::Type(i) => &i.ident,
        syn::Item::Union(i) => &i.ident,
        _ => return None,
    };
    Some(ident.to_string())
}

fn collect_root_reexports(
    tree: &syn::UseTree,
    leading_colon: bool,
    target: Option<(&str, &str)>,
    known: &BTreeMap<String, String>,
    out: &mut BTreeMap<String, String>,
    faults: &mut Vec<RootRef>,
) {
    match tree {
        syn::UseTree::Path(p) => {
            let seg = p.ident.to_string();
            match target {
                None if !leading_colon && (seg == "crate" || seg == "self") => {
                    collect_root_reexports(&p.tree, false, None, known, out, faults);
                }
                None => {
                    let target_mod = if leading_colon {
                        "lib"
                    } else {
                        known.get(&seg).map_or("lib", String::as_str)
                    };
                    collect_root_reexports(
                        &p.tree,
                        false,
                        Some((target_mod, seg.as_str())),
                        known,
                        out,
                        faults,
                    );
                }
                Some((m, _)) => {
                    collect_root_reexports(
                        &p.tree,
                        false,
                        Some((m, seg.as_str())),
                        known,
                        out,
                        faults,
                    );
                }
            }
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.to_string();
            if let Some((m, prev)) = target {
                let exported = if name == "self" {
                    prev.to_owned()
                } else {
                    name
                };
                out.insert(exported, m.to_owned());
            } else if !leading_colon && let Some(m) = known.get(&name) {
                out.insert(name, m.clone());
            } else {
                out.insert(name, "lib".to_owned());
            }
        }
        syn::UseTree::Rename(r) => {
            let rename = r.rename.to_string();
            if rename == "_" {
                return;
            }
            if let Some((m, _)) = target {
                out.insert(rename, m.to_owned());
            } else if !leading_colon && (r.ident == "self" || r.ident == "crate") {
                faults.push(RootRef::Alias(r.ident.span().start().line));
            } else {
                let orig = r.ident.to_string();
                let target_mod = if leading_colon {
                    "lib"
                } else {
                    known.get(&orig).map_or("lib", String::as_str)
                };
                out.insert(rename, target_mod.to_owned());
            }
        }
        syn::UseTree::Group(g) => {
            for item in &g.items {
                collect_root_reexports(item, leading_colon, target, known, out, faults);
            }
        }
        syn::UseTree::Glob(g) => {
            if target.is_none() && !leading_colon {
                faults.push(RootRef::Glob(g.star_token.span.start().line));
            }
        }
    }
}

impl CrateWalk {
    fn load(crate_root: &Path) -> Self {
        let src_dir = crate_root
            .parent()
            .unwrap_or_else(|| panic!("crate root {} has no parent", crate_root.display()))
            .to_path_buf();
        let mut root_ast = parse_production(crate_root);
        StripDocs.visit_file_mut(&mut root_ast);

        let mut walk = Self {
            modules: BTreeSet::from(["lib".to_owned()]),
            root_names: BTreeMap::new(),
            root_faults: Vec::new(),
            files: vec![("lib".to_owned(), crate_root.to_path_buf())],
            seen_files: BTreeSet::from([crate_root.to_path_buf()]),
            units: Vec::new(),
        };
        walk.walk_items(&root_ast.items, "lib", crate_root, 0, &src_dir, &src_dir);

        let mut reexports = BTreeMap::new();
        for item in &root_ast.items {
            if let syn::Item::Use(u) = item
                && !matches!(u.vis, syn::Visibility::Inherited)
            {
                collect_root_reexports(
                    &u.tree,
                    u.leading_colon.is_some(),
                    None,
                    &walk.root_names,
                    &mut reexports,
                    &mut walk.root_faults,
                );
            }
        }
        walk.root_names.extend(reexports);
        walk
    }

    fn walk_items(
        &mut self,
        items: &[syn::Item],
        top_module: &str,
        file: &Path,
        depth: usize,
        child_dir: &Path,
        path_dir: &Path,
    ) {
        let mut own_tokens = TokenStream::new();
        for item in items {
            if depth == 0
                && let Some(ident) = root_item_ident(item)
            {
                self.root_names.insert(ident, "lib".to_owned());
            }
            match item {
                syn::Item::Mod(m) => {
                    m.vis.to_tokens(&mut own_tokens);
                    let mod_name = m.ident.to_string();
                    let child_top = if depth == 0 {
                        self.modules.insert(mod_name.clone());
                        self.root_names.insert(mod_name.clone(), mod_name.clone());
                        mod_name.as_str()
                    } else {
                        top_module
                    };
                    if let Some((_, inner_items)) = &m.content {
                        let next_dir = path_attr(&m.attrs)
                            .map_or_else(|| child_dir.join(&mod_name), |rel| path_dir.join(rel));
                        self.walk_items(
                            inner_items,
                            child_top,
                            file,
                            depth + 1,
                            &next_dir,
                            &next_dir,
                        );
                    } else {
                        let (next_file, next_child_dir, next_path_dir) =
                            resolve_external_mod(file, &mod_name, &m.attrs, child_dir, path_dir);
                        if self.seen_files.insert(next_file.clone()) {
                            self.files.push((child_top.to_owned(), next_file.clone()));
                        }
                        let mut child_ast = parse_production(&next_file);
                        StripDocs.visit_file_mut(&mut child_ast);
                        self.walk_items(
                            &child_ast.items,
                            child_top,
                            &next_file,
                            depth + 1,
                            &next_child_dir,
                            &next_path_dir,
                        );
                    }
                }
                syn::Item::Macro(m) => {
                    if m.mac.path.is_ident("include") {
                        continue;
                    }
                    if has_macro_export(&m.attrs)
                        && let Some(ident) = &m.ident
                    {
                        self.root_names
                            .insert(ident.to_string(), top_module.to_owned());
                    }
                    item.to_tokens(&mut own_tokens);
                }
                _ => {
                    item.to_tokens(&mut own_tokens);
                }
            }
        }
        self.units.push(LoadedUnit {
            top_module: top_module.to_owned(),
            file: file.to_path_buf(),
            depth,
            tokens: own_tokens,
        });
    }
}

fn resolve_external_mod(
    parent_file: &Path,
    mod_name: &str,
    attrs: &[syn::Attribute],
    child_dir: &Path,
    path_dir: &Path,
) -> (PathBuf, PathBuf, PathBuf) {
    if let Some(rel) = path_attr(attrs) {
        let next_file = path_dir.join(&rel);
        assert!(
            next_file.is_file(),
            "missing #[path = \"{rel}\"] module `{mod_name}` declared in {} (expected {})",
            parent_file.display(),
            next_file.display()
        );
        let dir = next_file.parent().unwrap_or(path_dir).to_path_buf();
        return (next_file, dir.clone(), dir);
    }
    let cand_rs = child_dir.join(format!("{mod_name}.rs"));
    if cand_rs.is_file() {
        return (cand_rs, child_dir.join(mod_name), child_dir.to_path_buf());
    }
    let cand_mod = child_dir.join(mod_name).join("mod.rs");
    if cand_mod.is_file() {
        let dir = child_dir.join(mod_name);
        return (cand_mod, dir.clone(), dir);
    }
    panic!(
        "missing external module `{mod_name}` declared in {} (tried {} and {})",
        parent_file.display(),
        cand_rs.display(),
        cand_mod.display()
    );
}

/// Whether `tts[at]` and `tts[at + 1]` form a joint `::` path separator.
pub fn is_colon2(tts: &[TokenTree], at: usize) -> bool {
    matches!(
        (tts.get(at), tts.get(at + 1)),
        (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
            if a.as_char() == ':' && a.spacing() == Spacing::Joint && b.as_char() == ':'
    )
}

fn is_ident(tts: &[TokenTree], at: usize, expected: &str) -> bool {
    matches!(tts.get(at), Some(TokenTree::Ident(id)) if id == expected)
}

fn count_supers(tts: &[TokenTree], start: usize) -> (usize, usize) {
    let mut count = 0;
    let mut pos = start;
    while let Some(TokenTree::Ident(s)) = tts.get(pos)
        && s == "super"
        && is_colon2(tts, pos + 1)
    {
        count += 1;
        pos += 3;
    }
    (count, pos)
}

fn consume_root_target(tts: &[TokenTree], at: usize, out: &mut Vec<RootRef>) -> usize {
    match tts.get(at) {
        Some(TokenTree::Ident(name)) if name == "self" && is_ident(tts, at + 1, "as") => {
            out.push(RootRef::Alias(name.span().start().line));
            at + 2
        }
        Some(TokenTree::Ident(name)) if name == "self" && is_colon2(tts, at + 1) => {
            consume_root_target(tts, at + 3, out)
        }
        Some(TokenTree::Ident(name)) => {
            out.push(RootRef::Name(name.to_string(), name.span().start().line));
            at + 1
        }
        Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => {
            collect_use_group(g.stream(), 0, out);
            at + 1
        }
        Some(TokenTree::Punct(p)) if p.as_char() == '*' => {
            out.push(RootRef::Glob(p.span().start().line));
            at + 1
        }
        Some(TokenTree::Punct(p)) if p.as_char() == '$' => at + 1,
        _ => at,
    }
}

fn collect_use_group(tokens: TokenStream, remaining_hops: usize, out: &mut Vec<RootRef>) {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    for chunk in tts.split(|tt| matches!(tt, TokenTree::Punct(p) if p.as_char() == ',')) {
        if chunk.is_empty() {
            continue;
        }
        if remaining_hops == 0 {
            let _ = consume_root_target(chunk, 0, out);
            continue;
        }
        let (count, pos) = count_supers(chunk, 0);
        if count == remaining_hops {
            let _ = consume_root_target(chunk, pos, out);
        } else if count + 1 == remaining_hops
            && is_ident(chunk, pos, "super")
            && is_ident(chunk, pos + 1, "as")
        {
            out.push(RootRef::Alias(chunk[pos].span().start().line));
        } else if count > 0
            && count < remaining_hops
            && let Some(TokenTree::Group(g)) = chunk.get(pos)
            && g.delimiter() == Delimiter::Brace
        {
            collect_use_group(g.stream(), remaining_hops - count, out);
        }
    }
}

fn scan_root_refs(tokens: TokenStream, depth: usize, out: &mut Vec<RootRef>) {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < tts.len() {
        match &tts[i] {
            TokenTree::Ident(id) if id == "crate" && is_colon2(&tts, i + 1) => {
                i = consume_root_target(&tts, i + 3, out);
            }
            TokenTree::Ident(id) if id == "crate" && is_ident(&tts, i + 1, "as") => {
                out.push(RootRef::Alias(id.span().start().line));
                i += 2;
            }
            TokenTree::Ident(id)
                if id == "extern"
                    && is_ident(&tts, i + 1, "crate")
                    && is_ident(&tts, i + 2, "self")
                    && is_ident(&tts, i + 3, "as") =>
            {
                out.push(RootRef::Alias(id.span().start().line));
                i += 4;
            }
            TokenTree::Ident(id) if id == "super" => {
                let (count, pos) = count_supers(&tts, i);
                if depth > 0 && count == depth {
                    i = consume_root_target(&tts, pos, out);
                } else if depth > 0
                    && count + 1 == depth
                    && is_ident(&tts, pos, "super")
                    && is_ident(&tts, pos + 1, "as")
                {
                    out.push(RootRef::Alias(id.span().start().line));
                    i = pos + 2;
                } else if depth > 0
                    && count > 0
                    && count < depth
                    && let Some(TokenTree::Group(g)) = tts.get(pos)
                    && g.delimiter() == Delimiter::Brace
                {
                    collect_use_group(g.stream(), depth - count, out);
                    i = pos + 1;
                } else if is_ident(&tts, pos, "super") {
                    i = pos + 1;
                } else {
                    i = pos.max(i + 1);
                }
            }
            TokenTree::Group(g) => {
                scan_root_refs(g.stream(), depth, out);
                i += 1;
            }
            _ => i += 1,
        }
    }
}

/// `path` relative to `base` (falling back to `path`), formatted with `/`
/// separators.
pub fn shown_path(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn record_root_ref(
    root_names: &BTreeMap<String, String>,
    graph: &mut Graph,
    top_module: &str,
    shown: &str,
    r: &RootRef,
) {
    match r {
        RootRef::Glob(line) => panic!(
            "root-reaching glob import at {shown}:{line}: `use crate::*` and \
             root-reaching `super::*` obscure the module dependency graph; \
             import explicit modules or items instead"
        ),
        RootRef::Alias(line) => panic!(
            "crate root alias at {shown}:{line}: `use crate as …`, root-reaching \
             `super as …`, and `crate::{{self as …}}` obscure the module dependency \
             graph; name `crate::…` directly instead"
        ),
        RootRef::Name(name, line) => {
            let target = if name == "self" {
                "lib"
            } else if let Some(m) = root_names.get(name) {
                m.as_str()
            } else {
                panic!(
                    "unresolvable root path `crate::{name}` at {shown}:{line} \
                     (not a top-level module, root item, root `pub use`, or \
                     `#[macro_export]` macro)"
                );
            };
            if target != top_module {
                graph
                    .entry(top_module.to_owned())
                    .or_default()
                    .entry(target.to_owned())
                    .or_insert_with(|| format!("{shown}:{line}"));
            }
        }
    }
}

/// Every production source file reached through the `mod` tree of `crate_root`
/// (`lib.rs` or `main.rs`), paired with its top-level module name.
///
/// The crate root is named `lib`. Test-only modules are skipped without opening
/// them, and `include!` invocations are ignored.
///
/// # Panics
/// If any reachable source file is missing, unreadable, or fails to parse.
pub fn production_files(crate_root: &Path) -> Vec<(String, PathBuf)> {
    CrateWalk::load(crate_root).files
}

/// The production module graph of the crate rooted at `crate_root` (`lib.rs` or
/// `main.rs`).
///
/// Follows the `mod` tree (honouring relative `#[path]`, skipping test-only
/// modules without opening them, ignoring `include!`), resolving `crate::X`,
/// `$crate::X`, root-reaching `super::` chains at module depth `d`, root
/// `pub use` re-exports, and `#[macro_export]` macros to top-level modules
/// (`lib` for root items).
///
/// Bare relative module paths in the crate root (`lib.rs` / `main.rs`, depth 0)
/// are intentionally not recorded as `lib -> submodule` edges: the crate root
/// is top-of-DAG orchestration and re-export wiring, while submodules may
/// reference root items (`crate::PRELUDE`, `crate::DEFINITIONS`, etc.) as
/// `submodule -> lib` without introducing cycles through `lib`. Root `pub use`
/// items instead populate `root_names` so submodule `crate::Reexported` paths
/// resolve directly to the defining module.
///
/// # Panics
/// If any reachable source file is missing, unreadable, or fails to parse; if a
/// production `crate::` or root-reaching `super::` path cannot be resolved; or
/// if production code uses a root-reaching glob (`crate::*`, root-reaching
/// `super::*`) or crate root alias (`crate as …`, root-reaching `super as …`,
/// `crate::{self as …}`, `extern crate self as …`).
pub fn crate_graph(crate_root: &Path) -> Graph {
    let src_dir = crate_root
        .parent()
        .unwrap_or_else(|| panic!("crate root {} has no parent", crate_root.display()));
    let CrateWalk {
        modules,
        root_names,
        root_faults,
        units,
        ..
    } = CrateWalk::load(crate_root);
    let mut graph: Graph = modules.into_iter().map(|m| (m, BTreeMap::new())).collect();

    let root_shown = shown_path(src_dir, crate_root);
    for fault in &root_faults {
        record_root_ref(&root_names, &mut graph, "lib", &root_shown, fault);
    }

    for unit in units {
        let mut refs = Vec::new();
        scan_root_refs(unit.tokens, unit.depth, &mut refs);
        let shown = shown_path(src_dir, &unit.file);
        for r in &refs {
            record_root_ref(&root_names, &mut graph, &unit.top_module, &shown, r);
        }
    }
    graph
}

/// A path of edges from `from` to `to` in `g`, if there is one.
///
/// # Panics
/// If `from`, or a module reached from it, is not in `g`.
pub fn path<'a>(g: &'a Graph, from: &'a str, to: &str) -> Option<Vec<&'a str>> {
    fn go<'a>(
        g: &'a Graph,
        at: &'a str,
        to: &str,
        seen: &mut BTreeSet<&'a str>,
    ) -> Option<Vec<&'a str>> {
        if at == to {
            return Some(vec![at]);
        }
        seen.insert(at).then_some(())?;
        g[at].keys().find_map(|next| {
            let mut tail = go(g, next, to, seen)?;
            tail.insert(0, at);
            Some(tail)
        })
    }
    go(g, from, to, &mut BTreeSet::new())
}

fn format_edges(g: &Graph, chain: &[&str]) -> String {
    let mut out = String::new();
    for edge in chain.windows(2) {
        let (from, to) = (edge[0], edge[1]);
        let at = &g[from][to];
        let _ = writeln!(out, "  {from} -> {to}: {at}");
    }
    out
}

/// Asserts that `g` is acyclic and that, for each `(below, above)` in
/// `layered`, `below` does not reach `above`.
///
/// # Panics
/// On a cycle, on a layer naming a module not in `g`, or on a violated layer.
pub fn assert_layered(g: &Graph, layered: &[(&str, &str)]) {
    for (module, deps) in g {
        for dep in deps.keys() {
            if let Some(back) = path(g, dep, module) {
                let mut cycle = vec![module.as_str()];
                cycle.extend(back);
                panic!(
                    "cycle {} (cut one of these edges):\n{}",
                    cycle.join(" -> "),
                    format_edges(g, &cycle)
                );
            }
        }
    }
    for (below, above) in layered {
        assert!(
            g.contains_key(*below) && g.contains_key(*above),
            "no module `{below}` or `{above}`"
        );
        if let Some(p) = path(g, below, above) {
            panic!(
                "`{below}` must sit below `{above}`, yet {}:\n{}",
                p.join(" -> "),
                format_edges(g, &p)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn temp_crate(files: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().expect("create temp crate dir");
        for &(rel, body) in files {
            let full = dir.path().join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(&full, body).expect("write fixture file");
        }
        dir
    }

    fn idents_of(tokens: TokenStream) -> Vec<(usize, String)> {
        fn go(tokens: TokenStream, out: &mut Vec<(usize, String)>) {
            for tt in tokens {
                match tt {
                    TokenTree::Ident(id) => out.push((id.span().start().line, id.to_string())),
                    TokenTree::Group(g) => go(g.stream(), out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        go(tokens, &mut out);
        out
    }

    fn attrs_of(src: &str) -> Vec<syn::Attribute> {
        let file = syn::parse_file(src).expect("valid fixture");
        item_attrs(&file.items[0]).to_vec()
    }

    #[test]
    fn kleene_cfg_pruning() {
        for test_only in [
            "#[cfg(test)] fn f() {}",
            r#"#[cfg(feature = "test-util")] fn f() {}"#,
            "#[cfg(all(test, unix))] fn f() {}",
            r#"#[cfg(all(unix, feature = "test-util"))] fn f() {}"#,
            r#"#[cfg(any(test, feature = "test-util"))] fn f() {}"#,
            "#[cfg(not(not(test)))] fn f() {}",
            "#[cfg(all(not(test), test))] fn f() {}",
            r#"#[cfg(not(all(not(test), not(feature = "test-util"))))] fn f() {}"#,
            "#[cfg(unix)] #[cfg(test)] fn f() {}",
            "#[cfg(any())] fn f() {}",
        ] {
            assert!(
                cfg_is_test_only(&attrs_of(test_only)),
                "expected test-only: {test_only}"
            );
        }

        for production in [
            "fn f() {}",
            "#[cfg(unix)] fn f() {}",
            "#[cfg(not(test))] fn f() {}",
            r#"#[cfg(not(feature = "test-util"))] fn f() {}"#,
            "#[cfg(not(unix))] fn f() {}",
            "#[cfg(any(test, unix))] fn f() {}",
            "#[cfg(any(unix, test))] fn f() {}",
            r#"#[cfg(any(test, feature = "test-util", unix))] fn f() {}"#,
            "#[cfg(any(not(test), test))] fn f() {}",
            "#[cfg(all(unix, any(test, windows)))] fn f() {}",
            r#"#[cfg(feature = "test")] fn f() {}"#,
            "#[cfg(all())] fn f() {}",
            "#[derive(test)] struct S;",
        ] {
            assert!(
                !cfg_is_test_only(&attrs_of(production)),
                "expected production: {production}"
            );
        }
    }

    #[test]
    fn prunes_test_only_nodes_across_ast_positions() {
        let src = r#"
            struct S {
                keep_field: u8,
                #[cfg(test)]
                drop_field: u8,
            }
            struct T(u8, #[cfg(feature = "test-util")] u16);
            enum E {
                Keep,
                #[cfg(any(test, feature = "test-util"))]
                DropVariant,
            }
            trait Tr {
                fn keep_trait(&self);
                #[cfg(test)]
                fn drop_trait(&self);
            }
            impl S {
                fn keep_impl(&self, x: E) -> Self {
                    #[cfg(test)]
                    let drop_local = 1;
                    #[cfg(test)]
                    fn drop_stmt_item() {}
                    #[cfg(test)]
                    drop_stmt_macro!();
                    #[cfg(test)]
                    if true {
                        drop_stmt_expr();
                    }
                    match x {
                        E::Keep => {}
                        #[cfg(test)]
                        E::DropVariant => drop_arm(),
                    }
                    Self {
                        keep_field: 0,
                        #[cfg(test)]
                        drop_field: 1,
                    }
                }
                #[cfg(test)]
                fn drop_impl(&self) {}
            }
        "#;
        let tokens = production_tokens(&parse_production_str(src));
        let names: Vec<String> = idents_of(tokens).into_iter().map(|(_, n)| n).collect();
        for kept in ["keep_field", "Keep", "keep_trait", "keep_impl"] {
            assert!(names.iter().any(|n| n == kept), "missing `{kept}`");
        }
        for dropped in [
            "drop_field",
            "u16",
            "DropVariant",
            "drop_trait",
            "drop_local",
            "drop_stmt_item",
            "drop_stmt_macro",
            "drop_stmt_expr",
            "drop_arm",
            "drop_impl",
        ] {
            assert!(!names.iter().any(|n| n == dropped), "kept `{dropped}`");
        }
    }

    #[test]
    fn production_items_after_inline_cfg_test_mod_are_preserved() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", "pub fn target() {}\n"),
            (
                "src/a.rs",
                r"
                #[cfg(test)]
                mod tests {
                    use crate::nope_in_test;
                }

                pub fn after_tests() {
                    crate::b::target();
                }
                ",
            ),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["a"].contains_key("b"), "graph: {g:?}");
    }

    #[test]
    fn url_in_string_literal_and_comments_are_handled_by_lexer() {
        let src = r#"
            /// Doc comment mentioning `crate::nope` and `Shell`
            pub fn f() -> &'static str {
                let url = "https://example.com/a/b"; // trailing comment crate::nope
                /* block comment crate::nope Shell */
                url
            }
        "#;
        let tokens = production_tokens(&parse_production_str(src));
        let rendered = tokens.to_string();
        assert!(
            rendered.contains("\"https://example.com/a/b\""),
            "string literal lost: {rendered}"
        );
        let idents = idents_of(tokens);
        assert!(
            !idents.iter().any(|(_, n)| n == "nope" || n == "Shell"),
            "comment or doc leaked: {idents:?}"
        );
        assert!(
            idents.iter().any(|(line, n)| *line == 4 && n == "url"),
            "line span wrong: {idents:?}"
        );

        // Old `split_once("//")` truncated code after `"https://..."` on the same line.
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", "pub fn target() {}\n"),
            (
                "src/a.rs",
                r#"
                pub fn f() {
                    let _ = "https://example.com"; crate::b::target(); // crate::nope
                    /* crate::nope */
                    let _ = "crate::nope";
                }
                "#,
            ),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["a"].contains_key("b"), "graph: {g:?}");
    }

    #[test]
    fn super_depth_resolution() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
            ("src/b.rs", "pub fn from_b() {}\n"),
            ("src/c.rs", "pub fn from_c() {}\n"),
            (
                "src/a.rs",
                r"
                mod mid;
                pub fn sibling_in_a() {}
                mod inline_child {
                    // depth 2: single `super::` stays in `a`, double reaches root `c`
                    use super::sibling_in_a;
                    use super::super::c::from_c;
                }
                ",
            ),
            (
                "src/a/mid.rs",
                r"
                mod leaf {
                    // depth 3: triple `super::` reaches root `b`
                    use super::super::super::b::from_b;
                }
                ",
            ),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["a"].contains_key("b"), "graph: {g:?}");
        assert!(g["a"].contains_key("c"), "graph: {g:?}");
        assert!(!g["a"].contains_key("a"), "self-edge in graph: {g:?}");
    }

    #[test]
    fn root_pub_use_reexports_resolve_to_defining_module() {
        let tmp = temp_crate(&[
            (
                "src/lib.rs",
                r"
                pub mod lower;
                pub mod upper;
                pub use upper::inner::{Thing, Other as Renamed};
                ",
            ),
            (
                "src/upper.rs",
                "pub mod inner { pub struct Thing; pub struct Other; }\n",
            ),
            (
                "src/lower.rs",
                r"
                use crate::Thing;
                use crate::{Renamed};
                ",
            ),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["lower"].contains_key("upper"), "graph: {g:?}");
    }

    #[test]
    fn macro_export_and_dollar_crate_resolve_to_defining_module() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod caller;\npub mod macros;\n"),
            (
                "src/macros.rs",
                r"
                #[macro_export]
                macro_rules! exported {
                    ($x:ident) => {
                        let _ = $crate::macros::helper();
                        let _ = $crate::$x;
                    };
                }
                pub fn helper() {}
                ",
            ),
            (
                "src/caller.rs",
                "pub fn f() { crate::exported!(helper); }\n",
            ),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["caller"].contains_key("macros"), "graph: {g:?}");
        assert!(g["macros"].is_empty(), "graph: {g:?}");
    }

    #[test]
    fn path_attr_skipped_test_mod_and_include_ignored() {
        let tmp = temp_crate(&[
            (
                "src/lib.rs",
                r#"
                pub mod a;
                pub mod b;
                #[cfg(test)]
                mod nonexistent_test_mod;
                pub mod generated {
                    include!(concat!(env!("OUT_DIR"), "/missing.rs"));
                }
                "#,
            ),
            ("src/b.rs", "pub fn f() {}\n"),
            (
                "src/a.rs",
                r#"
                #[path = "custom_sub.rs"]
                mod sub;
                "#,
            ),
            ("src/custom_sub.rs", "use crate::b::f;\n"),
        ]);
        let g = crate_graph(&tmp.path().join("src/lib.rs"));
        assert!(g["a"].contains_key("b"), "graph: {g:?}");
        assert!(g.contains_key("generated"), "graph: {g:?}");
        assert!(!g.contains_key("nonexistent_test_mod"), "graph: {g:?}");
    }

    #[test]
    #[should_panic(expected = "unresolvable root path `crate::nope`")]
    fn unresolvable_crate_path_panics() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\n"),
            ("src/a.rs", "use crate::nope::Missing;\n"),
        ]);
        let _ = crate_graph(&tmp.path().join("src/lib.rs"));
    }

    #[test]
    #[should_panic(expected = "root-reaching glob import at a.rs:1")]
    fn crate_glob_panics() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", ""),
            ("src/a.rs", "use crate::*;\n"),
        ]);
        let _ = crate_graph(&tmp.path().join("src/lib.rs"));
    }

    #[test]
    #[should_panic(expected = "crate root alias at a.rs:1")]
    fn crate_alias_panics() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", ""),
            ("src/a.rs", "use crate as root;\n"),
        ]);
        let _ = crate_graph(&tmp.path().join("src/lib.rs"));
    }

    #[test]
    #[should_panic(expected = "root-reaching glob import at a.rs:1")]
    fn root_reaching_super_glob_panics() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", ""),
            ("src/a.rs", "use super::*;\n"),
        ]);
        let _ = crate_graph(&tmp.path().join("src/lib.rs"));
    }

    #[test]
    #[should_panic(expected = "crate root alias at a.rs:1")]
    fn root_reaching_super_alias_panics() {
        let tmp = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", ""),
            ("src/a.rs", "use super as root;\n"),
        ]);
        let _ = crate_graph(&tmp.path().join("src/lib.rs"));
    }

    #[test]
    fn nested_root_globs_and_aliases_panic_while_non_root_super_is_allowed() {
        let rejected = [
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "use crate::{b, *};\n",
                "root-reaching glob import at a.rs:1",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "use crate::{self as root};\n",
                "crate root alias at a.rs:1",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "mod child {\n    use super::super::*;\n}\n",
                "root-reaching glob import at a.rs:2",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "mod child {\n    use super::super as root;\n}\n",
                "crate root alias at a.rs:2",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "mod child {\n    use super::{super::*};\n}\n",
                "root-reaching glob import at a.rs:2",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "mod child {\n    use super::{super as root};\n}\n",
                "crate root alias at a.rs:2",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\n",
                "extern crate self as root;\n",
                "crate root alias at a.rs:1",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\npub use self as root;\n",
                "",
                "crate root alias at lib.rs:3",
            ),
            (
                "src/lib.rs",
                "pub mod a;\npub mod b;\npub use self::*;\n",
                "",
                "root-reaching glob import at lib.rs:3",
            ),
        ];

        for (root_rel, lib_src, a_src, expected) in rejected {
            let tmp = temp_crate(&[(root_rel, lib_src), ("src/b.rs", ""), ("src/a.rs", a_src)]);
            let root = tmp.path().join(root_rel);
            let err = std::panic::catch_unwind(|| crate_graph(&root))
                .expect_err("expected crate_graph to fail closed");
            let msg = err
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| err.downcast_ref::<&str>().copied())
                .unwrap_or("<non-string panic>");
            assert!(
                msg.contains(expected),
                "expected panic containing `{expected}`, got `{msg}`"
            );
        }

        // Single-hop `super::*` and `super as` inside depth-2 submodules stay
        // within top-level module `a` and must not trip the root-reaching guard.
        let ok = temp_crate(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/b.rs", "pub fn f() {}\n"),
            (
                "src/a.rs",
                r"
                pub fn helper() {}
                mod child {
                    use super::*;
                    use super as parent;
                    use crate::b::{self as b_mod, f};
                }
                ",
            ),
        ]);
        let g = crate_graph(&ok.path().join("src/lib.rs"));
        assert!(g["a"].contains_key("b"), "graph: {g:?}");
    }
}
