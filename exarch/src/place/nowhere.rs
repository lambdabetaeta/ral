//! No place is reached from Windows yet, so there is no link to one.

use std::convert::Infallible;
use std::io;
use uds_windows::UnixStream;

pub(crate) struct Link(Infallible);

impl Link {
    pub(crate) fn open(_run: &[String], _words: &[&str]) -> io::Result<(UnixStream, Self)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(crate) fn last_words(&self) -> String {
        match self.0 {}
    }

    pub(crate) fn kill(&self) {
        match self.0 {}
    }
}
