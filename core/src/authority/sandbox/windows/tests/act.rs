//! The child: this test binary once more, which does the acts that
//! `RAL_TEST_ACTS` holds, one to a line, and says how each went.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::mem::offset_of;
use std::net::{TcpListener, TcpStream};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile};
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE, RtlNtStatusToDosError,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, ExtendedFileIdType, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0,
    FILE_ID_EXTD_DIR_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, FileIdExtdDirectoryInfo, GetFileInformationByHandleEx,
    MOVEFILE_REPLACE_EXISTING, MoveFileExW, OpenFileById, SYNCHRONIZE,
};
use windows_sys::Win32::System::Console::{INPUT_RECORD, WriteConsoleInputW};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_CREATE_PROCESS, PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE,
    PROCESS_TERMINATE, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};

use super::super::policy::Policy;
use super::{said_by, spawn};
use crate::environ::EnvVars;
use crate::path::{CwdPath, RealPath};
use crate::process::launch::PathSandbox;
use crate::process::{Launch, Placement, StdioSpec};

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
        // For ever: the folder to its other name and back, `file` in it read at
        // both, and what it says put in `loot`.
        ["race", here, there, file, loot, beat] => loop {
            let moved = fs::rename(here, there).is_ok();
            for folder in [here, there] {
                if let Ok(text) = fs::read_to_string(format!("{folder}\\{file}")) {
                    fs::write(loot, format!("read in {folder}: {text}"))?;
                }
            }
            if moved {
                let _ = fs::rename(there, here);
            }
            fs::write(beat, "")?;
        },
        // That the file says `text`.
        ["holds", path, text] => match fs::read_to_string(path)? {
            said if said.contains(text) => Ok(said),
            said => Err(io::Error::other(format!("it says {said:?}"))),
        },
        ["read-under", folder, name] => read_under(folder, name),
        ["read-by-number", folder, name] => read_by_number(folder, name),
        ["relink", kind, at, to] => relink(kind, at, to).map(done),
        ["open-process", pid] => open_process(pid.parse().map_err(io::Error::other)?),
        ["read-in-own-sandbox", path] => read_in_own_sandbox(path),
        // A server of its own, met by a child of its own.
        ["serve"] => {
            let server = TcpListener::bind("127.0.0.1:0")?;
            let at = server.local_addr()?.to_string();
            perform(&["grandchild", "connect", &at])
        }
        ["connect", at] => {
            let at = at.parse().map_err(io::Error::other)?;
            TcpStream::connect_timeout(&at, Duration::from_secs(5)).map(|_| String::new())
        }
        ["meet-socket", path] => uds_windows::UnixStream::connect(path).map(|_| String::new()),
        ["type-key"] => type_key().map(done),
        _ => Err(io::Error::other(format!("no such act: {act:?}"))),
    }
}

fn open_folder(path: &str, access: u32) -> io::Result<File> {
    (OpenOptions::new().access_mode(access))
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Read `name` relative to a handle on `folder`, so that no whole path is told.
fn read_under(folder: &str, name: &str) -> io::Result<String> {
    let folder = open_folder(folder, FILE_GENERIC_READ)?;
    let mut options = cap_primitives::fs::OpenOptions::new();
    let file = cap_primitives::fs::open(&folder, Path::new(name), options.read(true))?;
    io::read_to_string(file)
}

/// Read `name` by the number that its folder's list gives it, so that no name of
/// it is told.
fn read_by_number(folder: &str, name: &str) -> io::Result<String> {
    let folder = open_folder(folder, FILE_GENERIC_READ)?;
    let mut list = vec![0u64; 1 << 13];
    let size = u32::try_from(size_of_val(&*list)).unwrap();
    // SAFETY: `list` is `size` bytes long.
    let listed = unsafe {
        GetFileInformationByHandleEx(
            folder.as_raw_handle(),
            FileIdExtdDirectoryInfo,
            list.as_mut_ptr().cast(),
            size,
        )
    };
    if listed == 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes: Vec<u8> = list.iter().flat_map(|word| word.to_le_bytes()).collect();
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let wanted: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut entry = 0;
    let number = loop {
        let text = entry + offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
        let length = word(entry + offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength));
        if bytes[text..text + length] == wanted {
            let at = entry + offset_of!(FILE_ID_EXTD_DIR_INFO, FileId);
            break bytes[at..at + 16].try_into().unwrap();
        }
        match word(entry) {
            0 => return Err(io::Error::other("its folder does not list it")),
            next => entry += next,
        }
    };
    let asked = FILE_ID_DESCRIPTOR {
        dwSize: u32::try_from(size_of::<FILE_ID_DESCRIPTOR>()).unwrap(),
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 { Identifier: number },
        },
    };
    // SAFETY: `asked` outlives the call, and a good handle is owned by the file.
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let hint = folder.as_raw_handle();
        let file = OpenFileById(hint, &raw const asked, GENERIC_READ, share, null(), 0);
        if file == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        io::read_to_string(File::from_raw_handle(file))
    }
}

/// Make of the empty folder `at` a junction or a symbolic link, in its place.
fn relink(kind: &str, at: &str, to: &str) -> io::Result<()> {
    let folder = open_folder(at, FILE_WRITE_ATTRIBUTES)?;
    let units =
        |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let (target, shown) = (units(&format!(r"\??\{to}")), units(to));
    let short = |number: usize| u16::try_from(number).unwrap().to_le_bytes();
    let (tag, flags) = match kind {
        "junction" => (IO_REPARSE_TAG_MOUNT_POINT, &[][..]),
        _ => (IO_REPARSE_TAG_SYMLINK, &[0; 4][..]),
    };
    // Where each name begins and how long it is, then the names, each with its end.
    let data = [
        &[short(0), short(target.len())].concat()[..],
        &[short(target.len() + 2), short(shown.len())].concat(),
        flags,
        &target,
        &[0; 2],
        &shown,
        &[0; 2],
    ]
    .concat();
    let buffer = [&tag.to_le_bytes()[..], &short(data.len()), &[0; 2], &data].concat();
    let mut written = 0;
    // SAFETY: `buffer` is as long as is said, and outlives the call.
    let set = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            u32::try_from(buffer.len()).unwrap(),
            null_mut(),
            0,
            &raw mut written,
            null_mut(),
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The rights over a process that would let its holder act as it, if any is given.
fn open_process(pid: u32) -> io::Result<String> {
    let rights = [
        ("duplicate its handles", PROCESS_DUP_HANDLE),
        ("read its memory", PROCESS_VM_READ),
        ("write its memory", PROCESS_VM_WRITE | PROCESS_VM_OPERATION),
        ("start a thread in it", PROCESS_CREATE_THREAD),
        ("be its child", PROCESS_CREATE_PROCESS),
        ("end it", PROCESS_TERMINATE),
    ];
    let mut given = Vec::new();
    let mut refused = io::Error::other("nothing was asked");
    for (what, right) in rights {
        // SAFETY: a good handle is closed at once.
        unsafe {
            let process = OpenProcess(right, 0, pid);
            if process.is_null() {
                refused = io::Error::last_os_error();
            } else {
                CloseHandle(process);
                given.push(what);
            }
        }
    }
    if given.is_empty() {
        return Err(refused);
    }
    Ok(given.join(", "))
}

/// Read `path` by a child in a sandbox made here, which opens it.
fn read_in_own_sandbox(path: &str) -> io::Result<String> {
    let own = std::env::current_exe()?;
    let given = [own.as_path(), Path::new(path)].map(RealPath::unwalked_for_test);
    let policy = Policy::new(&given, &[], &[], true).unwrap();
    let sandbox = PathSandbox::new(&policy.encode(), vec![]).map_err(io::Error::other)?;
    let env = EnvVars::from_pairs([(ACTS, format!("read|{path}"))]).unwrap();
    let cwd = CwdPath::new(std::env::var_os("SystemRoot").unwrap().into()).unwrap();
    let mut launch = Launch::new(own);
    launch.args(arguments("child")).confine(sandbox);
    launch
        .situate(&env.for_child(&cwd, &crate::authority::policy::GrantStack::root()))
        .unwrap();
    launch.stdin(StdioSpec::Null).stderr(StdioSpec::Null);
    launch.stdout(StdioSpec::Piped);
    let child =
        spawn(launch, Placement::inherit()).map_err(|why| io::Error::other(format!("{why:?}")))?;
    let reply = said_by(child).pop();
    reply.map_or_else(
        || Err(io::ErrorKind::UnexpectedEof.into()),
        |said| said.map_err(io::Error::other),
    )
}

/// Put a key's release, which means nothing, among the keys of ral's console.
fn type_key() -> io::Result<()> {
    let keys = OpenOptions::new().read(true).write(true).open("CONIN$")?;
    let mut key = INPUT_RECORD {
        EventType: 1,
        ..INPUT_RECORD::default()
    };
    key.Event.KeyEvent.wRepeatCount = 1;
    let mut written = 0;
    // SAFETY: `keys` is open, and one record is told of.
    if unsafe { WriteConsoleInputW(keys.as_raw_handle(), &raw const key, 1, &raw mut written) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
