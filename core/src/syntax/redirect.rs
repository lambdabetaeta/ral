//! I/O redirects: the surface forms, and a list of them checked to bind each
//! stream at most once.

use crate::data::datum::Datum;
use crate::ty::Typed;
use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;

/// How a write redirect opens its file: `>` replaces it atomically, `>>`
/// appends, `>~` truncates and streams.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Datum, Typed, IntoStaticStr,
)]
#[strum(serialize_all = "kebab-case")]
pub enum WriteMode {
    Write,
    Append,
    Stream,
}

/// What `<` or `<<` feeds standard input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr)]
pub enum StdinSource<T> {
    /// `< path`.
    File(T),
    /// `<< str`: the payload itself.  One leading newline is dropped at
    /// evaluation, so a multiline body may start on the line below.
    Here(T),
}

/// An I/O redirect onto one of ral's three streams.
///
/// The operand `T` is a parsed word, elaborated value, or evaluated string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Redirect<T> {
    Stdin(StdinSource<T>),
    Stdout(WriteMode, T),
    Stderr(WriteMode, T),
    /// `2>&1`.
    StderrToStdout,
}

/// Where standard error goes once its redirect is bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoStaticStr)]
pub enum StderrTarget<T> {
    File(WriteMode, T),
    /// `2>&1`: wherever standard output goes, position-independently.
    Stdout,
}

impl<T> Redirect<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Redirect<U> {
        match self {
            Self::Stdin(StdinSource::File(t)) => Redirect::Stdin(StdinSource::File(f(t))),
            Self::Stdin(StdinSource::Here(t)) => Redirect::Stdin(StdinSource::Here(f(t))),
            Self::Stdout(mode, t) => Redirect::Stdout(mode, f(t)),
            Self::Stderr(mode, t) => Redirect::Stderr(mode, f(t)),
            Self::StderrToStdout => Redirect::StderrToStdout,
        }
    }
}

/// A checked redirect list: each stream is bound at most once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redirects<T> {
    pub stdin: Option<StdinSource<T>>,
    pub stdout: Option<(WriteMode, T)>,
    pub stderr: Option<StderrTarget<T>>,
}

impl<T> Default for Redirects<T> {
    fn default() -> Self {
        Self {
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }
}

impl<T> Redirects<T> {
    /// Binds `r` to its stream; `Err` says why a second binding is refused.
    pub(crate) fn bind(&mut self, r: Redirect<T>) -> Result<(), &'static str> {
        match r {
            Redirect::Stdin(src) if self.stdin.is_none() => self.stdin = Some(src),
            Redirect::Stdin(_) => {
                return Err("standard input is fed twice; which one do you mean? \
                            A command reads from one source.");
            }
            Redirect::Stdout(mode, t) if self.stdout.is_none() => self.stdout = Some((mode, t)),
            Redirect::Stdout(..) => {
                return Err(
                    "standard output is redirected twice; which one do you mean? \
                            To write to both files, pipe through `tee`.",
                );
            }
            Redirect::Stderr(mode, t) => match self.stderr {
                None => self.stderr = Some(StderrTarget::File(mode, t)),
                Some(StderrTarget::File(..)) => {
                    return Err("standard error is redirected twice; which one do you mean?");
                }
                Some(StderrTarget::Stdout) => {
                    return Err(
                        "standard error is redirected twice: `2>&1` already sends it \
                                with standard output; which one do you mean?",
                    );
                }
            },
            Redirect::StderrToStdout => match self.stderr {
                None => self.stderr = Some(StderrTarget::Stdout),
                Some(StderrTarget::File(..)) => {
                    return Err("standard error is redirected twice: `2>&1` would override \
                                the `2>` before it; which one do you mean?");
                }
                Some(StderrTarget::Stdout) => {
                    return Err("`2>&1` is written twice; write it once");
                }
            },
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.stdin.is_none() && self.stdout.is_none() && self.stderr.is_none()
    }

    /// `f` of each operand in opening order: stdin, stdout, stderr.
    pub(crate) fn try_map<U, E>(
        &self,
        mut f: impl FnMut(&T) -> Result<U, E>,
    ) -> Result<Redirects<U>, E> {
        Ok(Redirects {
            stdin: match &self.stdin {
                Some(StdinSource::File(t)) => Some(StdinSource::File(f(t)?)),
                Some(StdinSource::Here(t)) => Some(StdinSource::Here(f(t)?)),
                None => None,
            },
            stdout: match &self.stdout {
                Some((mode, t)) => Some((*mode, f(t)?)),
                None => None,
            },
            stderr: match &self.stderr {
                Some(StderrTarget::File(mode, t)) => Some(StderrTarget::File(*mode, f(t)?)),
                Some(StderrTarget::Stdout) => Some(StderrTarget::Stdout),
                None => None,
            },
        })
    }

    pub(crate) fn map<U>(&self, mut f: impl FnMut(&T) -> U) -> Redirects<U> {
        let Ok(r) = self.try_map(|t| Ok::<_, std::convert::Infallible>(f(t)));
        r
    }
}

/// A redirect list as parsed, whose operands evaluate in the order written.
/// Surface redirects attach to [`Ast::Redirected`](crate::syntax::ast::Ast::Redirected).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written<T> {
    operands: Vec<T>,
    /// Each stream's operand, as an index into `operands`.
    streams: Redirects<usize>,
}

impl<T> Default for Written<T> {
    fn default() -> Self {
        Self {
            operands: Vec::new(),
            streams: Redirects::default(),
        }
    }
}

impl<T> Written<T> {
    /// [`Redirects::bind`], keeping `r`'s place in the list.
    pub(crate) fn bind(&mut self, r: Redirect<T>) -> Result<(), &'static str> {
        let r = r.map(|operand| {
            self.operands.push(operand);
            self.operands.len() - 1
        });
        self.streams.bind(r)
    }

    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    pub fn writes_stdout(&self) -> bool {
        self.streams.stdout.is_some()
    }

    /// `f` of each operand, in written order.
    pub(crate) fn map<U: Clone>(&self, f: impl FnMut(&T) -> U) -> Redirects<U> {
        let mapped: Vec<U> = self.operands.iter().map(f).collect();
        self.streams.map(|&at| mapped[at].clone())
    }
}
