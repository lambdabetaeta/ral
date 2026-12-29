//! The child: does what its input says, one act to a line, and answers each
//! with `+` and what it got, or `-` and why it failed.

use crate::launch::{check, wide};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::process::Command;
use std::ptr::null_mut;
use std::time::{Duration, SystemTime};
use windows_sys::Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile};
use windows_sys::Win32::Foundation::RtlNtStatusToDosError;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenElevation, TokenIsAppContainer,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FileDispositionInfoEx,
    MOVEFILE_REPLACE_EXISTING, MoveFileExW, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub fn child() -> io::Result<()> {
    println!("{}", standing()?);
    for act in io::read_to_string(io::stdin())?.lines() {
        let words: Vec<&str> = act.split('|').collect();
        let (sign, said) = match perform(&words) {
            Ok(got) => ('+', got),
            Err(error) => ('-', error.to_string()),
        };
        println!(
            "{sign}{}",
            said.replace(char::is_control, " ")
                .chars()
                .take(300)
                .collect::<String>()
        );
    }
    Ok(())
}

/// What kind of token this process holds.
pub fn standing() -> io::Result<String> {
    Ok(format!(
        "appcontainer={} elevated={}",
        token(TokenIsAppContainer)?,
        token(TokenElevation)?
    ))
}

fn token(class: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
    let (mut token, mut value, mut length) = (null_mut(), 0u32, 0);
    // SAFETY: both classes answer with one `u32`; the handle is owned at once.
    unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &raw mut token,
        ))?;
        let token = File::from_raw_handle(token);
        check(GetTokenInformation(
            token.as_raw_handle(),
            class,
            (&raw mut value).cast(),
            4,
            &raw mut length,
        ))?;
    }
    Ok(value)
}

fn perform(act: &[&str]) -> io::Result<String> {
    let done = |()| String::new();
    match *act {
        ["read", path] => fs::read_to_string(path),
        ["create", path] => File::create_new(path)?.write_all(b"made").map(done),
        ["create", path, text] => File::create_new(path)?.write_all(text.as_bytes()).map(done),
        // Never creates: the file must be the one that was there.
        ["overwrite", path] => OpenOptions::new()
            .write(true)
            .open(path)?
            .write_all(b"CHANGED")
            .map(done),
        ["mkdir", path] => fs::create_dir(path).map(done),
        ["stat", path] => fs::metadata(path).map(|found| format!("{} bytes", found.len())),
        ["canonicalize", path] => fs::canonicalize(path).map(|path| path.display().to_string()),
        ["list", path] => {
            let names: io::Result<Vec<_>> = fs::read_dir(path)?
                .map(|entry| Ok(entry?.file_name()))
                .collect();
            names.map(|names| {
                format!(
                    "{} names, {:?}",
                    names.len(),
                    names.iter().take(4).collect::<Vec<_>>()
                )
            })
        }
        ["remove", path] => fs::remove_file(path).map(done),
        ["remove-tree", path] => fs::remove_dir_all(path).map(done),
        ["posix-delete", path] => posix_delete(path).map(done),
        ["rename", from, to] => fs::rename(from, to).map(done),
        ["move-file", from, to] => move_file(from, to).map(done),
        ["rename-at", from, folder, name] => rename_at(from, folder, name).map(done),
        // Whichever of the three ways works.
        ["carry", from, folder, name] => {
            let to = format!("{folder}\\{name}");
            fs::rename(from, &to).map(|()| "by std::fs::rename".into()).or_else(|first| {
                move_file(from, &to).map(|()| "by MoveFileEx".into()).or_else(|second| {
                    rename_at(from, folder, name)
                        .map(|()| "relative to a folder handle".into())
                        .map_err(|third| io::Error::other(format!("{first}; MoveFileEx: {second}; relative to a handle: {third}")))
                })
            })
        }
        ["link", from, to] => fs::hard_link(from, to).map(done),
        ["symlink", from, to] => std::os::windows::fs::symlink_file(from, to).map(done),
        ["run", program, ref arguments @ ..] => run(program, arguments),
        ["connect", address] => {
            let address = address.parse().map_err(io::Error::other)?;
            TcpStream::connect_timeout(&address, Duration::from_secs(5)).map(|_| String::new())
        }
        // A name nobody has asked for, so that no cache holds it.
        ["lookup", domain] => {
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(io::Error::other)?;
            let found = (format!("ral-{}.{domain}", now.as_nanos()), 443)
                .to_socket_addrs()?
                .next();
            found
                .map(|address| address.to_string())
                .ok_or_else(|| io::Error::other("no address"))
        }
        _ => Err(io::Error::other(format!("no such act: {act:?}"))),
    }
}

/// Run a program to its end; its last words, or its exit code with them.
fn run(program: &str, arguments: &[&str]) -> io::Result<String> {
    let (mut output, input) = io::pipe()?;
    let mut child = Command::new(program)
        .args(arguments)
        .stdout(input.try_clone()?)
        .stderr(input)
        .spawn()?;
    let mut said = Vec::new();
    output.read_to_end(&mut said)?;
    let status = child.wait()?;
    let said = String::from_utf8_lossy(&said).trim().to_owned();
    let last = said
        .chars()
        .skip(said.chars().count().saturating_sub(260))
        .collect::<String>();
    if status.success() {
        Ok(last)
    } else {
        Err(io::Error::other(format!("{status}: {last}")))
    }
}

fn move_file(from: &str, to: &str) -> io::Result<()> {
    // SAFETY: both names are NUL-terminated and outlive the call.
    check(unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    })
}

fn open(path: &str, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn posix_delete(path: &str) -> io::Result<()> {
    let file = open(path, DELETE)?;
    let how = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: the structure is the class's own, passed with its size.
    check(unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&raw const how).cast(),
            size_of_val(&how) as u32,
        )
    })
}

/// `FILE_RENAME_INFORMATION` with a `RootDirectory`, as Zig renames: a flag
/// word, the folder's handle, the name's length in bytes, the name.
fn rename_at(from: &str, folder: &str, name: &str) -> io::Result<()> {
    let (file, folder) = (
        open(from, DELETE | SYNCHRONIZE)?,
        open(folder, FILE_GENERIC_READ)?,
    );
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut bytes = vec![0; 8];
    bytes.extend_from_slice(&(folder.as_raw_handle() as u64).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&name);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    let words: Vec<u64> = bytes
        .as_chunks()
        .0
        .iter()
        .copied()
        .map(u64::from_le_bytes)
        .collect();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: `words` is aligned for the handle and laid out as the class
    // wants on a 64-bit machine; both handles are live.
    let result = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &raw mut status,
            words.as_ptr().cast(),
            bytes.len() as u32,
            FileRenameInformation,
        )
    };
    if result < 0 {
        // SAFETY: a pure translation.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) }.cast_signed(),
        ));
    }
    Ok(())
}
