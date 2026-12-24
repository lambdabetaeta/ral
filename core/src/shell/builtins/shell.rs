//! The shell-state builtin: `cd`.

use crate::authority::policy::{Flag, ShellVerb};
use crate::error::Error;
use crate::fact::InvalidCause;
use crate::shell::runtime::{Settled, Shell, Value};

/// `cd <path>` — move the shell's logical cwd, never the OS process cwd.
pub(super) fn builtin_chdir(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    // Reject empty input before path resolution interprets it as cwd.
    let path = args[0].as_str("cd")?;
    if path.is_empty() {
        return Err(Error::invalid("cd", InvalidCause::EmptyPath).into());
    }

    shell.check(Flag::Shell(ShellVerb::Chdir), "cd")?;
    shell.apply_chdir(path)?;
    Ok(Value::UNIT)
}
