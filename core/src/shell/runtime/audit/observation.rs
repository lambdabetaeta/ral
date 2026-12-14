//! The constructors of an [`Observation`]: stamping a fact with a clock.  The
//! records themselves are `fact::observation`'s.

use super::epoch_us;
use crate::fact::{Observation, Observed};
use crate::source::CallSite;

impl Observation {
    /// An instantaneous observation: the observation is stamped now, and its window
    /// has no width.
    pub fn instant(site: CallSite, principal: Option<String>, what: Observed) -> Self {
        let now = epoch_us();
        Self::spanning(site, now, now, principal, what)
    }

    /// An observation with a body behind it: the caller stamped `start` before the
    /// body ran and `end` after it settled.
    pub(crate) fn spanning(
        site: CallSite,
        start: i64,
        end: i64,
        principal: Option<String>,
        what: Observed,
    ) -> Self {
        Self {
            site,
            start,
            end,
            principal,
            what,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::{Datum, tag, untag};
    use crate::data::{Bytes, FOValue};
    use crate::fact::{Act, Check, Decision, Grep, Read, Resource, Worker, Write, WriteOutcome};
    use crate::fact::{
        AuditIo, Command, CommandOrigin, DecodeCause, DecodeFailure, Expected, Found, ShapeFailure,
        ValueShape,
    };
    use crate::io::Retained;
    use crate::ir::WriteMode;
    use crate::ir::{ValClos, View};
    use crate::shell::runtime::WorkerId;
    use std::collections::BTreeMap;

    fn site() -> CallSite {
        CallSite {
            script: "run.ral".into(),
            line: 12,
            col: 3,
        }
    }

    fn round_trips(what: Observed) {
        let obs = Observation::spanning(site(), 100, 250, Some("alex".into()), what);
        assert_eq!(Observation::decode(&obs.clone().encode()), Ok(obs));
    }

    fn whole(bytes: &[u8]) -> Retained {
        Retained {
            bytes: bytes.to_vec(),
            total: bytes.len() as u64,
        }
    }

    fn command(origin: CommandOrigin, io: AuditIo, error: Option<&str>) -> Observed {
        let argv = ["git", "status"].map(String::from);
        let [shown, arg] = argv;
        Observed::Command(Command::new(
            &shown,
            [arg],
            128,
            origin,
            io,
            error.map(Into::into),
        ))
    }

    fn every_kind() -> Vec<Observed> {
        vec![
            command(
                CommandOrigin::External,
                AuditIo {
                    stdout: whole(b"out"),
                    stderr: whole(b"err"),
                },
                Some("spawn failed"),
            ),
            command(CommandOrigin::Detached, AuditIo::default(), None),
            Observed::Write(Write {
                path: "out.txt".into(),
                mode: WriteMode::Append,
                outcome: WriteOutcome::Committed,
                new_bytes: Some(b"new".as_slice().into()),
                old_bytes: Some(b"old".as_slice().into()),
            }),
            Observed::Write(Write {
                path: "out.txt".into(),
                mode: WriteMode::Stream,
                outcome: WriteOutcome::Aborted,
                new_bytes: None,
                old_bytes: None,
            }),
            Observed::Read(Read {
                path: "in.txt".into(),
            }),
            Observed::Grep(Grep {
                scope: "src/".into(),
                pattern: "TODO".into(),
            }),
            Observed::Check(Check::new(
                Resource::Fs,
                BTreeMap::from([
                    ("op".to_string(), "write".to_string()),
                    ("path".to_string(), "/etc/passwd".to_string()),
                ]),
            )),
            Observed::Check(Check::new(
                Resource::Deputy,
                BTreeMap::from([("prefix".to_string(), "/tmp".to_string())]),
            )),
            Observed::Worker(Worker {
                id: WorkerId(7),
                title: "watch build".into(),
            }),
            Observed::Act(Act {
                verb: "spawn".into(),
                subject: Some("reviewer".into()),
                payload: "check the diff".into(),
                refused: false,
            }),
            Observed::Act(Act {
                verb: "reply".into(),
                subject: None,
                payload: "done".into(),
                refused: true,
            }),
        ]
    }

    #[test]
    fn command_capture_fields_are_required_and_typed() {
        let Observed::Command(command) = command(
            CommandOrigin::External,
            AuditIo {
                stdout: whole(&[0, 128, 255]),
                ..AuditIo::default()
            },
            None,
        ) else {
            unreachable!()
        };
        let FOValue::Map { mut entries } = command.encode() else {
            unreachable!()
        };
        for key in ["stdout-total", "stderr-total"] {
            let missing = FOValue::Map {
                entries: entries.iter().filter(|(k, _)| k != key).cloned().collect(),
            };
            assert_eq!(
                Command::decode(&missing).unwrap_err(),
                DecodeFailure::new(DecodeCause::MissingField(key.into()))
            );
        }
        entries
            .iter_mut()
            .find(|(k, _)| k == "stdout-total")
            .unwrap()
            .1 = FOValue::Unit;
        assert_eq!(
            Command::decode(&FOValue::Map { entries }).unwrap_err(),
            DecodeFailure::new(DecodeCause::Shape(ShapeFailure {
                expected: Expected::Shape(ValueShape::Int),
                found: Found::Unit,
            }))
            .field("stdout-total")
        );
    }

    /// The tag and the record behind it, out of an encoding's `what`.
    fn fact_of(v: &ValClos) -> (String, ValClos) {
        let View::Map(m) = v.view() else {
            panic!("an observation encodes as a record")
        };
        let what = m.get("what").expect("an observation has a `what` field");
        let View::Variant { label, payload } = what.view() else {
            panic!("`what` is a tagged fact")
        };
        assert!(
            matches!(payload.view(), View::Map(_)),
            "a fact encodes as a record"
        );
        (label.to_string(), payload.into_owned())
    }

    #[test]
    fn the_surface_form_is_the_record_under_its_tag() {
        let obs = Observation::instant(site(), None, Observed::Read(Read { path: "a".into() }));
        let surfaced = obs.to_surface();
        assert_eq!(
            untag(&surfaced),
            Some((Observation::SURFACE_TAG, Some(&obs.clone().encode())))
        );
        assert_eq!(Observation::from_surface(&surfaced), Some(obs.clone()));
        assert!(Observation::from_surface(&obs.encode()).is_none());
    }

    #[test]
    fn decode_refuses_what_it_did_not_build() {
        let what = |v| FOValue::Map {
            entries: vec![("what".into(), v)].into(),
        };
        let plain = FOValue::String {
            value: "plain".into(),
        };
        assert!(Observation::decode(&plain).is_err());
        assert!(
            Observation::decode(&FOValue::Map {
                entries: vec![].into()
            })
            .is_err()
        );
        assert!(
            Observation::decode(&what(tag(
                "teleport",
                Some(FOValue::Map {
                    entries: vec![].into()
                })
            )))
            .is_err()
        );
        assert!(
            Observation::decode(&what(FOValue::String {
                value: "command".into()
            }))
            .is_err(),
            "an untagged `what` is not a fact"
        );
    }

    /// An absent before-image is `` `none ``, not a missing key: a reader must
    /// tell "unknown" from "empty", and both round-trip.
    #[test]
    fn an_absent_byte_field_encodes_as_none() {
        let what = Observed::Write(Write {
            path: "out.txt".into(),
            mode: WriteMode::Write,
            outcome: WriteOutcome::Committed,
            new_bytes: Some(Bytes::default()),
            old_bytes: None,
        });
        let obs = Observation::instant(site(), None, what.clone());
        let (_, fact) = fact_of(&ValClos::from(obs.encode()));
        let fact = fact.as_map("test").expect("a record");
        let known_empty = ValClos::variant("some", Some(ValClos::bytes(Vec::new())));
        let unknown = ValClos::variant("none", None);
        assert_eq!(
            fact.get("new-bytes"),
            Some((&known_empty).into()),
            "an empty new side is known, and known-empty"
        );
        assert_eq!(fact.get("old-bytes"), Some((&unknown).into()));
        round_trips(what);
    }

    /// The record leg's full round trip, as `Display::Observation` retraces
    /// it on resume: `encode`, `serde_json` across the log, `FOValue`'s own
    /// `Deserialize`, and `decode`.
    #[test]
    fn survives_encode_fovalue_json_and_back() {
        for what in every_kind() {
            let obs = Observation::spanning(site(), 10, 20, Some("alex".into()), what);
            let json = serde_json::to_vec(&obs.clone().encode()).expect("serialise FOValue");
            let back: FOValue = serde_json::from_slice(&json).expect("deserialise FOValue");
            assert_eq!(Observation::decode(&back), Ok(obs));
        }
    }

    #[test]
    fn a_denied_deputy_is_not_representable() {
        let mut v = Check::new(Resource::Deputy, BTreeMap::new()).encode();
        let FOValue::Map { entries } = &mut v else {
            unreachable!()
        };
        entries[0].1 = Decision::Denied.encode();
        assert!(Check::decode(&v).is_err());
    }
}
