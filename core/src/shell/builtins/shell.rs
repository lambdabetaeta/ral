//! The shell-state builtin: `cd`.

use crate::authority::policy::{Flag, ShellVerb};
use crate::error::Error;
use crate::fact::{Expected, InvalidCause, ValueShape};
use crate::shell::runtime::{Settled, Shell, Value, View};

/// `cd <path>` — move the shell's logical cwd, never the OS process cwd.
pub(super) fn builtin_chdir(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    // Reject empty input before path resolution interprets it as cwd.
    let path = match args[0].view() {
        View::String(s) if s.is_empty() => {
            return Err(Error::invalid("cd", InvalidCause::EmptyPath).into());
        }
        View::String(s) => s.as_str(),
        _ => {
            return Err(args[0]
                .expected("cd", Expected::Shape(ValueShape::String))
                .into());
        }
    };

    shell.check(Flag::Shell(ShellVerb::Chdir), "cd")?;
    shell.apply_chdir(path)?;
    Ok(Value::UNIT)
}
