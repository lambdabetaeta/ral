//! Endpoint behaviour shared by both carriers.
use super::*;

/// A transport whose every probe is answered with one reading.
struct Reading {
    endpoint: ClientEndpoint,
    answer: FOValue,
}

impl Reading {
    fn new(answer: FOValue) -> Self {
        let control = ControlSender::new(ControlRoute::Socket(Weak::new()));
        Self {
            endpoint: ClientEndpoint::new(control, Arc::default()),
            answer,
        }
    }
}

impl Transport for Reading {
    fn endpoint(&self) -> &ClientEndpoint {
        &self.endpoint
    }
    fn dispatch(
        &self,
        _: DispatchId,
        _: Run,
        _: &mut dyn Host,
        _: Option<&Scope>,
    ) -> Result<Report, DispatchLoss> {
        unreachable!("it is only probed")
    }
    fn probe(&self, _: &Probe, _: Option<&Scope>) -> Result<FOValue, ProbeError> {
        Ok(self.answer.clone())
    }
}

#[test]
fn a_misshapen_probe_answer_disconnects_naming_its_probe() {
    let value = FOValue::Int { value: -1 };
    let cause = Disconnect::Lost(ConnectionFailure::Faulted(ConnectionFault::ProbeAnswer {
        probe: Probe::EnvVar("HOME".into()),
        cause: Option::<String>::decode(&value).unwrap_err(),
    }));
    let transport = Reading::new(value);
    let refused = transport.env_var("HOME");
    let lost = Unanswered::Disconnected(cause.clone());
    assert_eq!(refused, Err(ProbeError::Unanswered(lost)));
    assert_eq!(transport.disconnect_cause(), Some(cause));
}
