//! What the rc settles for a front-end: its knobs, its keymap, its output
//! theme.

use super::plugin::PluginHook;
use ral_core::data::datum::Datum;
use ral_core::io::ansi::YELLOW;
use ral_core::shell::runtime::Keymap;
use ral_core::ty::Typed;

/// What the rc settles for the host: its frontend knobs, its output theme, its
/// plugins' hooks, and whether it registered a `prompt` and a `startup` block
/// for the host to dispatch.  Everything else the rc configures lands on the engine's shell.
#[derive(Clone, Default, Datum, Typed)]
pub(crate) struct RcSettings {
    pub(crate) edit_mode: Keymap,
    pub(crate) bell: bool,
    pub(crate) editor: Editor,
    pub(crate) theme: OutputTheme,
    pub(crate) prompt: bool,
    pub(crate) startup: bool,
    pub(crate) plugins: Vec<PluginHook>,
}

/// Which interactive editor the REPL presents, chosen by the `--editor`
/// flag or the rc `editor:` key (flag wins).
///
/// Distinct from [`InteractiveMode`](ral_core::io::terminal::InteractiveMode): that
/// records what the terminal *can* do (ANSI, round-trips) and is the escape
/// hatch for hostile setups; this records which frontend the user *wants*.
/// The capability gate overrides this — a terminal resolved to
/// [`Minimal`](ral_core::io::terminal::InteractiveMode::Minimal) gets the canonical
/// reader whatever editor was asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Datum, Typed, clap::ValueEnum)]
pub(crate) enum Editor {
    /// Use a basic line editor with no raw terminal mode or plugin features.
    Minimal,
    /// Use the full line editor with completion, history, plugin keybindings,
    /// suggested text and highlighting. This is the default.
    #[default]
    Readline,
}

/// Styling applied to ral-computed values printed at the REPL prompt.
#[derive(Clone, Debug, Datum, Typed)]
pub(crate) struct OutputTheme {
    /// String prepended to every printed value.  Default: `"=> "`.
    pub(crate) value_prefix: String,
    /// ANSI SGR escape for value output.  `None` suppresses color entirely.
    pub(crate) value_color: Option<String>,
}

impl Default for OutputTheme {
    fn default() -> Self {
        Self {
            value_prefix: "=> ".into(),
            value_color: Some(YELLOW.into()),
        }
    }
}
