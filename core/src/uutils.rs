//! Bundled coreutils, diffutils, and ripgrep dispatch and exit status.

#[cfg(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep"))]
use crate::{fact::ExitCode as _, process::WaitOutcome};
use std::ffi::{OsStr, OsString};

/// The `unix` utilities depend on uucore modules unavailable on Windows.
macro_rules! declare_coreutils {
    (
        cross: { $($cname:literal => $cmodule:ident),+ $(,)? }
        $(, unix: { $($uname:literal => $umodule:ident),+ $(,)? } )? $(,)?
    ) => {
        $(
            #[cfg(feature = "coreutils")]
            use $cmodule;
        )+
        $($(
            #[cfg(all(unix, feature = "coreutils-unix-only"))]
            use $umodule;
        )+)?

        /// Coreutils names across all build configurations.
        const COREUTILS_NAMES: &[&str] = &[$($cname,)+ $($($uname,)+)?];

        /// Every coreutils tool this build can dispatch on this platform.
        #[cfg(feature = "coreutils")]
        pub(crate) const COREUTILS_TOOLS: &[&str] = &[
            $($cname,)+
            $($(
                #[cfg(all(unix, feature = "coreutils-unix-only"))]
                $uname,
            )+)?
        ];

        /// Unix-only coreutils names, available for platform filtering on any build.
        pub const COREUTILS_UNIX_ONLY_TOOLS: &[&str] = &[
            $($( $uname, )+)?
        ];

        #[cfg(feature = "coreutils")]
        pub(crate) fn coreutils_invoke(tool: &str, args: impl Iterator<Item = OsString>) -> i32 {
            // What upstream's `main` does before `uumain`; without it a tool prints message keys.
            if let Err(e) = uucore::locale::setup_localization(tool) {
                crate::io::terminal::cmd_error(tool, &format!("cannot load its messages: {e}"));
                return 99;
            }
            match tool {
                $($cname => $cmodule::uumain(args),)+
                $($(
                    #[cfg(all(unix, feature = "coreutils-unix-only"))]
                    $uname => $umodule::uumain(args),
                )+)?
                _ => unreachable!("`bundled_name` admits no {tool}"),
            }
        }
    };
}

const DIFFUTILS_TOOLS: &[&str] = &["cmp", "diff"];

const RIPGREP_TOOLS: &[&str] = &["rg"];

/// Bundled names take precedence over a PATH search.
pub(crate) fn bundled_name(name: &OsStr) -> Option<&'static str> {
    bundled_tools().find(|tool| name == *tool)
}

/// Check this build's bundled names, excluding Unix-only tools if
/// `unix_available` is false.
pub(crate) fn bundled(name: &str, unix_available: bool) -> bool {
    bundled_name(name.as_ref()).is_some() && (unix_available || !unix_only(name))
}

fn unix_only(name: &str) -> bool {
    COREUTILS_UNIX_ONLY_TOOLS.contains(&name)
}

/// Bundled tools dispatched by this build.
///
/// Exec grants admit them by name or with `` `bundled ``. Directory prefixes do
/// not match them because they have no resolved path.
pub fn bundled_tools() -> impl Iterator<Item = &'static str> {
    let groups: [&[&str]; _] = [
        #[cfg(feature = "coreutils")]
        COREUTILS_TOOLS,
        #[cfg(feature = "diffutils")]
        DIFFUTILS_TOOLS,
        #[cfg(feature = "ripgrep")]
        RIPGREP_TOOLS,
    ];
    groups.into_iter().flatten().copied()
}

/// Bundled tools across all build configurations.
///
/// A profile may name these outright in every build. Where this build does
/// not bundle one, its name admits the host binary found on PATH.
pub fn bundleable_tools() -> impl Iterator<Item = &'static str> {
    [COREUTILS_NAMES, DIFFUTILS_TOOLS, RIPGREP_TOOLS]
        .into_iter()
        .flatten()
        .copied()
}

/// uucore utilities may report status through a process-global cell.
#[cfg(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep"))]
fn get_exit_code() -> i32 {
    #[cfg(feature = "coreutils")]
    {
        uucore::error::get_exit_code()
    }
    #[cfg(not(feature = "coreutils"))]
    {
        0
    }
}

/// Run a bundled tool in its dedicated child process: uucore's exit status
/// is process-global. Report unknown names on stderr and return 127; map
/// statuses outside a byte to 255.
pub(crate) fn serve(tool: &OsStr, args: impl IntoIterator<Item = OsString>) -> u8 {
    #[cfg(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep"))]
    if let Some(tool) = bundled_name(tool) {
        // Restore SIGPIPE termination for writes to a closed pipe.
        #[cfg(unix)]
        crate::process::install(libc::SIGPIPE, crate::process::Disposition::Default)
            .expect("SIGPIPE takes its default");
        return WaitOutcome::Exited(invoke(tool, args)).code();
    }
    // Debug formatting preserves non-Unicode names in diagnostics.
    #[allow(clippy::unnecessary_debug_formatting)]
    #[cfg(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep"))]
    let unbundled = format!("{tool:?} is not a bundled tool");
    #[allow(clippy::unnecessary_debug_formatting)]
    #[cfg(not(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep")))]
    let unbundled = {
        drop(args);
        format!("{tool:?}: no bundled tools are available in this build")
    };
    crate::io::terminal::cmd_error("ral", &unbundled);
    127
}

/// Prefix argv with the tool name. A nonzero global status overrides the
/// tool's return value.
#[cfg(any(feature = "coreutils", feature = "diffutils", feature = "ripgrep"))]
fn invoke(tool: &str, args: impl IntoIterator<Item = OsString>) -> i32 {
    let argv = std::iter::once(OsString::from(tool)).chain(args);
    let code = match tool {
        #[cfg(feature = "diffutils")]
        "cmp" => cmp_main(argv),
        #[cfg(feature = "diffutils")]
        "diff" => diff_main(argv),
        #[cfg(feature = "ripgrep")]
        "rg" => rg_main(argv),
        #[cfg(feature = "coreutils")]
        _ => coreutils_invoke(tool, argv),
        #[cfg(not(feature = "coreutils"))]
        _ => unreachable!("`bundled_name` admits no {tool}"),
    };
    match get_exit_code() {
        0 => code,
        global => global,
    }
}

/// ripgrep takes arguments without `argv[0]`.
#[cfg(feature = "ripgrep")]
fn rg_main<I: Iterator<Item = OsString>>(mut args: I) -> i32 {
    let _argv0 = args.next();
    i32::from(ral_ripgrep_core::run_cli(args))
}

declare_coreutils! {
    cross: {
        "ls" => uu_ls,
        "cat" => uu_cat,
        "wc" => uu_wc,
        "head" => uu_head,
        "tail" => uu_tail,
        "cp" => uu_cp,
        "cut" => uu_cut,
        "mkdir" => uu_mkdir,
        "mv" => uu_mv,
        "rm" => uu_rm,
        "sort" => uu_sort,
        "tee" => uu_tee,
        "touch" => uu_touch,
        "tr" => uu_tr,
        "uniq" => uu_uniq,
        "yes" => uu_yes,
        "basename" => uu_basename,
        "base64" => uu_base64,
        "comm" => uu_comm,
        "date" => uu_date,
        "df" => uu_df,
        "dirname" => uu_dirname,
        "du" => uu_du,
        "env" => uu_env,
        "join" => uu_join,
        "ln" => uu_ln,
        "paste" => uu_paste,
        "printf" => uu_printf,
        "sleep" => uu_sleep,
        "hostname" => uu_hostname,
        "mktemp" => uu_mktemp,
        "nproc" => uu_nproc,
        "printenv" => uu_printenv,
        "pwd" => uu_pwd,
        "readlink" => uu_readlink,
        "realpath" => uu_realpath,
        "rmdir" => uu_rmdir,
        "seq" => uu_seq,
        "sha256sum" => uu_sha256sum,
        "sha512sum" => uu_sha512sum,
        "shuf" => uu_shuf,
        "split" => uu_split,
        "truncate" => uu_truncate,
        "uname" => uu_uname,
        "whoami" => uu_whoami,
    },
    unix: {
        "id" => uu_id,
        "kill" => uu_kill,
        "stat" => uu_stat,
        "tac" => uu_tac,
        "test" => uu_test,
        "timeout" => uu_timeout,
    }
}

/// Recheck against upstream `cmp::main` on upgrade. This shim rereads
/// same-file or both-stdin inputs and reports comparison errors under `--quiet`.
#[cfg(feature = "diffutils")]
fn cmp_main<I: Iterator<Item = OsString>>(args: I) -> i32 {
    use diffutilslib::cmp::{self, Cmp};
    let params = match cmp::parse_params(args.peekable()) {
        Ok(param) => param,
        Err(e) => {
            crate::errln!("{e}");
            return 2;
        }
    };
    match cmp::cmp(&params) {
        Ok(Cmp::Equal) => 0,
        Ok(Cmp::Different) => 1,
        Err(e) => {
            crate::errln!("{e}");
            2
        }
    }
}

/// Recheck against upstream `diff::main` on upgrade. ED output errors return 2.
#[cfg(feature = "diffutils")]
fn diff_main<I: Iterator<Item = OsString>>(args: I) -> i32 {
    use crate::site::{Silent, site};
    use diffutilslib::params::{Format, parse_params};
    use diffutilslib::utils::report_failure_to_read_input_file;
    use std::fs;
    use std::io::{self, Read, Write, stdout};
    let params = match parse_params(args.peekable()) {
        Ok(p) => p,
        Err(error) => {
            crate::errln!("{error}");
            return 2;
        }
    };
    let maybe_report_identical_files = || {
        if params.report_identical_files {
            crate::outln!(
                "Files {} and {} are identical",
                crate::path::shown(&params.from),
                crate::path::shown(&params.to),
            );
        }
    };
    if params.from == "-" && params.to == "-"
        || same_file::is_same_file(&params.from, &params.to).unwrap_or(false)
    {
        maybe_report_identical_files();
        return 0;
    }

    fn read_file_contents(filepath: &OsStr) -> io::Result<Vec<u8>> {
        if filepath == "-" {
            let mut content = Vec::new();
            io::stdin().read_to_end(&mut content).and(Ok(content))
        } else {
            site!(Silent::DiffRead, fs::read(filepath))
        }
    }
    let mut io_error = false;
    let from_content = match read_file_contents(&params.from) {
        Ok(c) => c,
        Err(e) => {
            report_failure_to_read_input_file(&params.executable, &params.from, &e);
            io_error = true;
            vec![]
        }
    };
    let to_content = match read_file_contents(&params.to) {
        Ok(c) => c,
        Err(e) => {
            report_failure_to_read_input_file(&params.executable, &params.to, &e);
            io_error = true;
            vec![]
        }
    };
    if io_error {
        return 2;
    }

    let result: Vec<u8> = match params.format {
        Format::Normal => diffutilslib::normal_diff(&from_content, &to_content, &params),
        Format::Unified => diffutilslib::unified_diff(&from_content, &to_content, &params),
        Format::Context => diffutilslib::context_diff(&from_content, &to_content, &params),
        Format::Ed => match diffutilslib::ed_diff(&from_content, &to_content, &params) {
            Ok(v) => v,
            Err(error) => {
                crate::errln!("{error}");
                return 2;
            }
        },
        Format::SideBySide => {
            let mut output = stdout().lock();
            diffutilslib::side_by_side_diff(&from_content, &to_content, &mut output, &params)
        }
    };
    if params.brief && !result.is_empty() {
        crate::outln!(
            "Files {} and {} differ",
            crate::path::shown(&params.from),
            crate::path::shown(&params.to)
        );
    } else if let Err(error) = io::stdout().write_all(&result) {
        crate::errln!("{error}");
        return 2;
    }
    if result.is_empty() {
        maybe_report_identical_files();
        0
    } else {
        1
    }
}
