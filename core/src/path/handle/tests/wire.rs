//! The wire form of traces and their parts: read back checked, never reopened.

use super::super::super::exclusion::{Excluded, ExclusionEvidence};
use super::super::super::names::{EntryName, RootName};
use super::super::super::trace::{Kind, ObjectId, RealPath, Step, Trace};
use crate::data::FOValue;
use crate::data::datum::{Datum, record_map, tag};
use crate::fact::{
    Count, CountRule, DecodeCause, EntryNameFailure, LexicalPathFailure, OsStringPlatform,
    Projection,
};
use std::ffi::{OsStr, OsString};

fn id() -> ObjectId {
    #[cfg(unix)]
    {
        ObjectId { dev: 1, ino: 2 }
    }
    #[cfg(windows)]
    {
        ObjectId {
            volume: 1,
            id: u128::MAX,
        }
    }
}

fn trace_of(name: &OsStr) -> Trace {
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    Trace::new(
        RootName::parse(root.as_ref()).unwrap(),
        id(),
        vec![Step {
            name: EntryName::parse(name).unwrap(),
            id: id(),
            kind: Kind::File,
        }],
        Vec::new(),
        Vec::new(),
    )
}

fn trace() -> Trace {
    trace_of("leaf".as_ref())
}

fn os(raw: &str) -> FOValue {
    OsString::from(raw).encode()
}

/// A trace's wire form, each field as given.
fn wire(root: FOValue, steps: FOValue, tail: FOValue) -> FOValue {
    record_map(vec![
        ("root".into(), root),
        ("root_id".into(), id().encode()),
        ("steps".into(), steps),
        ("tail".into(), tail),
        ("passed".into(), Vec::<RealPath>::new().encode()),
    ])
}

fn round_trip(trace: &Trace) {
    let bytes = trace.clone().encode();
    assert_eq!(Trace::decode(&bytes).unwrap(), *trace);
    let evidence = ExclusionEvidence::decode(&bytes).unwrap();
    assert_eq!(evidence.trace(), trace);
    #[cfg(unix)]
    assert!(
        evidence.handle_for_test().is_none(),
        "decoding must not acquire authority"
    );
}

#[test]
fn trace_and_hold_round_trip_without_reopening() {
    round_trip(&trace());
}

#[cfg(unix)]
#[test]
fn trace_preserves_non_unicode_os_bytes() {
    use std::os::unix::ffi::OsStrExt;
    round_trip(&trace_of(OsStr::from_bytes(b"leaf\xff")));
}

#[cfg(windows)]
#[test]
fn trace_preserves_unpaired_utf16_and_full_width_identity() {
    use std::os::windows::ffi::OsStringExt;
    round_trip(&trace_of(&OsString::from_wide(&[0xD800, 0x0061])));
}

#[test]
fn an_os_string_of_the_other_platform_is_refused() {
    let (label, found, expected) = if cfg!(unix) {
        ("windows", OsStringPlatform::Windows, OsStringPlatform::Unix)
    } else {
        ("unix", OsStringPlatform::Unix, OsStringPlatform::Windows)
    };
    let payload = if cfg!(unix) {
        Vec::<u16>::new().encode()
    } else {
        FOValue::Bytes { value: Vec::new() }
    };
    let why = OsString::decode(&tag(label, Some(payload))).unwrap_err();
    assert_eq!(
        *why.cause,
        DecodeCause::OsStringPlatform { expected, found }
    );
}

#[test]
fn an_identity_is_its_fixed_width_fields_and_nothing_else() {
    assert_eq!(ObjectId::decode(&id().encode()), Ok(id()));
    let FOValue::Bytes { value } = id().encode() else {
        panic!("an identity is bytes")
    };
    let short = FOValue::Bytes {
        value: value[1..].to_vec(),
    };
    assert!(matches!(
        *ObjectId::decode(&short).unwrap_err().cause,
        DecodeCause::Length {
            expected: CountRule::Exactly(_),
            got,
        } if got == Count::from(value.len() - 1)
    ));
}

/// Why `wire` spells no `T`.
fn refused<T: Datum + std::fmt::Debug>(wire: &FOValue) -> LexicalPathFailure {
    match *T::decode(wire).unwrap_err().cause {
        DecodeCause::Path { cause, .. } => cause,
        other => panic!("not a path refusal: {other:?}"),
    }
}

#[test]
fn an_entry_name_is_one_normal_component() {
    for (text, rule) in [
        ("", EntryNameFailure::Empty),
        (".", EntryNameFailure::Dots),
        ("..", EntryNameFailure::Dots),
        ("a/b", EntryNameFailure::Separator),
        ("a/", EntryNameFailure::Separator),
        #[cfg(windows)]
        ("a:b", EntryNameFailure::Stream),
    ] {
        let cause = refused::<EntryName>(&os(text));
        assert_eq!(cause, LexicalPathFailure::EntryName(rule), "{text:?}");
    }
    #[cfg(unix)]
    for text in [".hidden", "..a", "a b", r"a\b", "a:b"] {
        let name = EntryName::parse(OsStr::new(text)).unwrap();
        assert_eq!(EntryName::decode(&name.clone().encode()), Ok(name));
    }
}

#[test]
fn a_refused_name_retains_its_logical_field_path() {
    let original = trace();
    let step = record_map(vec![
        ("name".into(), os("a/b")),
        ("id".into(), id().encode()),
        ("kind".into(), Kind::File.encode()),
    ]);
    let steps = FOValue::List {
        items: vec![step].into(),
    };
    let wire = wire(
        original.root.encode(),
        steps,
        Vec::<EntryName>::new().encode(),
    );
    assert_eq!(
        Trace::decode(&wire).unwrap_err().path,
        [
            Projection::Field("steps".into()),
            Projection::Index(0_usize.into()),
            Projection::Field("name".into())
        ]
    );
}

#[test]
fn a_root_is_a_root_alone_and_a_position_canonical_beneath_one() {
    let original = trace();
    let root = original.root.0.to_str().unwrap();
    assert!(RootName::decode(&os(root)).is_ok());
    assert!(RealPath::decode(&os(root)).is_ok());
    let more = original.real.clone().encode();
    assert_eq!(refused::<RootName>(&more), LexicalPathFailure::MoreThanRoot);
    for relative in ["", "x", "a/b", "."] {
        let relative = os(relative);
        assert_eq!(refused::<RootName>(&relative), LexicalPathFailure::Relative);
        assert_eq!(refused::<RealPath>(&relative), LexicalPathFailure::Relative);
    }
    for (beneath, rule) in [
        ("../leaf", LexicalPathFailure::ParentInPosition),
        ("..", LexicalPathFailure::ParentInPosition),
        ("leaf//child", LexicalPathFailure::NonCanonicalPosition),
        ("leaf/./child", LexicalPathFailure::NonCanonicalPosition),
        ("leaf/", LexicalPathFailure::NonCanonicalPosition),
    ] {
        let position = os(&format!("{root}{beneath}"));
        assert_eq!(refused::<RealPath>(&position), rule, "{beneath}");
    }
    #[cfg(windows)]
    assert_eq!(
        refused::<RootName>(&os(r"\\server")),
        LexicalPathFailure::MalformedRoot
    );
}

/// Neither a step nor a tail comes after a file.
#[test]
fn a_trace_goes_on_only_past_directories() {
    let original = trace();
    let [file] = &original.steps[..] else {
        panic!("a one-step trace")
    };
    let dir = Step {
        kind: Kind::Dir,
        ..file.clone()
    };
    let more = || vec![file.name.clone()];
    for (steps, tail, whole) in [
        (vec![dir.clone(), file.clone()], vec![], true),
        (vec![dir.clone()], more(), true),
        (vec![file.clone(), dir], vec![], false),
        (vec![file.clone()], more(), false),
    ] {
        let wire = wire(
            original.root.clone().encode(),
            steps.encode(),
            tail.encode(),
        );
        let cause = Trace::decode(&wire).err().map(|why| *why.cause);
        assert_eq!(cause, (!whole).then_some(DecodeCause::NonDirectorySpine));
    }
}

#[test]
fn a_trace_record_has_exactly_its_keys() {
    let widened = record_map(vec![("ignored".into(), FOValue::Unit)]);
    assert!(matches!(
        *Trace::decode(&widened).unwrap_err().cause,
        DecodeCause::UnknownField { .. }
    ));
}

#[test]
fn excluded_validates_both_unheld_traces() {
    let trace = trace();
    let excluded = Excluded::new(
        ExclusionEvidence::unheld(trace.clone()),
        Some(ExclusionEvidence::unheld(trace)),
    );
    let wire = excluded.clone().encode();
    let decoded = Excluded::decode(&wire).unwrap();
    assert_eq!(decoded, excluded);
    assert_eq!(decoded.evidence().count(), 2);
    #[cfg(unix)]
    assert!(
        decoded
            .evidence()
            .all(|evidence| evidence.handle_for_test().is_none())
    );
}
