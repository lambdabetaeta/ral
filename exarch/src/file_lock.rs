//! Advisory file locks between processes.

use std::fs::{File, TryLockError};
use std::io;

/// An exclusive lock on an open file. Dropping it unlocks explicitly: a close
/// would leave the lock with the copy a forked child holds until its `execve`.
#[derive(Debug)]
pub(crate) struct FileLock(File);

impl FileLock {
    pub(crate) fn wait(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }

    pub(crate) fn attempt(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ral_core::own::OwnDir;

    #[test]
    fn a_dropped_lock_is_free_though_a_copy_of_its_file_is_open() {
        let dir = OwnDir::for_test("file-lock").unwrap();
        let open = || dir.open_write("lock").unwrap();
        let file = open();
        let _copy = file.try_clone().unwrap();
        let held = FileLock::attempt(file).unwrap();
        assert!(FileLock::attempt(open()).is_err());
        drop(held);
        assert!(FileLock::attempt(open()).is_ok());
    }
}
