//! Endpoint behaviour shared by both carriers.
use super::*;
use crate::source::SourceOrigin;

/// A transport whose every request is answered with one reading.
struct Reading {
    endpoint: ClientEndpoint,
    answer: FOValue,
}

impl Reading {
    fn new(answer: FOValue) -> Self {
        let control = ControlSender::new(ControlRoute::Wire(Weak::new()));
        let events = EventReceiver::new(mpsc::channel().1);
        Self {
            endpoint: ClientEndpoint::new(control, events, Arc::default()),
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
        id: DispatchId,
        _: Run,
        _: &mut dyn Host,
        _: Option<&Scope>,
    ) -> Result<(), DispatchLoss> {
        let event = Event::Reading(Ok(self.answer.clone()));
        let stash = &self.endpoint.events.stash;
        stash.lock_ignore_poison().push_back((id, event));
        Ok(())
    }
    fn probe(&self, _: &Probe) -> Result<FOValue, ProbeError> {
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
    assert_eq!(refused, Err(ProbeError::Disconnected(cause.clone())));
    assert_eq!(transport.disconnect_cause(), Some(cause));
}

#[test]
fn a_reading_for_a_dispatch_is_a_fault() {
    let run = Run::captured("1", SourceOrigin::named("<test>"));
    let fault = ConnectionFailure::Faulted(ConnectionFault::ReadingForDispatch);
    assert_eq!(
        dispatch_to_report(&Reading::new(FOValue::Unit), run, &mut (), None),
        Err(DispatchLoss::InFlight(Disconnect::Lost(fault)))
    );
}

#[test]
fn stashed_events_come_before_those_still_in_the_channel() {
    let (sender, channel) = mpsc::channel();
    let receiver = EventReceiver::new(channel);
    let [first, second] = [1, 2].map(|id| (DispatchId(id), Event::Surface(FOValue::Unit)));
    sender.send(second.clone()).unwrap();
    receiver.stash.lock().unwrap().push_back(first.clone());
    assert_eq!(receiver.try_recv(), Some(first));
    assert_eq!(receiver.try_recv(), Some(second));
}
