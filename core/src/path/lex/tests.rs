use super::command::WINDOWS_BATCH_EXTENSIONS;
use super::head::{HeadSpelling, Namespace, Parsed};
use super::*;
use crate::path::PathRules::{self, Posix as P, Windows as W};
use HeadKind::*;
use Namespace::{Device as NsDevice, Object, Verbatim};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

type Kind = for<'a> fn(&'a [u8]) -> HeadKind<'a>;

const DRIVE: Kind = |volume| Drive {
    letter: volume[volume.len() - 2],
    volume,
};
const UNC: Kind = |volume| Unc { volume };

/// Paths by what Windows rules read their head as.  The first `|` ends the
/// volume and the last the head; one without a `|` is head entire.
const WINDOWS_HEADS: &[(Kind, Option<Namespace>, &[&str])] = &[
    (|_| Relative, None, &["|x", "|./x", "|"]),
    (|_| Posix, None, &["/|x", "/|", "/|??/C:/x"]),
    (
        |_| Driveless,
        None,
        &[r"\|x", r"\|", r"\|?\x", r"\|?\UNC\srv"],
    ),
    (|_| Driveless, Some(Object), &[r"\|??\C:\x"]),
    (
        |volume| DriveRelative { letter: volume[0] },
        None,
        &["C:|x", "C:|"],
    ),
    (DRIVE, None, &[r"C:|\|x", r"C:|\|", "c:|/|x", "C:|/|?/x"]),
    (
        DRIVE,
        Some(Verbatim { exact: true }),
        &[r"\\?\C:|\x|", r"\\?\C:|\|"],
    ),
    (
        DRIVE,
        Some(Verbatim { exact: false }),
        &[
            r"\\?/C:|\|x",
            r"\/?\C:|\|x",
            r"\/?/C:|\|x",
            r"/\?\C:|\|x",
            r"/\?/C:|\|x",
            r"//?\C:|\|x",
            "//?/C:|/|x",
        ],
    ),
    (
        UNC,
        None,
        &[
            r"\\srv\sh",
            r"\\srv\sh|\|x",
            r"\\srv/sh",
            "//srv/sh",
            "//srv/sh|/|x",
            r"//srv\sh|\|x",
        ],
    ),
    (
        UNC,
        Some(Verbatim { exact: true }),
        &[r"\\?\UNC\srv\sh", r"\\?\UNC\srv\sh|\x|", r"\\?\unc\srv\sh"],
    ),
    (
        UNC,
        Some(Verbatim { exact: false }),
        &[
            r"\\?/UNC\srv\sh|\|x",
            r"\/?\UNC\srv\sh|\|x",
            r"\/?/UNC\srv\sh|\|x",
            r"/\?\UNC\srv\sh|\|x",
            r"/\?/unc\srv/sh",
            r"//?\UNC\srv\sh|\|x",
            "//?/UNC/srv/sh",
        ],
    ),
    (
        |_| Device,
        Some(NsDevice { exact: true }),
        &[r"\\.\C:\x", r"\\.\pipe\x", r"\\.\nul"],
    ),
    (
        |_| Device,
        Some(NsDevice { exact: false }),
        &[
            r"\\./nul",
            r"\/.\nul",
            r"\/./nul",
            r"/\.\pipe\x",
            r"/\./nul",
            r"//.\nul",
            "//./pipe/x",
        ],
    ),
    (
        |_| Malformed,
        None,
        &[
            r"\\",
            "//",
            r"/\",
            r"\/",
            r"\\?",
            "///x",
            r"/\x",
            r"\\srv",
            r"\\srv\",
            "//srv",
            "//srv/",
            r"\\\srv\sh",
            "///srv/sh",
            r"/\srv\sh",
            r"\/srv/sh",
            r"\\..\sh",
            r"\\srv\.",
            r"\\srv\..\x",
            "//x/../y",
        ],
    ),
    (
        |_| Malformed,
        Some(Verbatim { exact: true }),
        &[
            r"\\?\",
            r"\\?\x",
            r"\\?\C:",
            r"\\?\?\x",
            r"\\?\UNC\",
            r"\\?\UNC\srv",
            r"\\?\UNC\srv\",
            r"\\?\UNC\?\sh",
            r"\\?\UNC\.\sh",
            r"\\?\UNC\..\sh",
            r"\\?\UNC\srv\..",
        ],
    ),
    (
        |_| Malformed,
        Some(Verbatim { exact: false }),
        &[
            r"\\?/x",
            r"\/?\x",
            r"\/?/x",
            r"/\?\x",
            r"/\?/x",
            r"//?\x",
            "//?/x",
            "//?/UNC/",
            "//?/UNC/srv",
        ],
    ),
];

#[test]
fn a_head_is_read_by_the_given_rules() {
    for &(kind, namespace, marked) in WINDOWS_HEADS {
        for marked in marked {
            let path = marked.replace('|', "");
            let raw = path.as_bytes();
            let volume = &raw[..marked.find('|').unwrap_or(raw.len())];
            let marks = marked.len() - raw.len();
            let kind = kind(volume);
            let opens_with_slash = path.starts_with('/');
            assert_eq!(
                parse_bytes(raw, W),
                Parsed {
                    raw,
                    rules: W,
                    kind,
                    spelling: HeadSpelling {
                        namespace,
                        mixed_opening: path.starts_with(r"/\") || path.starts_with(r"\/"),
                        opens_with_slash,
                    },
                    head_len: marked.rfind('|').map_or(raw.len(), |end| end + 1 - marks),
                },
                "{marked:?} under Windows rules"
            );
            assert_eq!(
                parse_bytes(raw, P),
                Parsed {
                    raw,
                    rules: P,
                    kind: if opens_with_slash { Posix } else { Relative },
                    spelling: HeadSpelling {
                        namespace: None,
                        mixed_opening: false,
                        opens_with_slash,
                    },
                    head_len: usize::from(opens_with_slash),
                },
                "{marked:?} under POSIX rules"
            );
        }
    }
}

/// Windows roots whatever opens with two separators, well formed or not, and
/// a drive root.
#[test]
fn absoluteness_is_read_under_either_rules() {
    for (raw, posix, windows) in [
        ("/x", true, false),
        ("//", true, true),
        ("//?/C:/x", true, true),
        (r"/\srv\sh", true, true),
        (r"\\srv", false, true),
        (r"\\srv\sh\x", false, true),
        (r"\\.\pipe\x", false, true),
        ("c:/x", false, true),
        (r"\x", false, false),
        ("C:x", false, false),
        ("x", false, false),
        ("", false, false),
    ] {
        assert_eq!(absolute_under(raw, P), posix, "{raw} posix");
        assert_eq!(absolute_under(raw, W), windows, "{raw} windows");
    }
}

#[test]
fn volume_guid_paths_open_with_a_literal_head() {
    for (raw, guid) in [
        (r"\\?\Volume{1234}\", true),
        (r"\??\volume{1234}\", true),
        (r"\\.\Volume{1234}\x", true),
        (r"\\?\D:\x", false),
        (r"\\?\VolumeX", false),
        (r"D:\Volume{1}", false),
        ("//?/Volume{1}/", false),
    ] {
        assert_eq!(is_volume_guid(Path::new(raw)), guid, "{raw}");
    }
}

#[test]
fn a_descendant_is_entry_names_alone() {
    let names = |rel: &str| {
        descendant(rel).ok().map(|names| {
            (names.iter())
                .map(|n| super::super::shown(n.as_os_str()))
                .collect::<Vec<_>>()
                .join("|")
        })
    };
    let host = |posix: &str, windows: Option<&str>| {
        if cfg!(windows) {
            windows.map(str::to_owned)
        } else {
            Some(posix.to_owned())
        }
    };
    assert_eq!(names("a/b.txt").as_deref(), Some("a|b.txt"));
    for refused in ["", "/a", "a/", "a//b", "./a", "../a", "a/../b", "."] {
        assert_eq!(names(refused), None, "{refused:?}");
    }
    assert_eq!(names(r"a\b"), host(r"a\b", Some("a|b")));
    for raw in ["C:", "a.txt:s", r"\a", r"a\..\b", r"a\\b", r"a\"] {
        assert_eq!(names(raw), host(raw, None), "{raw}");
    }
}

#[test]
fn a_stripped_suffix_inverts_the_appended_one() {
    for (base, ext) in [("ledger.json", "tmp"), ("a", "tar.gz")] {
        let appended = with_appended_suffix(Path::new(base), ext);
        let stripped = strip_appended_suffix(&appended, ext);
        assert_eq!(stripped, Some(PathBuf::from(base)));
    }
    assert_eq!(strip_appended_suffix(Path::new("x.lock"), "tmp"), None);
    assert_eq!(strip_appended_suffix(Path::new(".lock"), "lock"), None);
}

/// Under Windows rules a drive anywhere and a doubled-separator head
/// re-root, and are refused; one separator roots nothing.
#[test]
fn a_subpath_joins_beneath_the_base_or_is_refused() {
    for (sub, posix, windows) in [
        ("", "b", Some("b")),
        ("/x", "b/x", Some(r"b\x")),
        ("x//y/", "b/x/y", Some(r"b\x\y")),
        ("../x", "b/../x", Some(r"b\..\x")),
        ("./x", "b/./x", Some(r"b\.\x")),
        (r"\x", r"b/\x", Some(r"b\x")),
        (r"\?\UNC\srv", r"b/\?\UNC\srv", Some(r"b\?\UNC\srv")),
        (r"C:\x", r"b/C:\x", None),
        ("C:/x", "b/C:/x", None),
        ("C:x", "b/C:x", None),
        ("C:", "b/C:", None),
        (r"a\C:\x", r"b/a\C:\x", None),
        ("a/c:", "b/a/c:", None),
        (r"?\C:\x", r"b/?\C:\x", None),
        (r"\\?\C:\x", r"b/\\?\C:\x", None),
        ("//?/C:/x", "b/?/C:/x", None),
        (r"\\srv\sh\x", r"b/\\srv\sh\x", None),
        ("//srv/sh/x", "b/srv/sh/x", None),
        ("//?/UNC/srv/sh", "b/?/UNC/srv/sh", None),
        (r"\\.\pipe\x", r"b/\\.\pipe\x", None),
        ("//x", "b/x", None),
        (r"\\", r"b/\\", None),
        (r"\/srv/sh", r"b/\/srv/sh", None),
        (r"/\x", r"b/\x", None),
    ] {
        assert_eq!(join_under("b", sub, P).as_deref(), Ok(posix), "{sub:?}");
        let joined = join_under("b", sub, W);
        assert_eq!(joined.as_deref(), windows.ok_or(&Rerooting), "{sub:?}");
    }
}

/// The base is kept as spelled, and joined by the given rules on every host.
#[test]
fn a_join_adds_one_separator_after_a_base_that_lacks_one() {
    for (base, posix, windows) in [
        ("", "x", "x"),
        ("/", "/x", "/x"),
        ("b/", "b/x", "b/x"),
        (r"b\", r"b\/x", r"b\x"),
        ("C:", "C:/x", "C:x"),
    ] {
        assert_eq!(join_under(base, "x", P).as_deref(), Ok(posix), "{base:?}");
        assert_eq!(join_under(base, "x", W).as_deref(), Ok(windows), "{base:?}");
    }
}

#[test]
fn a_posix_fold_keeps_the_guests_separator() {
    for (raw, want) in [
        ("/work/./drafts/../letters", "/work/letters"),
        ("/work/", "/work"),
        ("/", "/"),
        ("//x", "/x"),
        ("/a/../../x", "/x"),
        ("../x", "../x"),
        ("a/../../x", "../x"),
        (r"a\..\x", r"a\..\x"),
    ] {
        assert_eq!(fold_dots_under(raw, P), want, "{raw}");
    }
}

/// Under Windows rules the names past the head join with `\`, and so
/// does a drive, share or driveless head; a Posix or slash-spelled
/// verbatim head is kept as written, and a malformed or mixed one, or an
/// exact `\\?\` verbatim path, kept whole.
#[test]
fn a_windows_fold_respells_a_head_only_where_that_keeps_it() {
    for (raw, want) in [
        (r"C:\a\..\b", r"C:\b"),
        ("C:/a/./b/", r"C:\a\b"),
        ("C:/", r"C:\"),
        (r"C:\..", r"C:\"),
        (r"C:a\..\..\b", r"C:..\b"),
        (r"\\srv\sh\..\x", r"\\srv\sh\x"),
        ("//srv/sh/a/../x", r"\\srv\sh\x"),
        (r"\\srv/sh", r"\\srv\sh"),
        (r"\\?\C:\a\..", r"\\?\C:\a\.."),
        (r"\\?\C:\a/b", r"\\?\C:\a/b"),
        ("//?/C:/a/../b/.", r"//?/C:/b"),
        ("//?/C:/a/b", r"//?/C:/a\b"),
        (r"\/?\C:\a/..\b", r"\/?\C:\b"),
        ("//?/UNC/srv/sh/a", r"//?/UNC/srv/sh/a"),
        (r"\\?\UNC\srv\sh\a\..\..", r"\\?\UNC\srv\sh\a\..\.."),
        ("/a/../x", "/x"),
        ("/a/b", r"/a\b"),
        (r"\a\..\x", r"\x"),
        ("//x/../y", "//x/../y"),
        (r"\\\srv\sh\..\x", r"\\\srv\sh\..\x"),
        (r"/\x\..\y", r"/\x\..\y"),
        (r"\\.\pipe\a\..\b", r"\\.\pipe\a\..\b"),
        (r"a\..\C:\x", r".\C:\x"),
        (r".\C:\x", r".\C:\x"),
    ] {
        assert_eq!(fold_dots_under(raw, W), want, "{raw}");
    }
}

/// Onto an exact verbatim drive or share a suffix is read as Win32 reads
/// it: either separator splits, `.` and empty names drop, and `..` takes a
/// name, the base's own included, but never the volume.  The base's names
/// are its kernel's, `/` a byte of one.  Every other base is read as written
/// by its own kernel, so the caller's concatenation stands.
#[test]
fn a_suffix_folds_onto_an_exact_verbatim_base_alone() {
    for (rules, base, suffix, want) in [
        (W, r"\\?\C:\d", r".\x", Some(r"\\?\C:\d\x")),
        (W, r"\\?\C:\d", "a/b", Some(r"\\?\C:\d\a\b")),
        (W, r"\\?\C:\d", r"..\x", Some(r"\\?\C:\x")),
        (W, r"\\?\C:\d", "..", Some(r"\\?\C:\")),
        (W, r"\\?\C:\", r"..\..\x", Some(r"\\?\C:\x")),
        (W, r"\\?\C:\d\e", r"a\..\..\x", Some(r"\\?\C:\d\x")),
        (W, r"\\?\C:\a/b", r"..\x", Some(r"\\?\C:\x")),
        (W, r"\\?\C:\d\", "/x", Some(r"\\?\C:\d\x")),
        (W, r"\\?\C:\d", r"x\", Some(r"\\?\C:\d\x\")),
        (W, r"\\?\C:\d", r"x\.", Some(r"\\?\C:\d\x")),
        (W, r"\\?\C:\d", "", Some(r"\\?\C:\d")),
        (
            W,
            r"\\?\UNC\srv\sh\d",
            r"..\..\x",
            Some(r"\\?\UNC\srv\sh\x"),
        ),
        (W, r"\\?\UNC\srv\sh", "..", Some(r"\\?\UNC\srv\sh\")),
        (W, r"C:\d", r"..\x", None),
        (W, r"\\srv\sh\d", r"..\x", None),
        (W, "//?/C:/d", r"..\x", None),
        (W, r"\\.\pipe\d", r"..\x", None),
        (W, r"\\?\C:", r"..\x", None),
        (W, r"\\?\Volume{0}\d", r"..\x", None),
        (P, "/d", r"..\x", None),
        (P, r"\\?\C:\d", r"..\x", None),
    ] {
        let joined = verbatim_joined(base.as_bytes(), suffix.as_bytes(), rules);
        assert_eq!(
            joined.as_deref(),
            want.map(str::as_bytes),
            "{base} + {suffix} under {rules:?}"
        );
    }
}

/// Folding `path` keeps its head, up to the separators' spelling, and is
/// idempotent.  `\??\` alone may lose its namespace, to a `..` that climbs it.
fn assert_fold_law(path: &str, rules: PathRules) {
    let folded = fold_dots_under(path, rules);
    let case = format!("{path:?} -> {folded:?} under {rules:?}");
    assert_eq!(fold_dots_under(&folded, rules), folded, "{case}");

    let before = parse_bytes(path.as_bytes(), rules);
    let after = parse_bytes(folded.as_bytes(), rules);
    if before.spelling.namespace != Some(Object) || folded.starts_with(r"\??\") {
        assert_eq!(
            after.spelling.namespace, before.spelling.namespace,
            "{case}"
        );
    }
    if rules == W && before.respell_head() {
        let respelled = path.replace('/', r"\");
        assert_eq!(
            after.kind,
            parse_bytes(respelled.as_bytes(), W).kind,
            "{case}"
        );
        assert!(!folded.contains('/'), "{case}");
    } else {
        assert_eq!(after.kind, before.kind, "{case}");
    }
    if !before.respell_head() {
        let (head, tail) = path.split_at(before.head_len);
        assert!(folded.starts_with(head), "{case}");
        assert!(!tail.is_empty() || folded == path, "{case}");
    }
}

#[test]
fn a_fold_keeps_the_root_under_either_rules() {
    let names = ["a", ".", "..", "", "C:"];
    let heads = WINDOWS_HEADS.iter().flat_map(|(.., marked)| *marked);
    for head in heads.map(|marked| marked.replace('|', "")) {
        for rules in [P, W] {
            assert_fold_law(&head, rules);
            for sep in ["/", r"\"] {
                for (a, b) in names.iter().flat_map(|a| names.map(|b| (a, b))) {
                    assert_fold_law(&[&*head, *a, b].join(sep), rules);
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn fold_dots_keeps_a_name_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let raw = Path::new(OsStr::from_bytes(b"/a/\xff/./b/../c"));
    let want = Path::new(OsStr::from_bytes(b"/a/\xff/c"));
    assert_eq!(fold_dots(raw), want);
}

/// `std::path` finds no prefix in a doubled-separator head that is no
/// share or namespace, and would read it as on the current drive.
#[test]
fn an_unparsed_head_is_one_std_reads_on_the_current_drive() {
    for raw in [r"\\x", "//", r"\\\srv\sh", r"/\x"] {
        assert_eq!(is_unparsed_head(Path::new(raw)), cfg!(windows), "{raw}");
    }
    for raw in [r"C:\x", r"\\srv\sh\x", "//?/C:/x", r"\\.\pipe\x", "/x", "x"] {
        assert!(!is_unparsed_head(Path::new(raw)), "{raw}");
    }
}

#[cfg(unix)]
#[test]
fn relative_key_is_the_slash_joined_names_beneath_the_root() {
    use crate::path::LexicalPath;
    use std::os::unix::ffi::OsStrExt;
    let at = |p: &[u8]| LexicalPath::absolute(Path::new(OsStr::from_bytes(p))).unwrap();
    for (shown, want) in [
        (&b"/r/a/b"[..], Some("a/b")),
        (b"/r", Some("")),
        (b"/x/a", None),
        (b"/rr/a", None),
        (b"/r/a/../b", None),
        (b"/r/\xff", None),
    ] {
        let key = relative_key(&at(shown), &at(b"/r"));
        assert_eq!(key.as_deref(), want, "{}", shown.escape_ascii());
    }
}

/// Win32 trims trailing dots and blanks before it runs a name, so a batch
/// image spelled with them reaches `cmd.exe` all the same.
#[test]
fn a_batch_image_is_named_by_its_extension_as_win32_trims_it() {
    for name in ["run.bat", r"C:\x\RUN.CMD", ".bat", "run.bat ", "run.CMD. ."] {
        assert!(is_batch_image(OsStr::new(name)), "{name:?}");
    }
    for name in ["run.exe", "bat", "run.bat.exe", "run.batch", "bat."] {
        assert!(!is_batch_image(OsStr::new(name)), "{name:?}");
    }
    for ext in WINDOWS_BATCH_EXTENSIONS {
        assert!(WINDOWS_EXEC_EXTENSIONS.contains(ext), "{ext}");
    }
}

#[test]
fn a_key_is_within_itself_and_its_descendants_only() {
    for (key, within) in [
        ("scans", true),
        ("scans/2026/a.jpg", true),
        ("scans2/photo.jpg", false),
        ("scan", false),
    ] {
        assert_eq!(key_within(key, "scans"), within, "{key}");
    }
}
