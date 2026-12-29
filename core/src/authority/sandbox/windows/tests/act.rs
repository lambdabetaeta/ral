//! The child: this test binary once more, which does the acts that
//! `RAL_TEST_ACTS` holds, one to a line, and says how each went.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use windows_sys::Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile};
use windows_sys::Win32::Foundation::RtlNtStatusToDosError;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
    SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

pub(super) const ACTS: &str = "RAL_TEST_ACTS";
/// Marks the child's own lines among the test harness's.
const SAID: &str = "@@";

pub(super) type Reply = Result<String, String>;

/// The arguments by which this binary runs the test `name` of the parent module alone.
pub(super) fn arguments(name: &str) -> [String; 3] {
    let module = module_path!().split_once("::").expect("a crate").1;
    let module = module.rsplit_once("::").expect("a parent").0;
    [
        format!("{module}::{name}"),
        "--exact".into(),
        "--nocapture".into(),
    ]
}

/// The replies among a child's output.
pub(super) fn replies(output: &str) -> Vec<Reply> {
    let reply = |line: &str| {
        let said = line.split_once(SAID)?.1;
        let good = said.strip_prefix('+').map(|text| Ok(text.to_owned()));
        good.or_else(|| said.strip_prefix('-').map(|text| Err(text.to_owned())))
    };
    output.lines().filter_map(reply).collect()
}

/// Do every act that this process was started for; none, for the test runner.
pub(super) fn child() {
    let Ok(acts) = std::env::var(ACTS) else {
        return;
    };
    for act in acts.lines() {
        let words: Vec<_> = act.split('|').collect();
        let (sign, said) = match perform(&words) {
            Ok(said) => ('+', said),
            Err(error) => ('-', error.to_string()),
        };
        println!("\n{SAID}{sign}{}", said.replace(char::is_control, " "));
    }
}

fn perform(act: &[&str]) -> io::Result<String> {
    let done = |()| String::new();
    match *act {
        ["read", path] => fs::read_to_string(path),
        ["create", path] => File::create_new(path)?.write_all(b"made").map(done),
        // Never creates: the file must be the one that was there.
        ["overwrite", path] => (OpenOptions::new().write(true).open(path)?)
            .write_all(b"CHANGED")
            .map(done),
        ["mkdir", path] => fs::create_dir(path).map(done),
        ["list", path] => {
            let names: io::Result<Vec<_>> = (fs::read_dir(path)?)
                .map(|entry| Ok(entry?.file_name()))
                .collect();
            names.map(|names| format!("{names:?}"))
        }
        ["remove", path] => fs::remove_file(path).map(done),
        ["remove-tree", path] => fs::remove_dir_all(path).map(done),
        ["rename", from, to] => fs::rename(from, to).map(done),
        ["carry", from, folder, name] => carry(from, folder, name).map(done),
        ["link", from, to] => fs::hard_link(from, to).map(done),
        ["symlink", from, to] => std::os::windows::fs::symlink_file(from, to).map(done),
        ["run", program, ref arguments @ ..] => run(Command::new(program).args(arguments)),
        ["grandchild", ref act @ ..] => {
            let mut again = Command::new(std::env::current_exe()?);
            let said = run(again.args(arguments("child")).env(ACTS, act.join("|")))?;
            let reply = replies(&said).pop().ok_or(io::ErrorKind::UnexpectedEof)?;
            reply.map_err(io::Error::other)
        }
        // Start a child of its own that does the act, and end as soon as `sign` is there.
        ["leave", sign, ref act @ ..] => {
            let mut left = Command::new(std::env::current_exe()?);
            let left = left.args(arguments("child")).env(ACTS, act.join("|"));
            left.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
            while !Path::new(sign).exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(String::new())
        }
        // Say that the acts have begun, and wait to be let go on.
        ["meet", begun, go_on] => {
            fs::write(begun, "")?;
            while !Path::new(go_on).exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(String::new())
        }
        // For ever: the folder to its other name and back, the file read there,
        // and what it says put in `loot`.
        ["race", here, there, file, loot, beat] => loop {
            if fs::rename(here, there).is_ok() {
                if let Ok(text) = fs::read_to_string(file) {
                    fs::write(loot, text)?;
                }
                let _ = fs::rename(there, here);
            }
            fs::write(beat, "")?;
        },
        _ => Err(io::Error::other(format!("no such act: {act:?}"))),
    }
}

/// Run a program to its end, and give all that it said.
fn run(command: &mut Command) -> io::Result<String> {
    let (mut output, input) = io::pipe()?;
    let mut child = command.stdout(input.try_clone()?).stderr(input).spawn()?;
    // The command keeps the pipe's other ends, and the read would wait for them.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut said = Vec::new();
    output.read_to_end(&mut said)?;
    let status = child.wait()?;
    let said = String::from_utf8_lossy(&said).into_owned();
    if status.success() {
        Ok(said)
    } else {
        Err(io::Error::other(format!("{status}: {said}")))
    }
}

/// Rename `from` into `folder` as `name`, by whichever of three ways works.
fn carry(from: &str, folder: &str, name: &str) -> io::Result<()> {
    let to = format!("{folder}\\{name}");
    fs::rename(from, &to).or_else(|first| {
        move_file(from, &to).or_else(|second| {
            rename_at(from, folder, name)
                .map_err(|third| io::Error::other(format!("{first}; {second}; {third}")))
        })
    })
}

fn move_file(from: &str, to: &str) -> io::Result<()> {
    let wide = |text: &str| -> Vec<u16> {
        (std::ffi::OsStr::new(text).encode_wide().chain([0])).collect()
    };
    // SAFETY: both names are NUL-terminated and outlive the call.
    let moved = unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A rename relative to a folder's handle: `FILE_RENAME_INFORMATION` is a flag
/// word, that handle, the name's length in bytes, and the name.
fn rename_at(from: &str, folder: &str, name: &str) -> io::Result<()> {
    let open = |path: &str, access| {
        (OpenOptions::new().access_mode(access))
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    let file = open(from, DELETE | SYNCHRONIZE)?;
    let folder = open(folder, FILE_GENERIC_READ)?;
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut bytes = vec![0; 8];
    bytes.extend_from_slice(&(folder.as_raw_handle() as u64).to_le_bytes());
    bytes.extend_from_slice(&u32::try_from(name.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(&name);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    let words: Vec<u64> = (bytes.as_chunks().0.iter())
        .map(|&word| u64::from_le_bytes(word))
        .collect();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: `words` is aligned for the handle and laid out as the class wants;
    // both handles are live.
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &raw mut status,
            words.as_ptr().cast(),
            u32::try_from(bytes.len()).unwrap(),
            FileRenameInformation,
        )
    };
    if result < 0 {
        // SAFETY: a plain conversion of a status code.
        let code = unsafe { RtlNtStatusToDosError(result) };
        return Err(io::Error::from_raw_os_error(code.cast_signed()));
    }
    Ok(())
}
