//! The external-editor contract the ral and exarch prompts share.
//!
//! Which command runs, split without a shell, and what text may cross its
//! draft file.  Where the draft lives, and under whose authority, is each
//! host's own.

use crate::fact::{IoCause, Utf8Failure};
use std::fmt;
use std::io::Read;

/// The most a draft may hold, written out or read back.
pub const MAX_DRAFT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorVariable {
    Visual,
    Editor,
}

impl fmt::Display for EditorVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Visual => "VISUAL",
            Self::Editor => "EDITOR",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorCommandCause {
    Nul,
    Unbalanced,
    NoProgram,
}

/// Why the variable chosen for an external editor names no runnable command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCommandFailure {
    pub variable: EditorVariable,
    pub cause: EditorCommandCause,
}

impl EditorCommandFailure {
    pub fn describe(&self) -> String {
        let variable = self.variable;
        match self.cause {
            EditorCommandCause::Nul => format!("{variable} contains a NUL byte"),
            EditorCommandCause::Unbalanced => {
                format!("{variable} has an unmatched quote or a trailing backslash")
            }
            EditorCommandCause::NoProgram => format!("{variable} names no program"),
        }
    }

    pub fn advice(&self) -> Vec<String> {
        match self.cause {
            EditorCommandCause::Nul => vec!["remove it".into()],
            EditorCommandCause::Unbalanced => {
                vec!["it is split into words as a POSIX shell would, with nothing expanded".into()]
            }
            EditorCommandCause::NoProgram => Vec::new(),
        }
    }
}

impl fmt::Display for EditorCommandFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())?;
        for advice in self.advice() {
            write!(f, "; {advice}")?;
        }
        Ok(())
    }
}

impl std::error::Error for EditorCommandFailure {}

/// Why a draft cannot cross the external editor's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftFailure {
    /// Over the draft byte limit: refused whole, never truncated.
    TooLarge {
        limit: usize,
    },
    Read(IoCause),
    Utf8(Utf8Failure),
}

impl DraftFailure {
    pub fn describe(&self) -> String {
        match self {
            Self::TooLarge { limit } => {
                let limit = if *limit > 0 && limit.is_multiple_of(1 << 20) {
                    format!("{} MiB", limit >> 20)
                } else {
                    format!("{limit} bytes")
                };
                format!("the draft exceeds the {limit} limit")
            }
            Self::Read(cause) => cause.describe(),
            Self::Utf8(cause) => format!("the draft is not valid UTF-8: {}", cause.describe()),
        }
    }
}

impl fmt::Display for DraftFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

impl std::error::Error for DraftFailure {}

/// A program and its arguments, none of them containing NUL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorCommand {
    program: String,
    args: Vec<String>,
}

impl EditorCommand {
    /// The first nonblank of `visual` and `editor`, else `vi` (`notepad` on
    /// Windows).  Words split as a POSIX shell would on Unix, by the native
    /// command-line rules on Windows; nothing is expanded or run.
    ///
    /// # Errors
    /// The chosen variable's: a NUL byte, unbalanced quoting, an empty first word.
    pub fn select(
        visual: Option<&str>,
        editor: Option<&str>,
    ) -> Result<Self, EditorCommandFailure> {
        [
            (EditorVariable::Visual, visual),
            (EditorVariable::Editor, editor),
        ]
        .into_iter()
        .find_map(|(variable, spec)| Some((variable, spec.filter(|s| !s.trim().is_empty())?)))
        .map_or_else(
            || Ok(Self::platform_default()),
            |(variable, spec)| {
                Self::parse(spec).map_err(|cause| EditorCommandFailure { variable, cause })
            },
        )
    }

    fn platform_default() -> Self {
        Self {
            program: if cfg!(windows) { "notepad" } else { "vi" }.into(),
            args: Vec::new(),
        }
    }

    fn parse(spec: &str) -> Result<Self, EditorCommandCause> {
        // Splitting only drops and regroups characters: this covers every word.
        if spec.contains('\0') {
            return Err(EditorCommandCause::Nul);
        }
        #[cfg(not(windows))]
        let words = shlex::split(spec).ok_or(EditorCommandCause::Unbalanced)?;
        #[cfg(windows)]
        let words = windows_words(spec);
        let mut words = words.into_iter();
        match words.next() {
            Some(program) if !program.is_empty() => Ok(Self {
                program,
                args: words.collect(),
            }),
            _ => Err(EditorCommandCause::NoProgram),
        }
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments before the draft's path, which the caller appends.
    pub fn args(&self) -> &[String] {
        &self.args
    }
}

/// `spec` split by `CommandLineToArgvW`, which keeps quoted empty words.
#[cfg(windows)]
fn windows_words(spec: &str) -> Vec<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    // Leading blanks would otherwise make an empty first word; an empty
    // line would otherwise yield this executable's own path.
    let spec = spec.trim_start();
    if spec.is_empty() {
        return Vec::new();
    }
    let wide: Vec<u16> = spec.encode_utf16().chain([0]).collect();
    let mut count = 0;
    // SAFETY: `wide` is NUL-terminated and outlives the call; on success the
    // result is `count` NUL-terminated wide strings in one LocalAlloc block,
    // all read before that block is freed.
    unsafe {
        let argv = CommandLineToArgvW(wide.as_ptr(), &raw mut count);
        assert!(!argv.is_null(), "CommandLineToArgvW failed: out of memory");
        let words = (0..usize::try_from(count).unwrap_or_default())
            .map(|i| {
                let word = *argv.add(i);
                let len = (0..usize::MAX).take_while(|&n| *word.add(n) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(word, len))
            })
            .collect();
        LocalFree(argv.cast());
        words
    }
}

/// The bytes to write for `text`.
///
/// # Errors
/// [`DraftFailure::TooLarge`] alone.
pub fn admit_draft(text: &str) -> Result<&[u8], DraftFailure> {
    if text.len() > MAX_DRAFT_BYTES {
        return Err(DraftFailure::TooLarge {
            limit: MAX_DRAFT_BYTES,
        });
    }
    Ok(text.as_bytes())
}

/// The edited draft, byte for byte: trailing newlines and CRs included.
///
/// # Errors
/// [`DraftFailure::Read`], [`DraftFailure::TooLarge`], or [`DraftFailure::Utf8`].
pub fn read_draft(reader: impl Read) -> Result<String, DraftFailure> {
    let bytes = crate::io::read_bounded(reader, MAX_DRAFT_BYTES)
        .map_err(|error| DraftFailure::Read(crate::io::failure(&error)))?
        .ok_or(DraftFailure::TooLarge {
            limit: MAX_DRAFT_BYTES,
        })?;
    String::from_utf8(bytes).map_err(|error| {
        let error = error.utf8_error();
        DraftFailure::Utf8(Utf8Failure {
            valid_up_to: error.valid_up_to().into(),
            error_len: error.error_len().map(Into::into),
        })
    })
}

/// The edit's outcome once its draft is removed: a removal failure is never
/// dropped, and where both fail, `both` reports the two together.
///
/// # Errors
/// `edited`'s, `removed`'s, or `both` of them.
pub fn after_cleanup<T, E>(
    edited: Result<T, E>,
    removed: Result<(), E>,
    both: impl FnOnce(E, E) -> E,
) -> Result<T, E> {
    match (edited, removed) {
        (edited, Ok(())) => edited,
        (Ok(_), Err(removal)) => Err(removal),
        (Err(edit), Err(removal)) => Err(both(edit, removal)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(program: &str, args: &[&str]) -> EditorCommand {
        EditorCommand {
            program: program.into(),
            args: args.iter().map(|&a| a.into()).collect(),
        }
    }

    #[test]
    fn visual_then_editor_then_the_platform_default() {
        let default = if cfg!(windows) { "notepad" } else { "vi" };
        assert_eq!(
            EditorCommand::select(Some("ed -s"), Some("nano")),
            Ok(command("ed", &["-s"]))
        );
        assert_eq!(
            EditorCommand::select(Some(" \t"), Some("nano")),
            Ok(command("nano", &[]))
        );
        assert_eq!(
            EditorCommand::select(None, Some("nano")),
            Ok(command("nano", &[]))
        );
        assert_eq!(EditorCommand::select(None, None), Ok(command(default, &[])));
        assert_eq!(
            EditorCommand::select(Some(""), Some("  ")),
            Ok(command(default, &[]))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_words_keep_quotes_and_expand_nothing() {
        assert_eq!(
            EditorCommand::select(
                Some(r#"'/path with spaces/editor' --flag "two words" '' '$HOME' ';'"#),
                None,
            ),
            Ok(command(
                "/path with spaces/editor",
                &["--flag", "two words", "", "$HOME", ";"]
            )),
        );
        for unbalanced in ["editor '", "editor \"x", "editor \\"] {
            let error = EditorCommand::select(Some(unbalanced), None).unwrap_err();
            assert_eq!(
                error.cause,
                EditorCommandCause::Unbalanced,
                "{unbalanced:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_words_keep_paths_and_quoted_arguments() {
        assert_eq!(
            EditorCommand::select(
                Some(
                    r#""C:\Program Files\Editor\editor.exe" --wait "two words" "" C:\drafts\f.md "%HOME%" ";""#
                ),
                None,
            ),
            Ok(command(
                r"C:\Program Files\Editor\editor.exe",
                &["--wait", "two words", "", r"C:\drafts\f.md", "%HOME%", ";"]
            )),
        );
    }

    #[test]
    fn an_empty_first_word_names_no_program() {
        for spec in ["\"\" --flag", "\"\""] {
            let error = EditorCommand::select(None, Some(spec)).unwrap_err();
            assert_eq!(
                error,
                EditorCommandFailure {
                    variable: EditorVariable::Editor,
                    cause: EditorCommandCause::NoProgram,
                }
            );
        }
    }

    #[test]
    fn a_nul_anywhere_is_refused_naming_its_variable() {
        for spec in [
            "edi\0tor",
            "editor arg\0ument",
            "editor '\0'",
            "editor \\\0",
        ] {
            let error = EditorCommand::select(Some(spec), Some("nano")).unwrap_err();
            assert_eq!(error.cause, EditorCommandCause::Nul, "{spec:?}");
        }
    }

    #[test]
    fn a_draft_crosses_whole_or_not_at_all() {
        let limit = "x".repeat(MAX_DRAFT_BYTES);
        assert_eq!(admit_draft(&limit).unwrap().len(), MAX_DRAFT_BYTES);
        let over = admit_draft(&"λ".repeat(MAX_DRAFT_BYTES / 2 + 1)).unwrap_err();
        assert_eq!(
            over,
            DraftFailure::TooLarge {
                limit: MAX_DRAFT_BYTES,
            }
        );

        assert_eq!(read_draft(limit.as_bytes()).unwrap(), limit);
        let mut stream = std::io::Cursor::new(vec![b'x'; MAX_DRAFT_BYTES + 100]);
        assert_eq!(
            read_draft(&mut stream),
            Err(DraftFailure::TooLarge {
                limit: MAX_DRAFT_BYTES,
            })
        );
        assert_eq!(stream.position(), MAX_DRAFT_BYTES as u64 + 1);
    }

    #[test]
    fn readback_is_byte_exact_utf8() {
        assert_eq!(
            read_draft("λ\r\ntwo\n\n".as_bytes()).unwrap(),
            "λ\r\ntwo\n\n"
        );
        let error = read_draft(&[0xff][..]).unwrap_err();
        assert!(matches!(error, DraftFailure::Utf8(_)));
    }

    #[test]
    fn editor_command_failure_separates_cause_from_advice_and_joins_them_for_display() {
        let cases = [
            (
                EditorVariable::Visual,
                EditorCommandCause::Nul,
                "VISUAL contains a NUL byte",
                vec!["remove it".to_owned()],
                "VISUAL contains a NUL byte; remove it",
            ),
            (
                EditorVariable::Editor,
                EditorCommandCause::Unbalanced,
                "EDITOR has an unmatched quote or a trailing backslash",
                vec![
                    "it is split into words as a POSIX shell would, with nothing expanded"
                        .to_owned(),
                ],
                "EDITOR has an unmatched quote or a trailing backslash; \
                 it is split into words as a POSIX shell would, with nothing expanded",
            ),
            (
                EditorVariable::Editor,
                EditorCommandCause::NoProgram,
                "EDITOR names no program",
                Vec::new(),
                "EDITOR names no program",
            ),
        ];

        for (variable, cause, described, advice, displayed) in cases {
            let failure = EditorCommandFailure { variable, cause };
            assert_eq!(failure.describe(), described);
            assert_eq!(failure.advice(), advice);
            assert_eq!(failure.to_string(), displayed);
            for hint in &advice {
                assert!(
                    !described.contains(hint.as_str()),
                    "describe {described:?} must not duplicate advice {hint:?}"
                );
            }
        }
    }

    #[test]
    fn draft_failure_describes_limits_utf8_and_bare_read_causes() {
        use crate::fact::IoLeaf;

        let mib = DraftFailure::TooLarge {
            limit: MAX_DRAFT_BYTES,
        };
        assert_eq!(mib.describe(), "the draft exceeds the 16 MiB limit");
        assert_eq!(mib.to_string(), mib.describe());

        let exact = DraftFailure::TooLarge { limit: 42 };
        assert_eq!(exact.describe(), "the draft exceeds the 42 bytes limit");
        assert_eq!(exact.to_string(), exact.describe());

        let io = IoCause::new(IoLeaf::Torn);
        let read = DraftFailure::Read(io.clone());
        assert_eq!(read.describe(), io.describe());
        assert!(!read.describe().contains("could not read"));
        assert_eq!(read.to_string(), read.describe());

        let utf8 = DraftFailure::Utf8(Utf8Failure {
            valid_up_to: 3_u64.into(),
            error_len: Some(1_u64.into()),
        });
        assert_eq!(
            utf8.describe(),
            "the draft is not valid UTF-8: invalid UTF-8 at byte 3 (1 invalid byte)"
        );
        assert_eq!(utf8.to_string(), utf8.describe());
    }
}
