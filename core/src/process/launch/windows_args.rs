use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

pub(super) fn make_command_line(
    program: &OsStr,
    args: &[std::ffi::OsString],
) -> Result<Vec<u16>, crate::fact::PrepareFailure> {
    use crate::fact::{PrepareCause, PrepareFailure, PrepareStep, PrepareSubject};
    ensure_no_nuls(program).map_err(|cause| PrepareFailure {
        step: PrepareStep::Argv,
        subject: PrepareSubject::Argument(0usize.into()),
        cause: PrepareCause::Invalid(cause),
    })?;
    let mut cmd = Vec::new();
    cmd.push(u16::from(b'"'));
    cmd.extend(program.encode_wide());
    cmd.push(u16::from(b'"'));
    for (index, arg) in args.iter().enumerate() {
        cmd.push(u16::from(b' '));
        append_arg(&mut cmd, arg).map_err(|cause| PrepareFailure {
            step: PrepareStep::Argv,
            subject: PrepareSubject::Argument((index + 1).into()),
            cause: PrepareCause::Invalid(cause),
        })?;
    }
    cmd.push(0);
    Ok(cmd)
}

fn append_arg(cmd: &mut Vec<u16>, arg: &OsStr) -> Result<(), crate::fact::PrepareInvalid> {
    ensure_no_nuls(arg)?;
    let units: Vec<u16> = arg.encode_wide().collect();
    let quote = units.is_empty()
        || units
            .iter()
            .any(|c| *c == u16::from(b' ') || *c == u16::from(b'\t'));
    if quote {
        cmd.push(u16::from(b'"'));
    }
    let mut backslashes = 0usize;
    for unit in units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
        } else {
            if unit == u16::from(b'"') {
                cmd.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes + 1));
            }
            backslashes = 0;
        }
        cmd.push(unit);
    }
    if quote {
        cmd.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        cmd.push(u16::from(b'"'));
    }
    Ok(())
}

pub(super) fn ensure_no_nuls(s: &OsStr) -> Result<(), crate::fact::PrepareInvalid> {
    if s.encode_wide().any(|c| c == 0) {
        return Err(crate::fact::PrepareInvalid::Nul);
    }
    Ok(())
}

// ── Unicode round-trip ──────────────────────────────────────────────
//
// Non-BMP text through the argv UTF-16 conversion, so a wide-char
// regression is caught apart from a quoting one.  Windows CI only.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
