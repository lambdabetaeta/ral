//! A leased hook edits a private file and returns only a successful readback.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::error::Error;
use ral_core::external_editor::{EditorCommand, admit_draft, after_cleanup, read_draft};
use ral_core::fact::{
    InvalidCause, InvalidFailure, IoCause, IoLeaf, PathFailure, PathIoLeaf, Reason,
};
use ral_core::own::OwnDir;
use ral_core::path::{Dir, EntryName, Kind, LeafMode, Reading, ScopedDir, Visibility, Writing};
use ral_core::shell::runtime::{Break, DefaultPolicy, HookName, HookSignature, Mooring, Settled};
use ral_core::text::quote_native;
use ral_core::{Shell, Value};

use crate::protocol::EDITOR_HOOK;
use crate::protocol::failure::{
    DraftOperation, EditorFailure, EditorWorkspaceFailure, EditorWorkspaceStep, RalFailure,
};

const NAME: &str = "_external-editor";

static EDIT: BuiltinEntry = BuiltinEntry::new(
    Cow::Borrowed(NAME),
    scheme,
    "_external-editor <text>  — edit with VISUAL or EDITOR; return the edited text on success.",
    BuiltinBody::Static(edit),
);

fn scheme(_: &mut ral_core::ty::Binders) -> ral_core::ty::Ty {
    use ral_core::ty::Ty;
    use ral_core::typecheck::builtins::{fun, pure, thunk};
    thunk(fun(Ty::string(), pure(Ty::string())))
}

/// Register the native as the `Session "external-editor"` hook. It is no name
/// in Σ: the hook is its only entry point.
pub(crate) fn register(shell: &mut Shell) -> Result<(), Error> {
    shell
        .register_hook(
            HookName::session(EDITOR_HOOK),
            Value::builtin(Arc::new(EDIT.clone())),
            HookSignature::Hook("external editor".into()),
            DefaultPolicy::leased(),
        )
        .map_err(Error::from)
}

fn failure(cause: EditorFailure) -> Break {
    Error::new(Reason::host(&RalFailure::Editor(cause))).into()
}

fn workspace_io(step: EditorWorkspaceStep, path: Option<String>, source: &io::Error) -> Break {
    failure(EditorFailure::Workspace {
        step,
        path,
        cause: EditorWorkspaceFailure::Io(ral_core::io::failure(source)),
    })
}

fn path_failure(source: &ral_core::path::NotUtf8) -> Break {
    Error::new(InvalidFailure::new(
        NAME.into(),
        InvalidCause::Path(PathFailure::from(source)),
    ))
    .with_hint("use a temporary directory whose path is valid UTF-8")
    .with_hint("the input buffer was not changed")
    .into()
}

/// Preserve the edit failure; report cleanup separately. An escape wins.
fn joined(shell: &mut Shell, edit: Break, removal: Break) -> Break {
    match (edit, removal) {
        (edit @ Break::Error(_), Break::Error(removal)) => {
            let _ = shell.write_stderr(format!("{removal}\n").as_bytes());
            edit
        }
        (escape @ Break::Escape(_), other) | (other, escape @ Break::Escape(_)) => {
            let _ = shell.write_stderr(format!("{other}\n").as_bytes());
            escape
        }
    }
}

const PREFIX: &str = ".ral-editor-";
const LOCK: &str = ".lock";

/// Remove the workspaces in `temp` that killed rals left: a [`LOCK`] has something in it from
/// when a ral has locked it until one empties it, to remove the workspace.
fn sweep(temp: &OwnDir) {
    for name in temp.names().unwrap_or_default() {
        if name.starts_with(PREFIX)
            && let Ok(folder) = temp.private_dir(&name)
            && let Ok(lock) = folder.open_update(LOCK)
            && lock.try_lock().is_ok()
            && lock.metadata().is_ok_and(|lock| lock.len() > 0)
            && lock.set_len(0).is_ok()
        {
            drop(lock);
            let _ = temp.remove(&name);
        }
    }
}

struct Workspace {
    directory: Dir,
    cleanup: ScopedDir,
    file: EntryName,
    lock: Option<File>,
}

impl Workspace {
    fn create(shell: &mut Shell, text: &str) -> Settled<Self> {
        let bytes = admit_draft(text).map_err(|cause| {
            failure(EditorFailure::Draft {
                operation: DraftOperation::Write,
                cause,
            })
        })?;
        let temp_path = ral_core::host::temp_dir();
        let temp = ral_core::path::utf8(&temp_path).map_err(|e| path_failure(&e))?;
        let parent = shell.locate_dir::<Writing>(&shell.resolve(temp))?;
        let io =
            |step, e: &io::Error| workspace_io(step, Some(quote_native(temp_path.as_os_str())), e);
        let cleanup = shell
            .judge::<Writing>(parent.absent(EntryName::fresh(PREFIX).expect("an entry name")))?
            .create_scoped_dir()
            .map_err(|e| io(EditorWorkspaceStep::CreateDirectory, &e))?;
        let lock = EntryName::parse(OsStr::new(LOCK)).expect("an entry name");
        // Where this fails, the workspace is never swept.
        let lock = shell
            .judge::<Writing>(cleanup.directory().absent(lock))?
            .create_new(Visibility::Secret)
            .ok()
            .filter(|lock| lock.try_lock().is_ok() && { lock }.write_all(b"1").is_ok());
        // Only now is it known that no other user can put a folder of the user's here.
        if let Ok(temp) = OwnDir::at_real(parent.real()) {
            sweep(&temp);
        }
        let workspace = Self {
            directory: cleanup.directory(),
            cleanup,
            file: EntryName::parse(OsStr::new("buffer.ral")).expect("an entry name"),
            lock,
        };
        match workspace.write(shell, bytes) {
            Ok(()) => Ok(workspace),
            Err(error) => workspace.finish(shell, Err(error)),
        }
    }

    fn write(&self, shell: &mut Shell, bytes: &[u8]) -> Settled<()> {
        let target = self.directory.absent(self.file.clone());
        shell
            .judge::<Writing>(target)?
            .create_new(Visibility::Secret)
            .map_err(|e| {
                workspace_io(
                    EditorWorkspaceStep::CreateBuffer,
                    Some(quote_native(self.buffer().as_os_str())),
                    &e,
                )
            })?
            .write_all(bytes)
            .map_err(|e| {
                workspace_io(
                    EditorWorkspaceStep::WriteBuffer,
                    Some(quote_native(self.buffer().as_os_str())),
                    &e,
                )
            })
    }

    /// Judge the held tree now, even when the editor or readback failed.
    /// Consumes the workspace: removal is attempted once.
    fn finish<T>(self, shell: &mut Shell, edited: Settled<T>) -> Settled<T> {
        // Closed too, since some file systems keep an open file, and so its directory.
        if let Some(lock) = self.lock {
            let _ = lock.set_len(0);
        }
        let removed = shell
            .judge::<Writing>(self.cleanup.cleanup_target())
            .and_then(|target| {
                target
                    .remove_all(|child| shell.judge::<Writing>(child))?
                    .map_err(|(at, e)| {
                        workspace_io(
                            EditorWorkspaceStep::RemoveWorkspace,
                            Some(quote_native(at.as_path().as_os_str())),
                            &e,
                        )
                    })
            });
        after_cleanup(edited, removed, |edit, removal| {
            joined(shell, edit, removal)
        })
    }

    fn buffer(&self) -> PathBuf {
        self.directory.real().as_path().join(self.file.as_os_str())
    }

    fn path(&self) -> Settled<String> {
        ral_core::path::utf8(&self.buffer())
            .map(str::to_owned)
            .map_err(|e| path_failure(&e))
    }

    /// Run the editor on the buffer under `mooring`, then read it back.
    fn edit(
        &self,
        shell: &mut Shell,
        program: &str,
        args: &[String],
        mooring: &Mooring,
    ) -> Settled<Value> {
        let args: Vec<Value> = args
            .iter()
            .map(|arg| Value::string(arg.as_str()))
            .chain([Value::string(self.path()?)])
            .collect();
        shell.run_external(program, &args, mooring)?;
        self.readback(shell).map(Value::string)
    }

    fn readback(&self, shell: &mut Shell) -> Settled<String> {
        // Re-locate after exit: editors commonly replace files by rename.
        let directory = shell
            .judge::<Reading>(self.cleanup.cleanup_target())?
            .into_dir()
            .map_err(|target| {
                let path = quote_native(target.real().as_path().as_os_str());
                failure(EditorFailure::Workspace {
                    step: EditorWorkspaceStep::InspectBuffer,
                    path: Some(path.clone()),
                    cause: EditorWorkspaceFailure::Io(IoCause::new(IoLeaf::Path(
                        PathIoLeaf::NotDirectory(path),
                    ))),
                })
            })?;
        let target = directory
            .locate(&self.file, LeafMode::NoFollow)
            .map_err(|e| {
                workspace_io(
                    EditorWorkspaceStep::LocateBuffer,
                    Some(quote_native(self.buffer().as_os_str())),
                    &e,
                )
            })?;
        let target = shell.judge::<Reading>(target)?;
        if target.stat().is_none_or(|stat| stat.kind != Kind::File) {
            return Err(failure(EditorFailure::Workspace {
                step: EditorWorkspaceStep::InspectBuffer,
                path: Some(quote_native(target.real().as_path().as_os_str())),
                cause: EditorWorkspaceFailure::ExpectedRegularFile(
                    target.stat().map(|stat| stat.kind),
                ),
            }));
        }
        let file = target.read().map_err(|e| {
            workspace_io(
                EditorWorkspaceStep::OpenBuffer,
                Some(quote_native(target.real().as_path().as_os_str())),
                &e,
            )
        })?;
        read_draft(file).map_err(|cause| {
            failure(EditorFailure::Draft {
                operation: DraftOperation::Read,
                cause,
            })
        })
    }
}

fn edit(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let text = args[0].as_str(NAME)?;
    let command = EditorCommand::select(
        shell.env_var("VISUAL").as_deref(),
        shell.env_var("EDITOR").as_deref(),
    )
    .map_err(|cause| failure(EditorFailure::Command(cause)))?;
    edit_with(text, command.program(), command.args(), mooring, shell)
}

fn edit_with(
    text: &str,
    program: &str,
    args: &[String],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let workspace = Workspace::create(shell, text)?;
    let edited = workspace.edit(shell, program, args, mooring);
    workspace.finish(shell, edited)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::authority::grant::value::{Grant, Side, listed};
    use ral_core::external_editor::{DraftFailure, MAX_DRAFT_BYTES};
    use ral_core::test_helper::{absolute, layer};
    use std::path::{Path, PathBuf};

    fn shell() -> Shell {
        Shell::fresh(
            ral_core::test_helper::core_runtime().into(),
            ral_core::test_helper::process_cwd(),
            true,
        )
    }

    /// A grant of no fs access.
    fn no_fs() -> Grant {
        Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            ..Grant::default()
        }
    }

    /// A grant of all fs access less `denied`.
    fn all_but(denied: &Path) -> Grant {
        Grant {
            allow: Side {
                read: listed([absolute("/")]),
                write: listed([absolute("/")]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(denied)]),
                ..Side::default()
            },
        }
    }

    /// A workspace holding `text`, and the path of its buffer.
    fn workspace(shell: &mut Shell, text: &str) -> (Workspace, PathBuf) {
        let workspace = Workspace::create(shell, text).unwrap();
        let path = workspace.path().unwrap().into();
        (workspace, path)
    }

    fn reason<T>(refused: Settled<T>) -> Reason {
        match refused {
            Err(Break::Error(error)) => error.reason,
            Err(Break::Escape(escape)) => panic!("expected a refusal, got {escape:?}"),
            Ok(_) => panic!("expected a refusal"),
        }
    }

    fn said<T>(refused: Settled<T>) -> String {
        reason(refused).to_string()
    }

    fn draft_failure(operation: DraftOperation, cause: DraftFailure) -> Reason {
        Reason::host(&RalFailure::Editor(EditorFailure::Draft {
            operation,
            cause,
        }))
    }

    #[test]
    fn bounds_initial_draft_before_creating_workspace() {
        let long = "λ".repeat(MAX_DRAFT_BYTES / 2 + 1);
        assert_eq!(
            reason(Workspace::create(&mut shell(), &long)),
            draft_failure(
                DraftOperation::Write,
                DraftFailure::TooLarge {
                    limit: MAX_DRAFT_BYTES
                }
            )
        );
    }

    #[test]
    fn a_draft_is_created_and_read_back_only_as_the_grant_allows() {
        let mut shell = shell();
        shell.with_layer(layer(no_fs()), |shell| {
            let refused = said(Workspace::create(shell, "draft"));
            assert!(refused.contains("does not allow write access"), "{refused}");
        });
        let (workspace, _) = workspace(&mut shell, "draft");
        shell.with_layer(layer(no_fs()), |shell| {
            let refused = said(workspace.readback(shell));
            assert!(refused.contains("does not allow read access"), "{refused}");
        });
        workspace.finish(&mut shell, Ok(())).unwrap();
    }

    /// The held tree is judged anew when it is removed, its descendants each.
    #[test]
    fn cleanup_requires_a_fresh_write_judgment_for_the_whole_tree() {
        for denied in [
            |path: &Path| path.parent().unwrap().to_owned(),
            Path::to_owned,
        ] {
            let mut shell = shell();
            let (workspace, path) = workspace(&mut shell, "kept");
            shell.with_layer(layer(all_but(&denied(&path))), |shell| {
                assert!(workspace.finish(shell, Ok(())).is_err());
            });
            // What a ral has named to the user is not swept.
            let lock = std::fs::metadata(path.with_file_name(LOCK));
            assert!(!lock.is_ok_and(|lock| lock.len() > 0));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn an_edit_is_read_back_whole_from_a_regular_utf8_file_and_cleaned_up() {
        let mut shell = shell();
        let (workspace, path) = workspace(&mut shell, "λ\n\n");
        assert_eq!(workspace.readback(&mut shell).unwrap(), "λ\n\n");

        let replacement = path.with_extension("new");
        std::fs::write(&replacement, "new\n").unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        assert_eq!(workspace.readback(&mut shell).unwrap(), "new\n");

        std::fs::write(&path, [0xff]).unwrap();
        assert_eq!(
            reason(workspace.readback(&mut shell)),
            draft_failure(
                DraftOperation::Read,
                DraftFailure::Utf8(ral_core::fact::Utf8Failure {
                    valid_up_to: 0_usize.into(),
                    error_len: Some(1_usize.into()),
                })
            )
        );

        #[cfg(unix)]
        let outside = {
            let outside = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(outside.path(), "untouched").unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(outside.path(), &path).unwrap();
            assert_eq!(
                reason(workspace.readback(&mut shell)),
                Reason::host(&RalFailure::Editor(EditorFailure::Workspace {
                    step: EditorWorkspaceStep::InspectBuffer,
                    path: Some(quote_native(path.as_os_str())),
                    cause: EditorWorkspaceFailure::ExpectedRegularFile(Some(Kind::Symlink)),
                }))
            );
            outside
        };
        workspace.finish(&mut shell, Ok(())).unwrap();
        assert!(!path.parent().unwrap().exists());
        #[cfg(unix)]
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "untouched");
    }

    /// A workspace goes, but not one that is in use, that was never locked, that others may
    /// enter, or that a link leads to.
    #[test]
    fn only_what_a_killed_ral_left_is_swept() {
        let temp = OwnDir::for_test("editor").unwrap();
        let workspace = |name: &str, said: &[u8]| {
            let folder = temp.secret_dir(name).unwrap();
            folder.open_write("buffer.ral").unwrap();
            let mut lock = folder.open_write(LOCK).unwrap();
            lock.write_all(said).unwrap();
            lock
        };
        workspace(".ral-editor-left", b"1");
        workspace(".ral-editor-begun", b"");
        let held = workspace(".ral-editor-held", b"1");
        held.try_lock().unwrap();
        temp.secret_dir(".ral-editor-bare").unwrap();
        workspace("elsewhere", b"1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt as _, symlink};
            symlink("elsewhere", temp.path().join(".ral-editor-link")).unwrap();
            workspace(".ral-editor-open", b"1");
            let open = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(temp.path().join(".ral-editor-open"), open).unwrap();
        }
        let mut kept = temp.names().unwrap();
        kept.retain(|name| name != ".ral-editor-left");
        sweep(&temp);
        assert_eq!(temp.names().unwrap(), kept);
        assert!(temp.dir("elsewhere").unwrap().stat("buffer.ral").is_some());
    }

    #[test]
    fn a_workspace_is_locked_while_its_ral_lives() {
        let mut shell = shell();
        let (workspace, path) = workspace(&mut shell, "draft");
        let folder = path.parent().unwrap();
        let lock = folder.join(LOCK);
        assert!(std::fs::metadata(&lock).unwrap().len() > 0);
        assert!(File::open(&lock).unwrap().try_lock().is_err());
        workspace.finish(&mut shell, Ok(())).unwrap();
        assert!(!folder.exists());
    }

    /// Run `script` as the editor of "original" under `grant`.
    #[cfg(unix)]
    fn run_child(script: &str, grant: Grant) -> Settled<Value> {
        fn child_edit(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
            let script = args[0].as_str("test editor")?;
            let args = ["-c", script, "ral-editor-test"].map(str::to_owned);
            edit_with("original", "/bin/sh", &args, mooring, shell)
        }
        static TEST_ENTRIES: [BuiltinEntry; 1] = [BuiltinEntry::new(
            Cow::Borrowed("test-editor"),
            scheme,
            "test editor",
            BuiltinBody::Static(child_edit),
        )];
        let mut runtime = ral_core::test_helper::core_runtime();
        runtime.install_builtins(&TEST_ENTRIES);
        let mut shell = Shell::fresh(runtime.into(), ral_core::test_helper::process_cwd(), true);
        let line = crate::repl::line_run(&format!("test-editor '{script}'"));
        shell
            .with_layer(layer(grant), |shell| shell.run(line))
            .expect_ran()
            .into_settled()
    }

    #[cfg(unix)]
    #[test]
    fn only_a_successful_childs_file_is_returned() {
        use ral_core::fact::FailureCode as _;
        let no_exec = Grant {
            allow: Side {
                run: listed([]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let refused = said(run_child("exit 0", no_exec));
        assert!(refused.contains("denied by active grant"), "{refused}");
        let edited = run_child(
            "printf edited > \"$1.new\"; /bin/mv \"$1.new\" \"$1\"",
            Grant::default(),
        );
        assert_eq!(edited.unwrap(), Value::string("edited"));
        let failed = run_child("printf discarded > \"$1\"; exit 7", Grant::default());
        assert!(
            matches!(failed, Err(Break::Error(ref e)) if e.failure_code().get() == 7),
            "{failed:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_confined_editor_never_falls_back_to_unconfined_execution() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let script = format!("printf ran > \"{}\"", marker.display());
        run_child(&script, Grant::default()).expect("the unconfined control must run");
        assert!(marker.exists());
        std::fs::remove_file(&marker).unwrap();

        // The draft is writable; the marker outside the workspace is not.
        let confined = Grant {
            allow: Side {
                read: listed([absolute("/")]),
                write: listed([absolute(ral_core::host::temp_dir())]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(&marker)]),
                ..Side::default()
            },
        };
        assert!(run_child(&script, confined).is_err());
        assert!(!marker.exists(), "the editor escaped its grant");
    }

    #[test]
    fn editor_command_refusals_keep_variable_and_cause() {
        use ral_core::external_editor::{EditorCommandCause, EditorCommandFailure, EditorVariable};
        for (visual, editor, variable, cause) in [
            (
                "\"\" --wait",
                "",
                EditorVariable::Visual,
                EditorCommandCause::NoProgram,
            ),
            (
                "",
                "\"\"",
                EditorVariable::Editor,
                EditorCommandCause::NoProgram,
            ),
        ] {
            let mut shell = shell();
            shell.set_env_var("VISUAL", visual).unwrap();
            shell.set_env_var("EDITOR", editor).unwrap();
            let refused = reason(edit(
                &[Value::string("draft")],
                &Mooring::adrift(),
                &mut shell,
            ));
            let failure = EditorCommandFailure { variable, cause };
            assert_eq!(
                refused,
                Reason::host(&RalFailure::Editor(EditorFailure::Command(failure)))
            );
        }
    }

    /// The edit's failure is the error and the cleanup's is written on stderr;
    /// an escape, from either, wins over both.
    #[test]
    fn a_failed_edit_and_a_failed_cleanup_are_both_reported() {
        let mut shell = shell();
        let (workspace, path) = workspace(&mut shell, "kept");
        let workspace = std::sync::Mutex::new(Some(workspace));
        let edit_failed = || failure(EditorFailure::NoPlugin);
        let entry = BuiltinEntry::new(
            Cow::Borrowed("failed-editor"),
            ral_core::typecheck::builtins::scheme::diverges,
            "test failed edit and cleanup",
            BuiltinBody::Captured(Arc::new(move |_, _, shell| {
                let workspace = workspace.lock().unwrap().take().expect("called once");
                shell.with_layer(layer(no_fs()), |shell| {
                    workspace.finish(shell, Err::<Value, _>(edit_failed()))
                })
            })),
        );
        let hook = HookName::session("failed-editor");
        let native = Value::builtin(entry.into());
        shell
            .register_hook(
                hook.clone(),
                native,
                HookSignature::Block,
                DefaultPolicy::denied(),
            )
            .unwrap();
        let ral_core::shell::run::RunReport::Ran {
            ending,
            captured: Some(captured),
            ..
        } = shell.run(ral_core::protocol::Run {
            program: ral_core::protocol::Program::Hook {
                name: hook,
                args: Vec::new(),
            },
            ..ral_core::protocol::Run::captured(
                "",
                ral_core::source::SourceOrigin::named("<editor-test>"),
            )
        })
        else {
            panic!("the editor hook must run with captured streams")
        };
        assert_eq!(
            reason(ending.into_settled()),
            reason::<()>(Err(edit_failed()))
        );
        let said = String::from_utf8(captured.stderr.bytes).unwrap();
        assert!(said.contains("does not allow write access"), "{said}");

        let exit = || Break::Escape(ral_core::shell::runtime::Escape::Exit(9));
        for (edit, removal) in [(edit_failed(), exit()), (exit(), edit_failed())] {
            assert!(matches!(
                joined(&mut shell, edit, removal),
                Break::Escape(_)
            ));
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
