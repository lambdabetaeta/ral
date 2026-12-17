//! Architecture token guards for the run host-API cutover.
//!
//! [[decisions/260618_run-turn-is-host-api]] makes the run entry
//! (`Shell::run`) / `RunRequest` / `RunReport` the only host-facing
//! evaluation seam. These token scans hold two lexical consequences of
//! that boundary:
//!
//!   - `ral_core` names no async runtime — tokio never enters core; the seam
//!     is a synchronous `EventSink` taking a `Value`, and the host owns its
//!     concurrency model.
//!   - host crates (`ral`, `exarch`) name no `arm_lifetime` — a host states a
//!     wall clock in its `RunRequest` and core arms the process lifetime
//!     from it, so no host reaches past it into core's reaper to time a
//!     run by hand.
//!
//! The invariant being guarded is itself lexical — "this identifier does not
//! occur in production code here" — so a token scan over `production_tokens`
//! is the right instrument. This test file lives under `lint/tests/`, outside
//! every scanned `src/` tree, so it never matches itself.

use proc_macro2::{TokenStream, TokenTree};
use ral_lint::{parse_production, production_tokens, rust_files, workspace_root};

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

/// Collect `path:line` for every production identifier equal to `needle` under
/// `<root>/<crate_src>`.
fn scan(crate_src: &str, needle: &str) -> Vec<String> {
    let dir = workspace_root().join(crate_src);
    let mut sites = Vec::new();
    for file in rust_files(&dir) {
        let tokens = production_tokens(&parse_production(&file));
        for line in ident_lines(tokens, needle) {
            sites.push(format!("  {}:{line}", file.display()));
        }
    }
    sites
}

/// Assert no production `.rs` file under `<root>/<crate_src>` contains an
/// identifier equal to `needle`; on failure, list the offending sites.
fn assert_absent(crate_src: &str, needle: &str) {
    let sites = scan(crate_src, needle);
    assert!(
        sites.is_empty(),
        "`{needle}` must not appear in `{crate_src}` (run-turn-is-host-api cutover):\n{}",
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
    assert_absent("core/src", "tokio");
    assert_absent("core/src", "spawn_blocking");
}

/// Hosts are request suppliers: they build a `RunRequest`, call the run entry,
/// and render a `RunReport`. A run's wall clock rides the request, and the
/// core arms the process lifetime from it — so `arm_lifetime`, which core
/// exports for its own use, must never be reached from a host.
#[test]
fn hosts_do_not_arm_process_lifetimes() {
    for host in [
        "ral/src",
        "exarch/src",
        "desktop/src",
        "synod/src",
        "exarch-gui/src",
    ] {
        assert_absent(host, "arm_lifetime");
    }
}
