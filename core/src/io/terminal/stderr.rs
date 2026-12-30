//! The shell's own stderr lines and the print macros behind them.

use super::stderr_color;
use crate::io::ansi::{BOLD_RED, BOLD_YELLOW, RESET};

/// Print `{cmd}: {msg}` to stderr.
pub fn cmd_error(cmd: &str, msg: &str) {
    if stderr_color() {
        crate::errln!("{BOLD_RED}{cmd}{RESET}: {msg}");
    } else {
        crate::errln!("{cmd}: {msg}");
    }
}

/// Print `warning: {msg}` to stderr.
pub fn shell_warning(msg: &str) {
    if stderr_color() {
        crate::errln!("{BOLD_YELLOW}warning{RESET}: {msg}");
    } else {
        crate::errln!("warning: {msg}");
    }
}

// A terminal hangup can make writes fail with EIO. `say` discards it.

/// `print!`, by [`say`](crate::io::say) until a signal.
#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::io::say(&$crate::process::until_a_signal(), $crate::io::Sink::Stdout,
            &::std::format!($($arg)*))
    };
}

/// `println!`, as [`out!`](crate::out).
#[macro_export]
macro_rules! outln {
    ($($arg:tt)*) => {
        $crate::out!("{}\n", ::std::format_args!($($arg)*))
    };
}

/// `eprint!`, by [`say`](crate::io::say) until a signal.
#[macro_export]
macro_rules! err {
    ($($arg:tt)*) => {
        $crate::io::say(&$crate::process::until_a_signal(), $crate::io::Sink::Stderr,
            &::std::format!($($arg)*))
    };
}

/// `eprintln!`, as [`err!`](crate::err).
#[macro_export]
macro_rules! errln {
    () => {
        $crate::err!("\n")
    };
    ($($arg:tt)*) => {
        $crate::err!("{}\n", ::std::format_args!($($arg)*))
    };
}

/// Emit a `[[DEBUG] tag]` line to stderr; nothing at all in release builds.
#[cfg(debug_assertions)]
#[macro_export]
macro_rules! dbg_trace {
    ($tag:expr, $($arg:tt)*) => {
        if $crate::io::terminal::stderr_color() {
            $crate::errln!("\x1b[1;91m[[DEBUG] {}]\x1b[0m {}", $tag, format!($($arg)*))
        } else {
            $crate::errln!("[[DEBUG] {}] {}", $tag, format!($($arg)*))
        }
    };
}

#[cfg(not(debug_assertions))]
#[macro_export]
macro_rules! dbg_trace {
    ($tag:expr, $($arg:tt)*) => {
        if false {
            let _ = ($tag, format!($($arg)*));
        }
    };
}
