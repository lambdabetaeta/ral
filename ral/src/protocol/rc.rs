//! What the rc settles for a front-end: its knobs, its keymap, its output
//! theme.

use super::plugin::PluginHook;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::fact::{DecodeCause, DecodeFailure, Expected, Found};
use ral_core::io::ansi::YELLOW;
use ral_core::record;
use ral_core::ty::{Ty, Typed};

/// What the rc settles for the host: its frontend knobs, its output theme, its
/// plugins' hooks, and whether it registered a `prompt` and a `startup` block
/// for the host to dispatch.  Everything else the rc configures lands on the engine's shell.
#[derive(Clone, Default)]
pub(crate) struct RcSettings {
    pub(crate) edit_mode: Keymap,
    pub(crate) bell: bool,
    pub(crate) surface: Surface,
    pub(crate) theme: OutputTheme,
    pub(crate) prompt: bool,
    pub(crate) startup: bool,
    pub(crate) plugins: Vec<PluginHook>,
}

record!(typed RcSettings {
    edit_mode: "edit-mode",
    bell: "bell",
    surface: "surface",
    theme: "theme",
    prompt: "prompt",
    startup: "startup",
    plugins: "plugins",
});

/// Which interactive surface the REPL presents, chosen by the `--surface`
/// flag or the rc `surface:` key (flag wins).
///
/// Distinct from [`InteractiveMode`](ral_core::io::terminal::InteractiveMode): that
/// records what the terminal *can* do (ANSI, round-trips) and is the escape
/// hatch for hostile setups; this records which frontend the user *wants*.
/// The capability gate overrides this — a terminal resolved to
/// [`Minimal`](ral_core::io::terminal::InteractiveMode::Minimal) gets the canonical
/// editor whatever surface was asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Surface {
    /// Use a basic line editor with no raw terminal mode or plugin features.
    Minimal,
    /// Use the full line editor with completion, history, plugin keybindings,
    /// suggested text and highlighting. This is the default.
    #[default]
    Readline,
}

impl Typed for Surface {
    fn ty() -> Ty {
        Ty::string()
    }
}

impl Datum for Surface {
    fn encode(self) -> FOValue {
        clap::ValueEnum::to_possible_value(&self)
            .map_or_default(|v| v.get_name().to_string())
            .encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let name = String::decode(v)?;
        <Self as clap::ValueEnum>::from_str(&name, true).map_err(|_| {
            DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::StringLiterals(vec!["minimal".into(), "readline".into()]),
                found: Found::of(v),
            })
        })
    }
}

/// Which keymap the editor is in — the frontend-neutral reduction of
/// rustyline's `EditMode`, the rc `edit-mode:` key's value, and the `keymap`
/// an editor hook is passed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Keymap {
    #[default]
    Emacs,
    Vi,
}

impl Keymap {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Emacs => "emacs",
            Self::Vi => "vi",
        }
    }
}

impl Typed for Keymap {
    fn ty() -> Ty {
        Ty::string()
    }
}

impl Datum for Keymap {
    fn encode(self) -> FOValue {
        self.name().to_string().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        match v.as_str() {
            Some("emacs") => Ok(Self::Emacs),
            Some("vi") => Ok(Self::Vi),
            _ => Err(DecodeFailure::new(DecodeCause::Shape {
                expected: Expected::StringLiterals(vec!["emacs".into(), "vi".into()]),
                found: Found::of(v),
            })),
        }
    }
}

/// Styling applied to ral-computed values printed at the REPL prompt.
#[derive(Clone, Debug)]
pub(crate) struct OutputTheme {
    /// String prepended to every printed value.  Default: `"=> "`.
    pub(crate) value_prefix: String,
    /// ANSI SGR escape for value output.  `None` suppresses color entirely.
    pub(crate) value_color: Option<String>,
}

record!(typed OutputTheme {
    value_prefix: "value-prefix",
    value_color: "value-color",
});

impl Default for OutputTheme {
    fn default() -> Self {
        Self {
            value_prefix: "=> ".into(),
            value_color: Some(YELLOW.into()),
        }
    }
}
