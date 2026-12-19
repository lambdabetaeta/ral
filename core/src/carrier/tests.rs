//! The laws every carrier shares: the event stream's stash and the
//! severance codes.
use super::*;

mod event_receiver_tests {
    use super::*;

    fn receiver() -> (EventReceiver, mpsc::Sender<(DispatchId, Event)>) {
        let (tx, rx) = mpsc::channel();
        (EventReceiver::new(rx), tx)
    }

    /// The stash precedence `recv` gives, proven on the non-blocking path.
    #[test]
    fn try_recv_drains_the_stash_before_the_channel() {
        let (receiver, tx) = receiver();
        let channelled = (DispatchId(2), Event::Surface(FOValue::Unit));
        let stashed = (DispatchId(1), Event::Surface(FOValue::Unit));
        tx.send(channelled.clone()).unwrap();
        receiver.stash.lock().unwrap().push_back(stashed.clone());

        assert_eq!(receiver.try_recv(), Some(stashed));
        assert_eq!(receiver.try_recv(), Some(channelled));
    }
}

/// The severance codes are load-bearing text: a front-end prints them beside
/// its one-sentence failure so that a person who cannot read a log still has
/// something exact to quote.  These assertions exist to make a rename a
/// deliberate act with a failing test attached, rather than a tidy-up nobody
/// notices until a support thread stops matching.
mod severance_codes {
    use super::*;

    #[test]
    fn every_severance_has_its_own_settled_code() {
        let codes = [
            (
                Severed::Refused(WireError::of(&Error::new(crate::fact::Reason::Protocol(
                    Box::new(crate::fact::ProtocolFailure::VersionMismatch {
                        front: 9,
                        engine: 10,
                    }),
                ))))
                .code(),
                "engine-refused",
            ),
            (
                Severed::Closed(ConnectionClosed::Eof(crate::fact::ProtocolPeer::Engine)).code(),
                "engine-closed",
            ),
            (
                Severed::Silent(Duration::from_secs(30)).code(),
                "engine-silent",
            ),
            (
                Severed::Faulted(ConnectionFault::ReadingForDispatch).code(),
                "engine-faulted",
            ),
        ];
        for (got, want) in codes {
            assert_eq!(got, want, "a severance code may not be renamed in place");
        }
        let mut distinct: Vec<_> = codes.iter().map(|(got, _)| *got).collect();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), codes.len(), "two severances share a code");
    }
}

mod typed_readings {
    use super::*;
    use crate::fact::DecodeFailure;

    struct ReadingTransport {
        ends: Ends,
        answer: FOValue,
    }

    impl ReadingTransport {
        fn new(answer: FOValue) -> Self {
            let (_tx, rx) = mpsc::channel();
            Self {
                ends: Ends::new(
                    ControlSender::new(ControlRoute::Wire(Weak::new())),
                    EventReceiver::new(rx),
                    Arc::default(),
                ),
                answer,
            }
        }
    }

    impl Transport for ReadingTransport {
        fn ends(&self) -> &Ends {
            &self.ends
        }
        fn dispatch(
            &self,
            id: DispatchId,
            _: Run,
            _: &Arc<dyn Host>,
            _: Option<&Scope>,
        ) -> Result<(), DispatchLoss> {
            self.ends
                .events
                .stash
                .lock_ignore_poison()
                .push_back((id, Event::Reading(Ok(self.answer.clone()))));
            Ok(())
        }
        fn probe(&self, _: &Probe) -> Result<FOValue, ProbeError> {
            Ok(self.answer.clone())
        }
    }

    #[test]
    fn malformed_probe_answers_keep_the_actual_subject_and_original_decode_failure() {
        let value = FOValue::Int { value: -1 };
        let expected: DecodeFailure = Option::<String>::decode(&value).unwrap_err();
        let transport = ReadingTransport::new(value);
        let cause = Severed::Faulted(ConnectionFault::ProbeAnswer {
            probe: Probe::EnvVar("HOME".into()),
            cause: expected,
        });
        assert_eq!(
            transport.env_var("HOME"),
            Err(ProbeError::Severed(cause.clone()))
        );
        assert_eq!(transport.severed(), Some(cause));
    }

    #[test]
    fn a_reading_for_dispatch_is_a_typed_terminal_fault() {
        let transport = ReadingTransport::new(FOValue::Unit);
        let report = dispatch_to_report(
            &transport,
            Run::captured("1", crate::source::SourceOrigin::named("<test>")),
            Arc::new(()),
            None,
        );
        assert_eq!(
            report,
            Err(DispatchLoss::InFlight(Severed::Faulted(
                ConnectionFault::ReadingForDispatch
            )))
        );
    }
}

/// A severance crosses as its `Datum`, in the transport spelling.
mod severed_datum {
    use super::*;
    use crate::carrier::testkit::{assert_normalized, host_error};
    use crate::data::datum::{record_map, tag};
    use crate::data::json;
    use crate::fact::{
        DataStep, DecodeCause, DecodeFailure, FrameFailure, FrameKind, FramePart, FrameTooLarge,
        JsonInputFailure, ProbeFailure, ProtocolOperation, ProtocolPeer, ProtocolPhase,
    };
    use crate::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};
    use crate::test_helper::reason_families;

    fn severances() -> Vec<Severed> {
        let mut values: Vec<_> = reason_families()
            .into_iter()
            .map(|reason| Severed::Refused(WireError::of(&host_error(reason))))
            .collect();
        values.extend(
            [
                ConnectionClosed::Eof(ProtocolPeer::Engine),
                ConnectionClosed::Eof(ProtocolPeer::Frontend),
                ConnectionClosed::ReaderThreadEnded,
                ConnectionClosed::TransportDropped,
                ConnectionClosed::Io {
                    operation: ConnectionOperation::Write,
                    cause: crate::io::failure(&std::io::Error::from_raw_os_error(5)),
                },
                ConnectionClosed::Frame(FrameFailure::Partial {
                    part: FramePart::Body,
                    got: 2u64.into(),
                    expected: u64::MAX.into(),
                }),
            ]
            .map(Severed::Closed),
        );
        values.extend(
            [
                ConnectionFault::UnexpectedFrame {
                    receiver: ProtocolPeer::Frontend,
                    phase: ProtocolPhase::AwaitAttach,
                    actual: FrameKind::Attach,
                },
                ConnectionFault::ReadingForDispatch,
                ConnectionFault::ProbeAnswer {
                    probe: Probe::PathEntries("/safe".into()),
                    cause: DecodeFailure::new(DecodeCause::MissingField("name".into()))
                        .index(u64::MAX.into()),
                },
                ConnectionFault::ProbeRejected {
                    probe: Probe::Cwd,
                    cause: ProbeFailure::Busy,
                },
                ConnectionFault::Unencodable {
                    operation: ProtocolOperation::Answer,
                    cause: FrameTooLarge {
                        actual: u64::MAX.into(),
                        limit: 256u64.into(),
                    },
                },
            ]
            .map(Severed::Faulted),
        );
        values.push(Severed::Silent(Duration::new(u64::MAX, 999_999_999)));
        values
    }

    fn refusal(reason: FOValue) -> FOValue {
        tag(
            "refused",
            Some(record_map(vec![
                ("reason".into(), reason),
                ("hints".into(), Vec::<String>::new().encode()),
                ("context".into(), None::<String>.encode()),
            ])),
        )
    }

    fn silent(seconds: u64, nanos: u32) -> FOValue {
        tag(
            "silent",
            Some(record_map(vec![
                ("seconds".into(), crate::fact::Count::from(seconds).encode()),
                ("nanos".into(), nanos.encode()),
            ])),
        )
    }

    #[test]
    fn every_severance_round_trips_as_a_value_and_as_transport_json() {
        for value in severances() {
            assert_eq!(
                Severed::decode(&value.clone().encode()).as_ref(),
                Ok(&value)
            );
            let bytes = json::to_datum_vec(value.clone());
            let back: Severed = json::from_datum_slice(&bytes).unwrap();
            assert_eq!(back, value);
            assert_eq!(back.code(), value.code());
            assert_eq!(back.to_string(), value.to_string());
            assert_eq!(back.connection_failure(), value.connection_failure());
            if let Severed::Refused(wire) = back {
                assert_normalized(&host_error(wire.reason.clone()), &wire.to_error());
                assert!(value.connection_failure().is_err());
            }
        }
    }

    #[test]
    fn malformed_severance_facts_keep_logical_datum_paths() {
        let unexpected_frame = tag(
            "unexpected-frame",
            Some(record_map(vec![
                ("actual".into(), FrameKind::Detach.encode()),
                ("phase".into(), ProtocolPhase::Attached.encode()),
                ("receiver".into(), tag("not-a-peer", None)),
            ])),
        );
        for (value, path) in [
            (
                tag("closed", Some(tag("eof", Some(tag("not-a-peer", None))))),
                vec![
                    DataStep::Payload("closed".into()),
                    DataStep::Payload("eof".into()),
                ],
            ),
            (
                tag("faulted", Some(unexpected_frame)),
                vec![
                    DataStep::Payload("faulted".into()),
                    DataStep::Payload("unexpected-frame".into()),
                    DataStep::Field("receiver".into()),
                ],
            ),
            (
                refusal(tag("not-a-reason", None)),
                vec![
                    DataStep::Payload("refused".into()),
                    DataStep::Field("reason".into()),
                ],
            ),
        ] {
            let bytes = json::to_datum_vec(value);
            let JsonInputFailure::Decode(error) =
                json::from_datum_slice::<Severed>(&bytes).unwrap_err()
            else {
                panic!("valid syntax")
            };
            assert_eq!(error.path, path);
        }
    }

    #[test]
    fn a_silence_that_overflows_a_duration_is_refused_and_one_that_carries_is_not() {
        let error = Severed::decode(&silent(u64::MAX, 1_000_000_000)).unwrap_err();
        assert_eq!(error.path, [DataStep::Payload("silent".into())]);
        assert_eq!(
            *error.cause,
            DecodeCause::DurationOverflow {
                seconds: u64::MAX.into(),
                nanos: 1_000_000_000,
            }
        );
        assert_eq!(
            Severed::decode(&silent(2, 1_000_000_001)),
            Ok(Severed::Silent(Duration::new(3, 1)))
        );
    }

    #[test]
    fn sentence_only_severances_and_message_only_refusals_are_refused() {
        for value in [
            tag("closed", None),
            tag("faulted", None),
            tag(
                "refused",
                Some(record_map(vec![
                    ("message".into(), "old".to_owned().encode()),
                    ("hints".into(), Vec::<String>::new().encode()),
                ])),
            ),
        ] {
            assert!(Severed::decode(&value).is_err());
        }
    }

    #[test]
    fn a_deep_malformed_reason_is_refused_on_a_small_stack() {
        on_a_small_stack(|| {
            let bytes = json::to_datum_vec(refusal(deep_list(DEPTH)));
            let JsonInputFailure::Decode(error) =
                json::from_datum_slice::<Severed>(&bytes).unwrap_err()
            else {
                panic!("valid syntax")
            };
            assert_eq!(
                error.path,
                [
                    DataStep::Payload("refused".into()),
                    DataStep::Field("reason".into())
                ]
            );
            assert!(matches!(*error.cause, DecodeCause::Shape { .. }));
        });
    }
}
