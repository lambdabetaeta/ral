//! The walk on a Windows volume.

use super::super::super::names::{EntryName, rooted};
use super::super::super::trace::{Kind, ObjectId};
use super::super::resolve::{LeafMode, walk, walk_dir, walk_dir_made, walk_excluded, walk_lenient};
use super::super::write::Rename;
use super::super::{Access, Dir, Located, Sharing, Streaming, Visibility, Writing, host};
use super::{named, writable, writing};
use crate::environ::EnvVars;
use crate::path::{LexicalPath, Resolver};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Wdk::Storage::FileSystem::SYMLINK_FLAG_RELATIVE;
use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorControl, INHERITED_ACE, OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR,
    SE_DACL_PROTECTED, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetVolumeNameForVolumeMountPointW, READ_CONTROL,
};
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
};

fn spelled(path: &Path) -> LexicalPath {
    let cwd = crate::test_helper::process_cwd();
    Resolver::at(&EnvVars::new(), &cwd).anchor(path)
}

/// `path` walked, and the directory `path` entered, as these tests hold
/// them: retagged as judged for writing, since the tests judge nothing.
fn walked(path: &Path) -> Located<Writing> {
    writing(walk(&spelled(path), LeafMode::Follow).unwrap())
}

fn entered(path: &Path) -> Dir<Writing> {
    writable(walk_dir(&spelled(path)).unwrap())
}

fn name(raw: &str) -> EntryName {
    EntryName::parse(OsStr::new(raw)).expect("a name")
}

fn read_all(path: &Path) -> String {
    let mut text = String::new();
    std::fs::File::open(path)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// A handle on `path` that asks attributes alone, which Windows grants for a
/// directory too, given backup semantics.
fn attributes_of(path: &Path) -> File {
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap()
}

/// The names in `dir`, sorted.
fn names_in(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

fn icacls(path: &Path, args: &[&str]) {
    let output = std::process::Command::new(r"C:\Windows\System32\icacls.exe")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "icacls {path:?} {args:?}: {output:?}"
    );
}

/// A deny of `rights` to the current user on `path`, lifted when dropped.
struct Denied<'a> {
    path: &'a Path,
    user: String,
}

impl<'a> Denied<'a> {
    fn new(path: &'a Path, rights: &str) -> Self {
        let whoami = std::process::Command::new(r"C:\Windows\System32\whoami.exe")
            .output()
            .unwrap();
        let user = String::from_utf8(whoami.stdout).unwrap().trim().to_owned();
        icacls(path, &["/deny", &format!("{user}:({rights})")]);
        Self { path, user }
    }
}

impl Drop for Denied<'_> {
    fn drop(&mut self) {
        icacls(self.path, &["/remove:d", &self.user]);
    }
}

/// `path` spelled through the GUID of its volume, `\\?\Volume{…}\…`, which
/// has no drive letter.
fn volume_spelling(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        panic!("{path:?} has no drive");
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        panic!("{path:?} is not on a drive");
    };
    let root: Vec<u16> = format!(r"{}:\", char::from(drive))
        .encode_utf16()
        .chain([0])
        .collect();
    let mut volume = [0u16; 64];
    // SAFETY: `root` is NUL-terminated and `volume` holds the 64 units the
    // call is told of.
    let ok = unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), volume.as_mut_ptr(), 64) };
    assert_ne!(ok, 0, "{path:?} is on a volume with no GUID path");
    let len = volume.iter().position(|&unit| unit == 0).unwrap();
    PathBuf::from(std::ffi::OsString::from_wide(&volume[..len]))
        .join(path.components().skip(2).collect::<PathBuf>())
}

#[test]
fn existing_and_absent_leaves_use_the_parents_stored_case() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("StoredCase");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("File"), "x").unwrap();
    for (spelled, stored) in [("file", "File"), ("new", "new")] {
        let located = walked(&tmp.path().join("storedcase").join(spelled));
        assert!(
            located
                .real()
                .as_path()
                .ends_with(Path::new("StoredCase").join(stored)),
            "{}",
            located.real()
        );
    }
}

/// What a link target may splice in, and the walk refuses on restart:
/// a drive-relative name, which `Path::join` lets replace the walked
/// prefix, and a head `std::path` reads on the current drive.
#[test]
fn a_walk_starts_only_from_a_parsed_root() {
    for raw in ["x", "C:x", r"\x", r"\\x", r"/\x", r"\\\srv\sh"] {
        assert_eq!(
            rooted(Path::new(raw)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{raw}"
        );
    }
    for raw in [r"C:\x", r"\\srv\sh\x", r"\\?\C:\x"] {
        assert!(rooted(Path::new(raw)).is_ok(), "{raw}");
    }
}

/// The 8.3 alias Windows keeps for `path`, if this volume keeps one.
fn short_name(path: &Path) -> Option<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: `wide` is NUL-terminated and `buf` holds the 1024 units
    // the call is told of.
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
    buf.truncate(usize::try_from(len).ok().filter(|&n| n > 0 && n < 1024)?);
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf)))
}

/// A file reached by its short alias matches an exclusion on its long name.
#[test]
fn a_file_reached_by_its_short_alias_locates_at_its_long_name() {
    let tmp = tempfile::tempdir().unwrap();
    let long = tmp.path().join("secretfile-with-a-long-name.txt");
    std::fs::write(&long, "x").unwrap();
    let Some(short) = short_name(&long).filter(|s| s.file_name() != long.file_name()) else {
        eprintln!("skip: this volume keeps no 8.3 names, so there is no alias to walk");
        return;
    };
    let located = walked(&short);
    assert_eq!(
        located.real().as_path().file_name(),
        long.file_name(),
        "the walk kept the short alias {short:?}"
    );
    let folder = LexicalPath::absolute(tmp.path()).unwrap();
    let answers = walk_dir(&folder).unwrap().answers().unwrap();
    for name in [&long, &short] {
        let mut answers = answers.iter().map(EntryName::as_os_str);
        assert!(answers.any(|a| Some(a) == name.file_name()), "{name:?}");
    }
}

/// An identity is the volume serial and the 128-bit file id of the handle:
/// every handle on an object and every name of it agree, and two objects do
/// not.
#[test]
fn an_identity_is_the_file_id_of_the_handle() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("f"), b"body").unwrap();
    std::fs::hard_link(tmp.path().join("f"), tmp.path().join("linked")).unwrap();
    std::fs::write(tmp.path().join("other"), b"body").unwrap();
    let ids = |entry: &str| ObjectId::of(&File::open(tmp.path().join(entry)).unwrap()).unwrap();
    assert_eq!(ids("f"), ids("f"));
    assert_eq!(ids("f"), ids("linked"));
    assert_ne!(ids("f"), ids("other"));
    assert_eq!(walked(&tmp.path().join("f")).trace().last_id(), ids("f"));
    let dir = entered(tmp.path());
    for entry in dir.read_dir().unwrap() {
        let name = entry.name().as_os_str().to_owned();
        assert_eq!(entry.stat().unwrap().id, ids(&name.to_string_lossy()));
    }
}

/// Reopening a directory derives from its handle, even after that directory
/// moves and its old name is taken. Metadata, security and listing handles
/// must all describe the original object, never its replacement.
#[test]
fn a_reopened_directory_is_the_held_object_after_its_name_is_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("original");
    let moved = tmp.path().join("moved");
    std::fs::create_dir(&original).unwrap();
    std::fs::write(original.join("kept"), b"original").unwrap();
    let handle = attributes_of(&original);
    let id = ObjectId::of(&handle).unwrap();

    std::fs::rename(&original, &moved).unwrap();
    std::fs::create_dir(&original).unwrap();
    std::fs::write(original.join("replacement"), b"new").unwrap();

    let reopened = host::reopen_shared(&handle, READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap();
    assert_eq!(ObjectId::of(&reopened).unwrap(), id);
    assert_eq!(host::stat(&reopened).unwrap().stat.kind, Kind::Dir);
    assert_ne!(ObjectId::of(&attributes_of(&original)).unwrap(), id);
    let listed = host::names(&reopened).unwrap();
    for entry in &listed {
        let stat = host::stat_at(&reopened, entry.as_os_str()).unwrap();
        assert_eq!(stat.stat.kind, Kind::File);
    }
    assert_eq!(listed, [name("kept")]);
}

/// A `BACKUP_SEMANTICS` handle opened by any spelling answers the long name
/// the volume stores, which is what the step records.
#[test]
fn file_normalized_name_info_answers_the_stored_case() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("Parent/Child")).unwrap();
    let handle = attributes_of(&tmp.path().join("parent").join("child"));
    let wide = host::normalized(&handle).unwrap();
    let stored = String::from_utf16(&wide).unwrap();
    assert!(stored.ends_with(r"\Parent\Child"), "{stored}");
}

/// A directory the walk holds shares no delete, so neither it nor anything
/// above it moves while the `Dir` or the `Located` lives, and each moves once
/// it is dropped.
#[test]
fn a_held_prefix_refuses_a_rename_while_it_lives() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
    std::fs::write(tmp.path().join("a/b/f"), b"x").unwrap();

    let dir = entered(&tmp.path().join("a/b"));
    assert!(std::fs::rename(tmp.path().join("a/b"), tmp.path().join("a/c")).is_err());
    assert!(std::fs::rename(tmp.path().join("a"), tmp.path().join("z")).is_err());
    drop(dir);
    std::fs::rename(tmp.path().join("a"), tmp.path().join("z")).unwrap();

    let located = walked(&tmp.path().join("z/b/f"));
    assert!(std::fs::rename(tmp.path().join("z/b"), tmp.path().join("z/c")).is_err());
    assert!(std::fs::rename(tmp.path().join("z"), tmp.path().join("y")).is_err());
    drop(located);
    std::fs::rename(tmp.path().join("z"), tmp.path().join("y")).unwrap();
}

/// Enumeration supplies names only; a volume whose handle answers no 128-bit
/// id still lists with the same 64-bit identity as [`ObjectId::of`], and a
/// zero reparse tag where that class is unsupported. It creates a directory
/// under the held one, and its writes land, over a file and at a free name,
/// but not at a taken one, leaving no sibling. `RAL_TEST_FAT_VOLUME` names a
/// directory on such a volume, a FAT VHD, which may be mounted with no drive
/// letter (a `\\?\Volume{GUID}\` spelling).
#[test]
fn a_listing_uses_the_handles_64_bit_identity_on_a_volume_without_128_bit_ids() {
    let Some(volume) = std::env::var_os("RAL_TEST_FAT_VOLUME") else {
        eprintln!("skip: RAL_TEST_FAT_VOLUME names no directory on a volume without 128-bit ids");
        return;
    };
    let tmp = tempfile::tempdir_in(volume).unwrap();
    let at = |entry: &str| tmp.path().join(entry);
    std::fs::write(at("f"), b"body").unwrap();
    std::fs::create_dir(at("d")).unwrap();
    let dir = entered(tmp.path());
    let mut listed = 0;
    for entry in dir.read_dir().unwrap() {
        let file = attributes_of(&at(&entry.name().as_os_str().to_string_lossy()));
        assert_eq!(entry.stat().unwrap().id, ObjectId::of(&file).unwrap());
        listed += 1;
    }
    assert_eq!(listed, 2);
    assert_eq!(
        walked(&at("f")).trace().last_id(),
        ObjectId::of(&attributes_of(&at("f"))).unwrap()
    );
    assert!(walked(&at("d")).stat().unwrap().reparse_tag.is_none());

    drop(
        writing(dir.absent(name("made")))
            .create_dir(Visibility::Public)
            .unwrap(),
    );
    assert!(at("made").is_dir());
    let mut staged = walked(&at("f")).stage(Visibility::Public).unwrap();
    staged.file().write_all(b"new").unwrap();
    staged.replace().unwrap();
    assert_eq!(read_all(&at("f")), "new");
    let vacant = |body: &[u8]| {
        writing(dir.absent(name("g")))
            .write_new(body, Visibility::Public)
            .map(drop)
    };
    vacant(b"new").unwrap();
    let taken = vacant(b"other").unwrap_err();
    assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(read_all(&at("g")), "new");
    assert_eq!(names_in(tmp.path()), ["d", "f", "g", "made"]);
}

/// A directory step holds the directory in place by asking the traverse right
/// and sharing no delete, so a handle with `DELETE` access refuses it; a leaf
/// step asks attributes alone, which takes no part in the sharing check, and
/// is let by.
#[test]
fn a_directory_step_holds_by_traverse_and_a_leaf_step_by_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("d")).unwrap();
    let parent = entered(tmp.path());
    let step = |sharing| host::step(&parent.node.directory, &name("d"), sharing).map(|_| ());

    let deleter = std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(tmp.path().join("d"))
        .unwrap();
    let err = step(Sharing::Directory).unwrap_err();
    assert_eq!(
        err.raw_os_error(),
        i32::try_from(ERROR_SHARING_VIOLATION).ok(),
        "{err}"
    );
    step(Sharing::Leaf).unwrap();
    drop(deleter);
    step(Sharing::Directory).unwrap();
}

/// An ancestor the user may pass through and not list is walked: the step
/// asks the traverse right, not the right to list, and only the listing,
/// which reopens the handle, refuses.
#[test]
fn an_ancestor_the_user_may_traverse_but_not_list_is_walked() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    std::fs::create_dir_all(a.join("b")).unwrap();
    std::fs::write(a.join("b/f"), b"x").unwrap();
    let _denied = Denied::new(&a, "RD");

    assert!(walked(&a.join("b/f")).stat().is_some());
    let err = entered(&a).read_dir().map(|_| ()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
}

/// A file whose traverse right is denied is a file where a directory was
/// expected, not a directory the user may not enter.
#[test]
fn a_file_in_a_directorys_place_is_not_a_directory_whatever_its_rights() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("f");
    std::fs::write(&f, b"x").unwrap();
    let _denied = Denied::new(&f, "X");

    let err = walk(&spelled(&f.join("g")), LeafMode::Follow)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotADirectory, "{err}");
}

/// A directory is made under the held handle, whatever its path, and a taken
/// name is `AlreadyExists`; a spelling through the volume's GUID, which has no
/// drive letter, lands in the same place.
#[test]
fn create_dir_makes_the_entry_under_the_held_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let create = |at: &Path, made: &str| {
        writing(entered(at).absent(name(made))).create_dir(Visibility::Public)
    };

    let made = create(tmp.path(), "made").unwrap();
    assert!(made.real().as_path().ends_with("made"), "{}", made.real());
    assert!(tmp.path().join("made").is_dir());
    let again = create(tmp.path(), "made").map(|_| ()).unwrap_err();
    assert_eq!(again.kind(), io::ErrorKind::AlreadyExists, "{again}");

    let guid = volume_spelling(tmp.path());
    drop(create(&guid, "by_guid").unwrap());
    assert!(tmp.path().join("by_guid").is_dir());
    let again = create(&guid, "by_guid").map(|_| ()).unwrap_err();
    assert_eq!(again.kind(), io::ErrorKind::AlreadyExists, "{again}");
}

/// A staged write that is dropped, and one whose commit fails, discard the
/// sibling by its own handle: the directory shows the target alone.
#[test]
fn a_dropped_or_failed_staged_write_leaves_no_sibling() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("f");
    std::fs::write(&f, b"old").unwrap();

    drop(walked(&f).stage(Visibility::Public).unwrap());
    assert_eq!(names_in(tmp.path()), ["f"]);

    // Move `f` aside; its open handle would leave a deletion pending.
    let mut staged = walked(&f).stage(Visibility::Public).unwrap();
    staged.file().write_all(b"new").unwrap();
    let old = tmp.path().join("old");
    std::fs::rename(&f, &old).unwrap();
    std::fs::create_dir(&f).unwrap();
    assert!(staged.replace().is_err());
    std::fs::remove_file(&old).unwrap();
    assert_eq!(names_in(tmp.path()), ["f"]);
    assert!(f.is_dir());
}

/// A read-only file is refused at the stage, before anything is made beside
/// it, not at the commit, where the rename would refuse it.
#[test]
fn a_read_only_file_is_not_staged_over() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("f");
    std::fs::write(&f, b"old").unwrap();
    let mut permissions = std::fs::metadata(&f).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&f, permissions).unwrap();

    let err = walked(&f).stage(Visibility::Public).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    assert_eq!(read_all(&f), "old");
    assert_eq!(names_in(tmp.path()), ["f"]);
}

/// Both writable reopen modes retain the attribute access that streaming
/// writes need to stat their handle before changing any bytes.
#[test]
fn streaming_an_existing_file_keeps_metadata_access_and_append_semantics() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("f");
    for mode in [Streaming::Append, Streaming::Truncate] {
        std::fs::write(&path, b"12345").unwrap();
        let mut streamed = walked(&path).open_streaming(mode).unwrap();
        assert!(!streamed.created());
        assert_eq!(host::stat(streamed.file()).unwrap().stat.len, 5);
        let expected = match mode {
            Streaming::Append => "12345x",
            Streaming::Truncate => {
                streamed.truncate().unwrap();
                "x"
            }
        };
        streamed.file().write_all(b"x").unwrap();
        drop(streamed);
        assert_eq!(read_all(&path), expected);
    }
}

/// A reparse buffer of `tag`, holding `substitute` and, after it, the same as
/// the print name: a symlink's carries `flags`, a mount point's has none.
fn reparse_buffer(tag: u32, flags: Option<u32>, substitute: &str) -> Vec<u8> {
    let wide: Vec<u8> = substitute
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let len = u16::try_from(wide.len()).unwrap();
    let mut buf = Vec::new();
    buf.extend(tag.to_le_bytes());
    buf.extend(0u16.to_le_bytes());
    buf.extend(0u16.to_le_bytes());
    buf.extend(0u16.to_le_bytes());
    buf.extend(len.to_le_bytes());
    buf.extend(len.to_le_bytes());
    buf.extend(len.to_le_bytes());
    buf.extend(flags.map(u32::to_le_bytes).into_iter().flatten());
    buf.extend(&wide);
    buf.extend(&wide);
    buf
}

/// What a link's target decodes to, which `rooted` then decides: an NT path
/// is the Win32 path that names the same object, a relative symlink stays
/// relative.
#[test]
fn a_reparse_buffer_decodes_to_the_target_it_names() {
    let decoded =
        |tag, flags, substitute| host::decode(&reparse_buffer(tag, flags, substitute)).unwrap();
    let symlink = |substitute| decoded(IO_REPARSE_TAG_SYMLINK, Some(0), substitute);
    assert_eq!(symlink(r"\??\C:\x"), Path::new(r"C:\x"));
    assert_eq!(symlink(r"\??\UNC\srv\share\x"), Path::new(r"\\srv\share\x"));
    assert_eq!(
        decoded(
            IO_REPARSE_TAG_MOUNT_POINT,
            None,
            r"\??\Volume{12345678-1234-1234-1234-123456789abc}\x"
        ),
        Path::new(r"\\?\Volume{12345678-1234-1234-1234-123456789abc}\x")
    );
    assert_eq!(
        decoded(
            IO_REPARSE_TAG_SYMLINK,
            Some(SYMLINK_FLAG_RELATIVE),
            r"..\sibling\x"
        ),
        Path::new(r"..\sibling\x")
    );
    assert_eq!(symlink(""), Path::new(""));
}

/// A reparse tag that names no path — a cloud placeholder's — is no link: the
/// object is the file or directory it presents, and its buffer is no target.
#[test]
fn a_reparse_point_that_names_no_path_is_no_link() {
    const CLOUD: u32 = 0x9000_001A;
    let reparse = FILE_ATTRIBUTE_REPARSE_POINT;
    assert_eq!(host::kind_of(reparse, CLOUD), Kind::File);
    assert_eq!(
        host::kind_of(reparse | FILE_ATTRIBUTE_DIRECTORY, CLOUD),
        Kind::Dir
    );
    assert_eq!(
        host::kind_of(reparse, IO_REPARSE_TAG_SYMLINK),
        Kind::Symlink
    );
    assert_eq!(
        host::kind_of(
            reparse | FILE_ATTRIBUTE_DIRECTORY,
            IO_REPARSE_TAG_MOUNT_POINT
        ),
        Kind::Symlink
    );
    assert_eq!(host::kind_of(FILE_ATTRIBUTE_DIRECTORY, 0), Kind::Dir);
    let err = host::decode(&reparse_buffer(CLOUD, None, r"\??\C:\x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

/// A leaf renamed within its directory between its open and its check is
/// adopted at its new name, which is where it is; one moved to another
/// directory refuses the walk.
#[test]
fn a_component_renamed_is_adopted_and_one_moved_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("d")).unwrap();
    std::fs::create_dir(tmp.path().join("e")).unwrap();
    std::fs::write(tmp.path().join("d/old"), b"x").unwrap();
    let parent = entered(&tmp.path().join("d"));
    let child = host::step(&parent.node.directory, &name("old"), Sharing::Leaf).unwrap();
    let file = child.handle.as_ref().unwrap();
    let volume = child.step.id.volume;

    std::fs::rename(tmp.path().join("d/old"), tmp.path().join("d/new")).unwrap();
    let (stored, _) =
        host::stored_name(&parent.node.directory.info, &name("old"), file, volume).unwrap();
    assert_eq!(stored, name("new"));

    std::fs::rename(tmp.path().join("d/new"), tmp.path().join("e/new")).unwrap();
    let err = host::stored_name(&parent.node.directory.info, &name("new"), file, volume)
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(
        *crate::io::failure(&err).leaf,
        crate::fact::IoLeaf::Path(crate::fact::PathIoLeaf::EntryMoved(_))
    ));
}

/// The commit renames the staged sibling by its handle with the held
/// directory as `RootDirectory`, over a target the walk held and into a name
/// the walk found absent alike, though another has it open, as only
/// `FileRenameInformationEx` can; no sibling is left beside it.
#[test]
fn a_replace_lands_the_file_though_another_reads_the_old_one() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("f"), b"old").unwrap();
    let _reader = File::open(tmp.path().join("f")).unwrap();
    for (leaf, before) in [("f", "old"), ("g", "")] {
        let located = walked(&tmp.path().join(leaf));
        assert_eq!(located.stat().is_some(), !before.is_empty());
        let mut staged = located.stage(Visibility::Public).unwrap();
        staged.file().write_all(b"new").unwrap();
        staged.replace().unwrap();
        assert_eq!(read_all(&tmp.path().join(leaf)), "new");
    }
    let mut names: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["f", "g"]);
}

/// A rename uses both handles, not the source name or the directory's old
/// path, even when those names have moved and the old path is occupied again.
#[test]
fn a_rename_keeps_the_held_directory_and_source_after_they_are_renamed() {
    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("original");
    let moved = tmp.path().join("moved");
    std::fs::create_dir(&original).unwrap();
    let dir = attributes_of(&original);
    std::fs::rename(&original, &moved).unwrap();
    std::fs::create_dir(&original).unwrap();
    let target = "landed-\u{1f4c4}";
    std::fs::write(original.join(target), b"untouched").unwrap();

    let from = name("staged");
    let mut sibling = host::create_sibling(&dir, &from, Visibility::Public).unwrap();
    sibling.write_all(b"new").unwrap();
    std::fs::rename(moved.join("staged"), moved.join("renamed")).unwrap();
    host::rename_staged(&dir, &sibling, &from, &name(target), Rename::Replace).unwrap();

    assert_eq!(read_all(&moved.join(target)), "new");
    assert_eq!(read_all(&original.join(target)), "untouched");
    assert_eq!(names_in(&moved), [target]);
}

/// Windows holds nothing: a file removed and made again at its name is met by
/// the deny's position, and its id is not the old object's.
#[test]
fn a_recreated_file_meets_the_deny_by_position_under_another_id() {
    use crate::path::{Depth, MatchedBy, Subject};
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("secret");
    std::fs::write(&secret, "old").unwrap();
    let excluded = walk_excluded(&spelled(&secret)).unwrap();
    let old = named(&excluded).last_id();
    std::fs::remove_file(&secret).unwrap();
    std::fs::write(&secret, "new").unwrap();

    let met = walk_lenient(&spelled(&secret), LeafMode::Follow).unwrap();
    assert_ne!(met.last_id(), old);
    assert_eq!(
        excluded.matches(Subject::Access(&met), Depth::Within),
        Some(MatchedBy::Name)
    );
}

/// What the DACL of `path` holds: whether it is protected from inheritance,
/// and for each entry whether it allows, whether it names the process's owner,
/// the rights it grants, and its inheritance flags.
fn dacl_of(path: &Path) -> (bool, Vec<(bool, bool, u32, u32)>) {
    let file = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `file` is a live handle with `READ_CONTROL`, and `dacl` and `sd`
    // are the out-parameters the call fills.
    let rc = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut sd,
        )
    };
    assert_eq!(rc, ERROR_SUCCESS, "{path:?}");
    let (mut control, mut revision) = (0u16, 0u32);
    // SAFETY: `sd` is the descriptor `GetSecurityInfo` allocated.
    let ok = unsafe { GetSecurityDescriptorControl(sd, &raw mut control, &raw mut revision) };
    assert_ne!(ok, 0);
    let owner = host::owner_only::current_process_owner().unwrap();
    // SAFETY: `owner` holds a populated `TOKEN_USER` in a `u64` buffer.
    let owner_sid = unsafe { (*owner.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: a non-null `dacl` is part of the descriptor `sd`.
    let count = if dacl.is_null() {
        0
    } else {
        unsafe { (*dacl).AceCount }
    };
    let aces = (0..count)
        .map(|index| {
            let mut ace = std::ptr::null_mut();
            // SAFETY: the index is in range and `sd` outlives the entry.
            assert_ne!(unsafe { GetAce(dacl, u32::from(index), &raw mut ace) }, 0);
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: allow and deny ACEs share this prefix, and each ACE
            // is DWORD-aligned inside the ACL.
            unsafe {
                let sid = (&raw mut (*ace).SidStart).cast();
                (
                    (*ace).Header.AceType == 0,
                    EqualSid(sid, owner_sid) != 0,
                    (*ace).Mask,
                    u32::from((*ace).Header.AceFlags),
                )
            }
        })
        .collect();
    // SAFETY: `sd` came from `GetSecurityInfo`, which allocates through
    // `LocalAlloc`, and nothing reads it after this.
    unsafe { LocalFree(sd) };
    (control & SE_DACL_PROTECTED != 0, aces)
}

/// An inheritable user-temp ACL, with trusted full control and optional public rights.
fn set_temp_acl(path: &Path, public_rights: &str) {
    set_temp_acl_with_inheritance(path, public_rights, "OICI");
}

fn set_temp_acl_with_inheritance(path: &Path, public_rights: &str, inheritance: &str) {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    };
    use windows_sys::Win32::Security::{PROTECTED_DACL_SECURITY_INFORMATION, SetFileSecurityW};
    let user = host::owner_only::current_process_owner().unwrap();
    // SAFETY: `user` holds an aligned TOKEN_USER with its SID inline.
    let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = std::ptr::null_mut();
    // SAFETY: the SID is live; `text` receives a LocalAlloc string.
    assert_ne!(unsafe { ConvertSidToStringSidW(sid, &raw mut text) }, 0);
    let mut length = 0;
    // SAFETY: the API returns a NUL-terminated string.
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: the string contains `length` UTF-16 units before its terminator.
    let user_sid = String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) }).unwrap();
    // SAFETY: the conversion allocated this string, now copied.
    unsafe { LocalFree(text.cast()) };
    let sddl = format!(
        "D:P(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;{inheritance};{public_rights};;;WD)"
    );
    let wide: Vec<_> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the terminated input and output pointer outlive the call.
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        },
        0
    );
    let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: the path is terminated and the descriptor is live.
    let ok = unsafe {
        SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        )
    };
    // SAFETY: the conversion allocated this descriptor, now copied by Windows.
    unsafe { LocalFree(descriptor) };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
}

#[test]
fn a_scoped_directory_accepts_an_inherited_user_temp_acl() {
    let tmp = tempfile::tempdir().unwrap();
    set_temp_acl(tmp.path(), "GRGX");
    let parent = tmp.path().join("inherited/temp");
    std::fs::create_dir_all(&parent).unwrap();
    assert!(!dacl_of(&parent).0, "ordinary user temp inherits its ACL");
    let path = parent.join("workspace");
    let scoped = walked(&path).create_scoped_dir().unwrap();
    assert_eq!(
        dacl_of(&path),
        (
            true,
            vec![(
                true,
                true,
                FILE_ALL_ACCESS,
                OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
            )]
        )
    );
    drop(scoped);
    assert!(!path.exists());
}

#[test]
fn a_scoped_directory_rejects_a_safe_acl_below_an_attacker_controlled_ancestor() {
    for rights in ["WD", "WO"] {
        let tmp = tempfile::tempdir().unwrap();
        // Everyone can change only the ancestor, not the current parent ACL.
        set_temp_acl_with_inheritance(tmp.path(), rights, "");
        let parent = tmp.path().join("inherited/temp");
        std::fs::create_dir_all(&parent).unwrap();
        let (protected, aces) = dacl_of(&parent);
        assert!(!protected);
        assert_eq!(aces.len(), 3, "only trusted full-control ACEs inherit");
        let path = parent.join("workspace");
        let error = walked(&path).create_scoped_dir().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{rights}");
        assert!(!path.exists());
    }
}

#[test]
fn a_scoped_parent_requires_a_bounded_protected_inheritance_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    set_temp_acl(tmp.path(), "GRGX");
    let parent = tmp.path().join("inherited");
    std::fs::create_dir(&parent).unwrap();
    let inherited = attributes_of(&parent);
    let boundary = attributes_of(tmp.path());
    let error = host::validate_scoped_parents([&inherited]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    host::validate_scoped_parents([&inherited, &boundary]).unwrap();
    let error =
        host::validate_scoped_parents(std::iter::repeat_n(&inherited, 256).chain([&boundary]))
            .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_scoped_directory_rejects_parent_replacement_or_security_rights_for_everyone() {
    // Modify, delete-child, write-DACL, write-owner, generic-all.
    for rights in ["0x1301bf", "0x40", "WD", "WO", "GA"] {
        let tmp = tempfile::tempdir().unwrap();
        set_temp_acl(tmp.path(), rights);
        let path = tmp.path().join("workspace");
        let error = walked(&path).create_scoped_dir().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{rights}");
        assert!(!path.exists());
    }
}

#[test]
fn a_scoped_directory_rejects_a_public_substitute() {
    let tmp = tempfile::tempdir().unwrap();
    set_temp_acl(tmp.path(), "GRGX");
    let path = tmp.path().join("workspace");
    super::SCOPED_MKDIR.with(|hook| {
        let path = path.clone();
        *hook.borrow_mut() = Some(Box::new(move || {
            std::fs::remove_dir(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }));
    });
    let error = walked(&path).create_scoped_dir().err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(!path.exists());
}

/// `Secret` is a protected DACL naming the owner alone, over a leaf that
/// inherits whatever its directory hands down; `Public` and `Private` inherit.
#[test]
fn a_staged_write_is_owner_only_when_it_is_secret() {
    let tmp = tempfile::tempdir().unwrap();
    for (visibility, owner_only) in [
        (Visibility::Public, false),
        (Visibility::Private, false),
        (Visibility::Secret, true),
    ] {
        let at = tmp.path().join(format!("{visibility:?}"));
        std::fs::write(&at, b"old").unwrap();
        assert!(!dacl_of(&at).0, "the leaf inherits before it is replaced");
        let mut staged = walked(&at).stage(visibility).unwrap();
        staged.file().write_all(b"new").unwrap();
        staged.replace().unwrap();
        assert_eq!(read_all(&at), "new");
        let (protected, aces) = dacl_of(&at);
        assert_eq!(protected, owner_only, "{visibility:?}");
        if owner_only {
            assert_eq!(aces, [(true, true, FILE_ALL_ACCESS, 0)]);
        }
    }
}

/// A file made at an absent leaf is made as asked, with no instant under an
/// inherited ACL, and a taken name is refused, a link included.
#[test]
fn a_data_open_makes_an_absent_leaf_as_asked() {
    let tmp = tempfile::tempdir().unwrap();
    for (visibility, owner_only) in [
        (Visibility::Public, false),
        (Visibility::Private, false),
        (Visibility::Secret, true),
    ] {
        let at = tmp.path().join(format!("{visibility:?}"));
        let mut file = walked(&at).open_data(Access::Write, visibility).unwrap();
        file.write_all(b"made").unwrap();
        drop(file);
        assert_eq!(read_all(&at), "made");
        let (protected, aces) = dacl_of(&at);
        assert_eq!(protected, owner_only, "{visibility:?}");
        if owner_only {
            assert_eq!(aces, [(true, true, FILE_ALL_ACCESS, 0)]);
        }
    }

    let absent = walked(&tmp.path().join("raced"));
    std::fs::write(tmp.path().join("raced"), b"first").unwrap();
    let err = absent
        .open_data(Access::Write, Visibility::Secret)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(read_all(&tmp.path().join("raced")), "first");

    let appended = tmp.path().join("appended");
    let mut file = walked(&appended)
        .open_data(Access::Append, Visibility::Private)
        .unwrap();
    file.write_all(b"a").unwrap();
    file.write_all(b"b").unwrap();
    drop(file);
    assert_eq!(read_all(&appended), "ab");
}

#[test]
fn a_secret_directory_passes_its_owner_only_acl_to_descendants() {
    let tmp = tempfile::tempdir().unwrap();
    let inheritable = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    for visibility in [Visibility::Public, Visibility::Private, Visibility::Secret] {
        let at = tmp.path().join(format!("{visibility:?}"));
        drop(walked(&at).create_dir(visibility).unwrap());
        let (protected, aces) = dacl_of(&at);
        assert_eq!(
            protected,
            visibility == Visibility::Secret,
            "{visibility:?}"
        );
        if visibility != Visibility::Secret {
            continue;
        }
        assert_eq!(aces, [(true, true, FILE_ALL_ACCESS, inheritable)]);

        let child = at.join("child");
        std::fs::create_dir(&child).unwrap();
        assert_eq!(
            dacl_of(&child),
            (
                false,
                vec![(true, true, FILE_ALL_ACCESS, inheritable | INHERITED_ACE)]
            )
        );
        for file in [at.join("backup"), child.join("replacement")] {
            std::fs::write(&file, b"draft").unwrap();
            assert_eq!(
                dacl_of(&file),
                (false, vec![(true, true, FILE_ALL_ACCESS, INHERITED_ACE)])
            );
        }
    }
}

/// The making walk makes each absent name of the spelling and steps onto it,
/// and takes a present name as it is.
#[test]
fn the_making_walk_makes_each_absent_name() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("present")).unwrap();

    let made = walk_dir_made(&spelled(&tmp.path().join("present/a/b"))).unwrap();
    assert!(
        made.real().as_path().ends_with(Path::new("present/a/b")),
        "{}",
        made.real()
    );
    assert!(tmp.path().join("present/a/b").is_dir());
    let again = walk_dir_made(&spelled(&tmp.path().join("present/a/b"))).unwrap();
    assert_eq!(again.trace().last_id(), made.trace().last_id());

    std::fs::write(tmp.path().join("file"), b"").unwrap();
    let err = walk_dir_made(&spelled(&tmp.path().join("file/sub")))
        .map(|_| ())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotADirectory, "{err}");
}

/// A removal is by the handle the walk holds: a tree goes with everything in
/// it, a read-only file and a file someone else holds open included, since the
/// name goes at once.
#[test]
fn remove_takes_a_tree_by_handle() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    std::fs::create_dir_all(tree.join("sub/deeper")).unwrap();
    std::fs::write(tree.join("f"), b"").unwrap();
    std::fs::write(tree.join("sub/g"), b"").unwrap();
    std::fs::write(tree.join("sub/deeper/h"), b"").unwrap();
    let mut permissions = std::fs::metadata(tree.join("sub/g")).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(tree.join("sub/g"), permissions).unwrap();
    let open = std::fs::File::open(tree.join("f")).unwrap();
    std::fs::write(tmp.path().join("kept"), b"kept").unwrap();

    let err = walked(&tree).remove().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::DirectoryNotEmpty, "{err}");

    super::remove_tree(walked(&tree)).unwrap();
    assert!(!tree.exists());
    drop(open);
    assert_eq!(read_all(&tmp.path().join("kept")), "kept");

    std::fs::create_dir(tmp.path().join("empty")).unwrap();
    walked(&tmp.path().join("empty")).remove().unwrap();
    assert!(!tmp.path().join("empty").exists());

    std::fs::write(tmp.path().join("one"), b"").unwrap();
    walked(&tmp.path().join("one")).remove().unwrap();
    assert!(!tmp.path().join("one").exists());
    let err = walked(&tmp.path().join("absent")).remove().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}

/// A rename is by the handle the walk holds, in the directory it is in, over
/// whatever is at the new name, even a file someone else holds open.
#[test]
fn rename_replaces_by_handle() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |entry: &str| tmp.path().join(entry);
    std::fs::write(at("f"), b"new").unwrap();
    std::fs::write(at("g"), b"old").unwrap();
    let open = std::fs::File::open(at("g")).unwrap();

    walked(&at("f")).rename(&name("g")).unwrap();
    assert!(!at("f").exists());
    assert_eq!(read_all(&at("g")), "new");
    drop(open);

    walked(&at("g")).rename(&name("fresh")).unwrap();
    assert_eq!(read_all(&at("fresh")), "new");
    assert_eq!(names_in(tmp.path()), ["fresh"]);

    std::fs::create_dir(at("d")).unwrap();
    walked(&at("d")).rename(&name("e")).unwrap();
    assert!(at("e").is_dir() && !at("d").exists());

    let err = walked(&at("absent")).rename(&name("x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
}
