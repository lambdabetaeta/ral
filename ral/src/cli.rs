//! Command-line parsing and mode selection for the `ral` binary.

use clap::CommandFactory as _;
use std::process::ExitCode;

/// Execution mode derived from argv. Each variant carries exactly the flags
/// valid for it, so misassignment between modes is unrepresentable.
///
/// A login shell with `-c` or a script positional resolves to `Command` or
/// `Script`: the login bit ([`InteractiveOpts::login`]) only means anything in
/// the interactive case.
pub(crate) enum Mode {
    Interactive(InteractiveOpts),
    Script {
        path: std::path::PathBuf,
        script_args: Vec<String>,
        batch: BatchOpts,
    },
    Command {
        code: String,
        script_args: Vec<String>,
        batch: BatchOpts,
    },
}

impl Mode {
    /// Parse argv (without the leading program name) and distil it to a mode.
    /// What asks for no session, `--help` or a usage error, is printed here.
    pub(crate) fn from_argv(args: &[String]) -> Result<Self, ExitCode> {
        Cli::mode(args).map_err(|said| {
            // Nobody is left to tell of a closed stream.
            let _ = said.print();
            if said.use_stderr() {
                ExitCode::from(ral_core::fact::OWN_FAILURE.get())
            } else {
                ExitCode::SUCCESS
            }
        })
    }
}

/// Universal flags carried with every mode.
#[derive(Default, Clone)]
pub(crate) struct RunOpts {
    /// `--recursion-limit N` overrides the rc default and the built-in.
    pub recursion_limit: Option<usize>,
    /// `--capabilities a.ral,b.ral[,c.ral]` loads capability profiles at
    /// session start. Multiple files compose left-to-right by `meet`.
    pub capabilities: Vec<std::path::PathBuf>,
}

/// Flags valid only in batch (script / `-c`) modes.
#[derive(Default, Clone)]
pub(crate) struct BatchOpts {
    pub audit: bool,
    pub pretty: bool,
    pub check: Option<CheckAgainst>,
    pub run: RunOpts,
}

/// Whose builtins `--check` types the program against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckAgainst {
    Batch,
    /// `-i`
    Interactive,
}

/// Flags valid only in the interactive REPL.
#[derive(Default, Clone)]
// Distinct interactive-mode flags, not a bundle-able group.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct InteractiveOpts {
    /// `-l`, or a `-`-prefixed argv\[0\]: adopt the POSIX login environment.
    pub login: bool,
    pub no_rc: bool,
    /// `-i` forces interactive mode even when stdin is not a tty.
    pub force_interactive: bool,
    /// `-s` reads stdin as a batch script even when stdin is a tty. Consulted
    /// only in the interactive case: a script positional, if present, is run
    /// instead. Takes precedence over `-i` (`force_interactive`).
    pub force_stdin: bool,
    /// `--editor` selects the interactive frontend. `None` leaves the choice
    /// to the rc `editor:` key, falling back to the default editor.
    pub editor: Option<crate::protocol::rc::Editor>,
    pub run: RunOpts,
}

impl InteractiveOpts {
    pub(crate) fn adopts_login_env(&self) -> bool {
        self.login && !self.no_rc && !self.reads_stdin_as_script()
    }

    pub(crate) fn reads_stdin_as_script(&self) -> bool {
        self.force_stdin
            || (!self.force_interactive && !ral_core::io::terminal::stdin_is_terminal())
    }
}

/// Parsed argv: `-c` consumes source and arguments; a script positional
/// starts a trailing argument sequence. Clap owns both boundaries.
#[derive(clap::Parser, Debug)]
#[command(
    name = "ral",
    version = env!("RAL_VERSION"),
    about = "ral: a typed, structured shell",
    long_about = "\
ral is a typed, structured shell. Programs pass values: records, lists, \
variants, strings, numbers: and the type checker catches many mistakes before \
execution.

USAGE
    ral                 start an interactive session
    ral <script> [args] run a script
    ral -c <code> [args] run inline code
    ral -s              read a script from stdin
    ral -i              force the interactive REPL

SCRIPT ARGUMENTS
    Arguments after <script> or <code> are available through `args`. Script files \
also bind $SCRIPT to the script path; -c and the REPL leave $SCRIPT unbound.

STARTUP FILES
    Interactive shells read $XDG_CONFIG_HOME/ral/rc, or else ~/.ralrc. Login shells \
first adopt the environment /bin/sh builds from /etc/profile and ~/.profile. \
Use --norc to skip both.

ENVIRONMENT
    RAL_INTERACTIVE_MODE  auto, minimal (also dumb, plain) or full
    RAL_TIMING            when present, print batch phase timings to stderr

AUDIT
    Use audit { ... } to get a report: how the body settled: `ok of its \
value, or `err of the same error record try hands a handler: beside a trail \
of what it did. The trail lists commands, redirect reads and writes, \
capability denials and worker births, each with its arguments, status, \
output, timing, source location, working directory, and principal, in the order they settled. \
Read a report with succeeded and commands. Use --audit to emit the whole \
run's report as JSON.",
)]
#[allow(clippy::struct_excessive_bools)] // clap flag struct: each bool is a distinct CLI switch.
struct Cli {
    /// Start an interactive login shell.
    ///
    /// First adopt the environment /bin/sh builds from /etc/profile and
    /// ~/.profile, then read the rc. Use --norc to skip both.
    /// This option has no effect when ral runs `-c` code, a script file, or a
    /// script from standard input.
    #[arg(long, short = 'l', overrides_with = "login")]
    login: bool,

    /// Write the run's JSON audit report to standard error after the program
    /// finishes.
    ///
    /// The report pairs the run's outcome with a trail of what happened:
    /// commands, redirected reads and writes, capability denials and worker
    /// births, with their statuses, timings, source locations and principals.
    /// It does not repeat the process exit status, which is unchanged. You must
    /// also give ral a script file or use `-c`.
    #[arg(long)]
    audit: bool,

    /// Add indentation and line breaks to the JSON written by `--audit`.
    ///
    /// This makes the report easier to read but larger. You must also use
    /// `--audit`.
    #[arg(long)]
    pretty: bool,

    /// Check the program without running it.
    ///
    /// Ral boots the session, applies capability profiles, then parses,
    /// elaborates and type-checks the program without evaluating it. It returns
    /// status 0 when the check succeeds and 125 when it does not. You must give
    /// ral a script file or use `-c`. With `-i`, the check is against the
    /// interactive shell, which has the `_ed-*` builtins that plugins use.
    #[arg(long)]
    check: bool,

    /// Set the maximum number of machine frames ral may use while running code.
    ///
    /// N must be a positive integer. The default is 100000. In an interactive
    /// session, this option overrides `recursion-limit` in the rc file. It also
    /// applies to session boot under `--check`.
    #[arg(long = "recursion-limit", value_name = "N",
          value_parser = clap::value_parser!(u64).range(1..))]
    recursion_limit: Option<u64>,

    /// Restrict the session by loading one or more ral capability profiles.
    ///
    /// Separate paths with commas or repeat this option; the order does not
    /// matter. Each profile means what it would mean alone, and the session may
    /// do only what every one of them allows. A program named under `run`
    /// becomes readable for its own profile, not for the others. Ral applies
    /// them before running code. A relative path names a file in the directory ral starts in, even when a
    /// start-up file changes directory. The same profiles apply under `--check`.
    #[arg(long, value_name = "PATHS", value_delimiter = ',',
          action = clap::ArgAction::Append)]
    capabilities: Vec<std::path::PathBuf>,

    /// Run the next argument as ral source code.
    ///
    /// Ral puts every later argument in `args`, even when it starts with a
    /// hyphen. For example, `ral -c 'echo ...!{args}' one two` runs the given source
    /// with `one` and `two` as its arguments. Put shell options before `-c`;
    /// in short clusters, put `c` last (`-ec`, `-lc`). Text attached after `c`
    /// is source, so `-ce` runs `e`. Inline code does not bind `$SCRIPT`.
    #[arg(short = 'c', num_args = 1.., allow_hyphen_values = true, value_name = "CODE_OR_ARG")]
    code: Vec<String>,

    /// Start the interactive REPL even when standard input is not a terminal.
    ///
    /// This is useful when another program supplies ral's input. `-s` takes
    /// priority over this option. A script path or `-c` also takes priority;
    /// with `--check`, `-i` then selects the builtins to check against.
    #[arg(short = 'i', overrides_with = "force_interactive")]
    force_interactive: bool,

    /// Read and run a script from standard input, even when it is a terminal.
    ///
    /// This option takes priority over `-i`. A script path or `-c` takes
    /// priority over both options. A script read from standard input does not
    /// bind `$SCRIPT`.
    #[arg(short = 's', overrides_with = "force_stdin")]
    force_stdin: bool,

    /// Accept `-e` from programs that expect a POSIX shell; do nothing.
    #[arg(short = 'e', hide = true, overrides_with = "posix_e")]
    posix_e: bool,

    /// Accept `-u` from programs that expect a POSIX shell; do nothing.
    #[arg(short = 'u', hide = true, overrides_with = "posix_u")]
    posix_u: bool,

    /// Do not read interactive start-up files.
    ///
    /// Ral skips the rc file and, for a login shell, adoption of the environment
    /// /bin/sh builds from /etc/profile and ~/.profile. This only affects an
    /// interactive session. You can also spell it `--noprofile`.
    #[arg(long, visible_alias = "noprofile", overrides_with = "norc")]
    norc: bool,

    /// Choose the interface for an interactive session.
    ///
    /// This option overrides `editor` in the rc file. The choices are
    /// `readline` (the default) and `minimal`. A terminal resolved to minimal
    /// mode still uses the minimal interface.
    #[arg(long, value_enum, value_name = "EDITOR")]
    editor: Option<crate::protocol::rc::Editor>,

    /// Give ral a script followed by its arguments.
    ///
    /// The first ARG is the script path and the remaining values become
    /// `args`; ral also binds `$SCRIPT` to the path. Use `--` before a script
    /// path that starts with a hyphen, except the literal filename `-`.
    #[arg(trailing_var_arg = true, value_name = "ARG")]
    rest: Vec<String>,
}

impl Cli {
    /// Parse `args`, `-cSRC` as `-c SRC`: only then does clap give the source
    /// every later word. It is an option where those before it are options alone.
    fn mode(args: &[impl AsRef<str>]) -> Result<Mode, clap::Error> {
        use clap::Parser as _;
        let mut argv = vec!["ral"];
        argv.extend(args.iter().map(AsRef::as_ref));
        let attached = argv.iter().enumerate().find_map(|(at, word)| {
            let flags = word.strip_prefix('-').filter(|w| !w.starts_with('-'))?;
            let (flag, source) = word.split_at(flags.find('c')? + 2);
            (!source.is_empty()).then_some((at, [flag, source]))
        });
        if let Some((at, split)) = attached
            && argv[at - 1] != "--"
            && Self::try_parse_from(&argv[..at])
                .is_ok_and(|before| before.code.is_empty() && before.rest.is_empty())
        {
            argv.splice(at..=at, split);
        }
        Self::try_parse_from(argv).and_then(Self::into_mode)
    }

    /// Distil the parsed flags into the right [`Mode`] variant.
    ///
    /// The login bit (`-l` or a `-`-prefixed `argv[0]`) does not short-circuit: a
    /// login shell invoked with `-c` or a script positional must still run that
    /// command rather than dropping it for an interactive REPL. Login therefore
    /// only selects between the two interactive variants, decided after
    /// `-c`/script are ruled out.
    fn into_mode(self) -> Result<Mode, clap::Error> {
        // Not clap's `requires`: `mode` parses the words before `-cSRC` alone.
        if self.pretty && !self.audit {
            return Err(Self::command().error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "--pretty requires --audit",
            ));
        }
        let login = self.login || is_login_shell_argv0();

        let capabilities = self
            .capabilities
            .into_iter()
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        let run = RunOpts {
            recursion_limit: self.recursion_limit.map(|n| {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "recursion limit; 64-bit target where usize == u64"
                )]
                let n = n as usize;
                n
            }),
            capabilities,
        };
        let batch = BatchOpts {
            audit: self.audit,
            pretty: self.pretty,
            check: self.check.then_some(if self.force_interactive {
                CheckAgainst::Interactive
            } else {
                CheckAgainst::Batch
            }),
            run: run.clone(),
        };

        if !self.code.is_empty() {
            let mut it = self.code.into_iter().chain(self.rest);
            let code = it.next().expect("clap requires source after -c");
            return Ok(Mode::Command {
                code,
                script_args: it.collect(),
                batch,
            });
        }

        if !self.rest.is_empty() {
            let mut it = self.rest.into_iter();
            let path = it.next().expect("rest is non-empty");
            return Ok(Mode::Script {
                path: path.into(),
                script_args: it.collect(),
                batch,
            });
        }

        let batch_only = [("--audit", self.audit), ("--check", self.check)];
        if let Some((flag, _)) = batch_only.into_iter().find(|&(_, given)| given) {
            return Err(Self::command().error(
                clap::error::ErrorKind::MissingRequiredArgument,
                format!("{flag} requires a script or -c"),
            ));
        }

        Ok(Mode::Interactive(InteractiveOpts {
            login,
            no_rc: self.norc,
            force_interactive: self.force_interactive,
            force_stdin: self.force_stdin,
            editor: self.editor,
            run,
        }))
    }
}

/// True when `argv[0]` starts with `-`, the POSIX convention indicating that the
/// shell was invoked as a login shell.
fn is_login_shell_argv0() -> bool {
    std::env::args_os()
        .next()
        .and_then(|argv0| argv0.into_string().ok())
        .is_some_and(|argv0| ral_core::path::basename(&argv0).starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mode, with the options and arguments that are its own.
    fn shown(args: &[&str]) -> String {
        match Cli::mode(args).unwrap_or_else(|e| panic!("{args:?}: {e}")) {
            Mode::Interactive(o) => {
                let mut on = vec!["interactive"];
                on.extend(o.login.then_some("login"));
                on.extend(o.no_rc.then_some("norc"));
                on.join(" ")
            }
            Mode::Script {
                path, script_args, ..
            } => format!("script {} {script_args:?}", ral_core::path::shown(path)),
            Mode::Command {
                code, script_args, ..
            } => format!("command {code} {script_args:?}"),
        }
    }

    #[test]
    fn argv_names_a_session_a_script_or_a_command() {
        for (args, mode) in [
            (&[][..], "interactive"),
            (&["--norc"], "interactive norc"),
            (&["--norc", "--noprofile"], "interactive norc"),
            (&["-l"], "interactive login"),
            (&["-il", "-l"], "interactive login"),
            (&["-l", "--norc"], "interactive login norc"),
            (&["-l", "script.ral"], "script script.ral []"),
            (&["script.ral", "-n"], r#"script script.ral ["-n"]"#),
            (
                &["--recursion-limit", "2048", "script.ral"],
                "script script.ral []",
            ),
            (&["-c", "echo hi"], "command echo hi []"),
            (&["-lc", "echo hi"], "command echo hi []"),
            // The code is the cluster's rest, not another flag.
            (&["-ce", "extra"], r#"command e ["extra"]"#),
            (&["-cx", "--version"], r#"command x ["--version"]"#),
            (&["-c=x"], "command =x []"),
            (&["-ecx", "-c", "-cy"], r#"command x ["-c", "-cy"]"#),
            (&["--capabilities", "c", "-cx", "-i"], r#"command x ["-i"]"#),
            (
                &["--audit", "--capabilities=c", "-cx", "-i"],
                r#"command x ["-i"]"#,
            ),
            (&["-c", "x", "--version"], r#"command x ["--version"]"#),
            (&["-c", "x", "-cy"], r#"command x ["-cy"]"#),
            (&["script.ral", "-cx"], r#"script script.ral ["-cx"]"#),
            (&["--", "-cx"], "script -cx []"),
        ] {
            assert_eq!(shown(args), mode, "{args:?}");
        }
        for args in [
            &["-c"][..],
            &["--unknown"],
            // `--audit` after the source is an argument, attached or not.
            &["--pretty", "-cx", "--audit"],
        ] {
            assert!(Cli::mode(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn options_with_values_reach_their_mode() {
        let args = "--check --audit --recursion-limit 2048 --capabilities p.ral -c x";
        let Ok(Mode::Command { batch, .. }) = Cli::mode(&args.split(' ').collect::<Vec<_>>())
        else {
            panic!("expected a command")
        };
        assert_eq!(batch.check, Some(CheckAgainst::Batch));
        assert!(batch.audit);
        assert_eq!(batch.run.recursion_limit, Some(2048));
        assert_eq!(batch.run.capabilities, [std::path::PathBuf::from("p.ral")]);
        let Ok(Mode::Interactive(o)) = Cli::mode(&["--editor", "readline"]) else {
            panic!("expected a session")
        };
        assert_eq!(o.editor, Some(crate::protocol::rc::Editor::Readline));
    }
}
