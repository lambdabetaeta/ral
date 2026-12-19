//! What the binary's engine half and its front-ends say to each other over
//! core's protocol: the definition tags and the boot request and answer, the
//! rc's settings, the REPL's enquiry classes, and a plugin's manifest with
//! its key notation.
//!
//! It names neither half, and no `Shell`.

pub(crate) mod boot;
pub(crate) mod enquiry;
pub(crate) mod failure;
pub(crate) mod keys;
pub(crate) mod manifest;
pub(crate) mod rc;

/// The session hooks that both halves spell.
pub(crate) const BOOT_HOOK: &str = "boot";
pub(crate) const PROMPT_HOOK: &str = "prompt";
pub(crate) const STARTUP_HOOK: &str = "startup";
pub(crate) const EDITOR_HOOK: &str = "external-editor";
