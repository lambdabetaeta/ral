//! Prompt construction.
//!
//! The prompt starts from [`DEFAULT_PROMPT`], or from the rc's
//! `Session/"prompt"` hook when the rc set one, dispatched like any other
//! hook.  That hook reads `cwd` and `user` directly.  Plugins may transform
//! the result via the `prompt` hook.

use ral_core::carrier::Transport;
use ral_core::errln;
use ral_core::shell::runtime::{HookName, HookPayload};
use std::sync::Arc;

use super::host::{Outcome, ReplHost};
use super::plugin::lock;
use crate::protocol::PROMPT_HOOK;

/// The prompt of an rc that sets none.  A failing prompt falls back to it
/// directly.  The session survives a broken prompt: it is the place where the
/// user rebinds the prompt to fix it.
pub(super) const DEFAULT_PROMPT: &str = "❯ ";

/// Prompt text in both raw and styled forms.
///
/// `raw` is the visible prompt text with ANSI escape sequences stripped so
/// rustyline can compute cursor position correctly. `styled` preserves the
/// original prompt for terminals that can render it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PromptText {
    raw: String,
    styled: String,
}

impl PromptText {
    fn from_styled(styled: String) -> Self {
        let raw = ral_core::io::ansi::strip(&styled);
        Self { raw, styled }
    }

    pub(super) fn raw(&self) -> &str {
        &self.raw
    }

    /// The prompt as the terminal is sent it: in colour where it may have any.
    pub(super) fn shown(&self) -> &str {
        if ral_core::io::terminal::ui_color() {
            &self.styled
        } else {
            &self.raw
        }
    }
}

/// Title the terminal `ral: <cwd>`.
///
/// Presentation-layer side effect, separate from the semantic prompt
/// computation in [`render`], so the title updates whether or not the user
/// changes the prompt.
pub(super) fn write_terminal_title(terminal: &ral_core::io::terminal::TerminalState, cwd: &str) {
    let cwd = if cwd.is_empty() { "?" } else { cwd };
    terminal.set_title(&format!("ral: {cwd}"));
}

/// The prompt text, and the faults met building it: the rc's
/// `Session/"prompt"` hook (when `rc_prompt`; else [`DEFAULT_PROMPT`]), then
/// each plugin's `prompt` hook folded over it, each returning the next prompt.
/// A failing hook falls back to [`DEFAULT_PROMPT`] (a plugin, to the prompt so
/// far).
fn compose(t: &dyn Transport, host: &Arc<ReplHost>, rc_prompt: bool) -> (String, Vec<String>) {
    let mut faults = Vec::new();
    let mut prompt = if rc_prompt {
        let base = host.run_hook(t, HookName::session(PROMPT_HOOK), vec![], None, None);
        match base.outcome.decode::<String>() {
            Outcome::Settled(text) => text,
            Outcome::Exited => DEFAULT_PROMPT.to_string(),
            Outcome::Faulted(fault) | Outcome::Walled(fault) | Outcome::Stopped(fault) => {
                faults.push(fault);
                DEFAULT_PROMPT.to_string()
            }
        }
    } else {
        DEFAULT_PROMPT.to_string()
    };
    let plugins = lock(&host.runtime).with_hook(String::EVENT);
    for name in plugins {
        let hr = host.run_plugin_hook(t, &name, prompt.clone(), None, None);
        match hr.outcome {
            Outcome::Settled(text) => prompt = text,
            Outcome::Exited => {}
            Outcome::Faulted(fault) | Outcome::Walled(fault) | Outcome::Stopped(fault) => {
                faults.push(fault);
            }
        }
    }
    (prompt, faults)
}

/// Produce the renderable [`PromptText`]; the render's faults print together,
/// when they differ from the last render's.  `rc_prompt` is whether the rc
/// registered a `Session/"prompt"` hook
/// ([`RcSettings::prompt`](crate::protocol::rc::RcSettings::prompt)).
pub(super) fn render(t: &dyn Transport, host: &Arc<ReplHost>, rc_prompt: bool) -> PromptText {
    let (prompt, faults) = compose(t, host, rc_prompt);
    if let Some(fault) = host.prompt_fault((!faults.is_empty()).then(|| faults.join("\n"))) {
        errln!("{fault}");
    }
    PromptText::from_styled(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{booted, dressed};
    use ral_core::shell::runtime::HookEvent;

    #[test]
    fn strips_sgr_sequences_from_prompt_width() {
        let prompt = PromptText::from_styled("\x1b[31mred\x1b[0m $ ".to_string());
        assert_eq!(prompt.raw(), "red $ ");
        assert_eq!(prompt.styled, "\x1b[31mred\x1b[0m $ ");
    }

    /// Render the prompt an rc sets: its `lets`, then `` prompt: `set block ``.
    fn render_rc(lets: &str, block: &str) -> String {
        let prompt = format!("`set {block}");
        let rc = format!(
            "{lets}\n{}",
            ral_core::test_helper::rc_source(&[("prompt", &prompt)])
        );
        let (t, host, _) = booted(&rc);
        render(&t, &host, true).styled
    }

    #[test]
    fn prompt_block_keeps_closure_captures_from_rc_scope() {
        let lets = "let left = '['\nlet right = ']'";
        assert_eq!(render_rc(lets, "{ return \"$left ok $right\" }"), "[ ok ]");
    }

    // The ambient reads `cwd` and `user` are live; `USER` is pinned because
    // a container shell may run with none.

    #[test]
    #[allow(
        clippy::literal_string_with_formatting_args,
        reason = "`!{…}` is ral splice syntax in the source under test"
    )]
    fn prompt_block_sees_ambient_reads() {
        let result = render_rc(
            "",
            "{ within [env: [:, USER: 'someone']] { return \"!{user}:!{cwd}\" } }",
        );
        // Split at the first colon: a Windows `cwd` carries a drive
        // colon of its own, and it lies to the right of this one.
        let (user, cwd) = result
            .split_once(':')
            .unwrap_or_else(|| panic!("expected user:cwd, got {result:?}"));
        assert!(!user.is_empty(), "USER must be non-empty, got {result:?}");
        assert!(!cwd.is_empty(), "CWD must be non-empty, got {result:?}");
    }

    #[test]
    fn failing_prompt_thunk_falls_back_to_default() {
        assert_eq!(render_rc("", "{ fail 'boom' }"), DEFAULT_PROMPT);
    }

    #[test]
    fn an_unset_prompt_renders_the_default_without_a_dispatch() {
        let (t, host, _) = booted(&ral_core::test_helper::rc_source(&[]));
        assert_eq!(
            compose(&t, &host, false),
            (DEFAULT_PROMPT.to_string(), vec![])
        );
        assert_eq!(render(&t, &host, false).styled, DEFAULT_PROMPT);

        let (t, host, _) = dressed(&[("p", HookEvent::Prompt, "{ |s| return \"$s>\" }")]);
        assert_eq!(render(&t, &host, false).styled, "❯ >");
    }
}
