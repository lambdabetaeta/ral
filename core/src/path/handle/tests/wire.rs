//! The wire form of traces and their parts: read back checked, never reopened.

use super::super::super::exclusion::{Excluded, ExclusionEvidence};
use super::super::super::names::{EntryName, RootName};
use super::super::super::trace::{Kind, ObjectId, RealPath, Step, Trace};
use crate::data::FOValue;
use crate::data::datum::{Datum, record_map, tag};
use crate::fact::{
    Count, CountRule, DecodeCause, EntryNameFailure, LexicalPathFailure, OsStringPlatform,
    Projection, TraceDecodeFailure,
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

#[test]
fn entry_name_validation_retains_rule_and_logical_field_path() {
    for (text, expected) in [
        ("", EntryNameFailure::Empty),
        (".", EntryNameFailure::Dots),
        ("..", EntryNameFailure::Dots),
        ("a/b", EntryNameFailure::Separator),
    ] {
        let original = trace();
        let step = record_map(vec![
            ("name".into(), os(text)),
            ("id".into(), id().encode()),
            ("kind".into(), Kind::File.encode()),
        ]);
        let wire = wire(
            original.root.encode(),
            FOValue::List {
                items: vec![step].into(),
            },
            Vec::<EntryName>::new().encode(),
        );
        let error = Trace::decode(&wire).unwrap_err();
        assert_eq!(
            error.path,
            vec![
                Projection::Field("steps".into()),
                Projection::Index(0_usize.into()),
                Projection::Field("name".into())
            ]
        );
        assert!(
            matches!(*error.cause, DecodeCause::Path { cause: LexicalPathFailure::EntryName(cause), .. } if cause == expected)
        );
    }
    #[cfg(windows)]
    assert!(matches!(
        *EntryName::decode(&os("a:b")).unwrap_err().cause,
        DecodeCause::Path {
            cause: LexicalPathFailure::EntryName(EntryNameFailure::Stream),
            ..
        }
    ));
}

#[test]
fn root_and_position_checks_are_pure_lexical_causes() {
    let original = trace();
    let root = original.root.0.as_os_str();
    let root_cause = |wire: &FOValue| RootName::decode(wire).err().map(|why| *why.cause);
    let real_cause = |wire: &FOValue| RealPath::decode(wire).err().map(|why| *why.cause);
    let lexical = |cause: Option<DecodeCause>| match cause {
        Some(DecodeCause::Path { cause, .. }) => cause,
        other => panic!("not a path refusal: {other:?}"),
    };
    assert_eq!(
        lexical(root_cause(&os("relative"))),
        LexicalPathFailure::Relative
    );
    assert_eq!(
        lexical(root_cause(&original.real.clone().encode())),
        LexicalPathFailure::MoreThanRoot
    );
    let mut parent = root.to_os_string();
    parent.push("../leaf");
    assert_eq!(
        lexical(real_cause(&parent.encode())),
        LexicalPathFailure::ParentInPosition
    );
    let mut doubled = root.to_os_string();
    doubled.push("leaf//child");
    assert_eq!(
        lexical(real_cause(&doubled.encode())),
        LexicalPathFailure::NonCanonicalPosition
    );
    #[cfg(windows)]
    assert_eq!(
        lexical(root_cause(&os(r"\\server"))),
        LexicalPathFailure::MalformedRoot
    );
}

#[test]
fn a_tail_past_a_file_is_refused() {
    let original = trace();
    let child = EntryName::parse("child".as_ref()).unwrap();
    let past_a_file = wire(
        original.root.encode(),
        original.steps.encode(),
        vec![child].encode(),
    );
    assert!(matches!(
        *Trace::decode(&past_a_file).unwrap_err().cause,
        DecodeCause::Trace(TraceDecodeFailure::NonDirectorySpine)
    ));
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
