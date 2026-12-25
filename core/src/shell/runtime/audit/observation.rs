//! Timestamping an observation.

use super::epoch_us;
use crate::fact::{Observation, Observed};
use crate::source::CallSite;

impl Observation {
    /// Stamp both endpoints with the current time.
    pub fn instant(site: CallSite, dir: String, principal: Option<String>, what: Observed) -> Self {
        let now = epoch_us();
        Self::spanning(site, now, now, dir, principal, what)
    }

    /// The caller stamps `start` before evaluation and `end` after it settles.
    pub(crate) fn spanning(
        site: CallSite,
        start: i64,
        end: i64,
        dir: String,
        principal: Option<String>,
        what: Observed,
    ) -> Self {
        Self {
            site,
            start,
            end,
            dir,
            principal,
            what,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::{Datum, UnsignedInt, tag, untag};
    use crate::fact::{
        Act, AuditIo, Check, Command, CommandOrigin, Decision, DecodeCause, DecodeFailure,
        ErrorFact, Grep, Read, Reason, Resource, Worker, Write, WriteOutcome,
    };
    use crate::io::Retained;
    use crate::syntax::WriteMode;
    use std::collections::BTreeMap;

    fn every_kind() -> [Observed; 6] {
        let whole = |bytes: &[u8]| Retained {
            bytes: bytes.to_vec(),
            total: bytes.len() as u64,
            file: None,
        };
        let io = AuditIo {
            stdout: whole(&[0, 128, 255]),
            stderr: whole(b"err"),
        };
        let error = Some("spawn failed".into());
        let argv = ["status".to_owned()];
        [
            Observed::Command(Command::new(
                "git",
                argv,
                128,
                CommandOrigin::External,
                io,
                error,
            )),
            Observed::Read(Read {
                path: "in.txt".into(),
            }),
            Observed::Grep(Grep {
                scope: "src/".into(),
                pattern: "TODO".into(),
            }),
            Observed::Check(Check::new(
                Resource::Fs,
                BTreeMap::from([("op".to_owned(), "write".to_owned())]),
            )),
            Observed::Worker(Worker {
                id: UnsignedInt(7),
                title: "watch build".into(),
            }),
            Observed::Act(Act {
                verb: "reply".into(),
                subject: None,
                payload: "done".into(),
                refused: true,
            }),
        ]
    }

    /// An observation survives the surface and its JSON; an absent side of a
    /// write stays distinct from an empty one.
    #[test]
    fn an_observation_survives_the_surface_as_json() {
        let write = |new_bytes, old_bytes| {
            Observed::Write(Write {
                path: "out.txt".into(),
                mode: WriteMode::Append,
                outcome: WriteOutcome::Committed,
                new_bytes,
                old_bytes,
            })
        };
        let writes = [
            write(Some(b"new".as_slice().into()), None),
            write(None, Some(crate::data::Bytes::default())),
        ];
        for what in every_kind().into_iter().chain(writes) {
            let site = crate::test_helper::site();
            let dir = "/work".into();
            let seen = Observation::spanning(site, 10, 20, dir, Some("alex".into()), what);
            let surfaced = seen.clone().to_surface();
            let record = seen.clone().encode();
            assert_eq!(
                untag(&surfaced),
                Some((Observation::SURFACE_TAG, Some(&record)))
            );
            assert!(Observation::from_surface(&record).is_none());
            let json = serde_json::to_vec(&surfaced).unwrap();
            let back: FOValue = serde_json::from_slice(&json).unwrap();
            assert_eq!(Observation::from_surface(&back), Some(seen));
        }
    }

    #[test]
    fn decode_refuses_what_it_did_not_build() {
        let seen = || {
            let [.., act] = every_kind();
            Observation::instant(crate::test_helper::site(), "/work".into(), None, act).encode()
        };
        assert!(Observation::decode(&seen()).is_ok());
        let empty = || FOValue::Map {
            entries: vec![].into(),
        };
        for what in [
            tag("teleport", Some(empty())),
            "command".to_owned().encode(),
        ] {
            let what = crate::test_helper::with_field(seen(), "what", what);
            assert!(Observation::decode(&what).is_err());
        }
        assert!(Observation::decode(&empty()).is_err());
        // A deputy is consulted only when admitted.
        let deputy = Check::new(Resource::Deputy, BTreeMap::new()).encode();
        assert!(Check::decode(&deputy).is_ok());
        let denied = crate::test_helper::with_field(deputy, "decision", Decision::Denied.encode());
        assert!(Check::decode(&denied).is_err());

        let [Observed::Command(command), ..] = every_kind() else {
            unreachable!()
        };
        let command = command.encode();
        for key in ["stdout-total", "stderr-total"] {
            let untyped = crate::test_helper::with_field(command.clone(), key, FOValue::Unit);
            assert!(Command::decode(&untyped).is_err(), "{key}");
            let FOValue::Map { entries } = &command else {
                unreachable!()
            };
            let without = entries.iter().filter(|(k, _)| k != key).cloned().collect();
            let missing = Command::decode(&FOValue::Map { entries: without });
            assert_eq!(
                missing.unwrap_err(),
                DecodeFailure::new(DecodeCause::MissingField(key.into()))
            );
        }
        let error = ErrorFact::new(
            Reason::raised(std::num::NonZeroU8::MIN, "x"),
            "sh".into(),
            crate::test_helper::site(),
        );
        let unknown =
            crate::test_helper::with_field(error.encode(), "reason", tag("teleported", None));
        assert!(ErrorFact::decode(&unknown).is_err());
    }
}
