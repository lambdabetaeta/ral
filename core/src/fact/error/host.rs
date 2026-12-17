//! Open host-failure carrier: a host describes its own failure and optional
//! advice once at [`HostFailure::of`].

use crate::record;

/// A downstream host's typed failure, projected once into [`HostFailure`].
pub trait HostCause {
    const HOST: &'static str;
    fn describe(&self) -> String;
    fn advice(&self) -> Vec<String> {
        Vec::new()
    }
}

impl<C: HostCause + ?Sized> HostCause for &C {
    const HOST: &'static str = C::HOST;

    fn describe(&self) -> String {
        C::describe(self)
    }

    fn advice(&self) -> Vec<String> {
        C::advice(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFailure {
    host: String,
    message: String,
    advice: Vec<String>,
}

record!(HostFailure {
    host: "host",
    message: "message",
    advice: "advice",
});

impl HostFailure {
    pub fn of<C: HostCause + ?Sized>(cause: &C) -> Self {
        Self {
            host: C::HOST.into(),
            message: cause.describe(),
            advice: cause.advice(),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn advice(&self) -> &[String] {
        &self.advice
    }

    pub(crate) fn describe(&self) -> String {
        format!("{}: {}", self.host, self.message)
    }
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TestCause {
    Plain(String),
    Advised {
        message: String,
        advice: Vec<String>,
    },
}

#[cfg(test)]
impl HostCause for TestCause {
    const HOST: &'static str = "test-host";

    fn describe(&self) -> String {
        match self {
            Self::Plain(message) | Self::Advised { message, .. } => message.clone(),
        }
    }

    fn advice(&self) -> Vec<String> {
        match self {
            Self::Plain(_) => Vec::new(),
            Self::Advised { advice, .. } => advice.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datum::Datum as _;
    use crate::data::json;
    use crate::fact::{DecodeCause, DecodeFailure, Reason};

    #[test]
    fn host_failure_round_trips_through_datum_and_json() {
        let cases = [
            (
                TestCause::Plain("plain failure".into()),
                "test-host: plain failure",
                "plain failure",
                Vec::<String>::new(),
            ),
            (
                TestCause::Advised {
                    message: "advised failure".into(),
                    advice: vec!["first hint".into(), "second hint".into()],
                },
                "test-host: advised failure",
                "advised failure",
                vec!["first hint".into(), "second hint".into()],
            ),
        ];

        for (cause, prefixed, message, advice) in cases {
            let failure = HostFailure::of(&cause);
            assert_eq!(failure.host(), "test-host");
            assert_eq!(failure.message(), message);
            assert_eq!(failure.advice(), advice.as_slice());
            assert_eq!(failure.describe(), prefixed);

            let decoded = HostFailure::decode(&failure.clone().encode()).unwrap();
            assert_eq!(decoded, failure);
            let bytes = json::to_datum_vec(&failure);
            assert_eq!(json::from_datum_slice::<HostFailure>(&bytes), Ok(failure));

            let reason = Reason::host(&cause);
            assert_eq!(reason.describe(), prefixed);
            assert_eq!(reason.advice(), advice);
            let reason_bytes = json::to_datum_vec(&reason);
            assert_eq!(
                json::from_datum_slice::<Reason>(&reason_bytes),
                Ok(reason.clone())
            );
            assert_eq!(Reason::decode(&reason.clone().encode()), Ok(reason));
        }
    }

    #[test]
    fn decode_cause_host_is_unprefixed_and_round_trips_through_datum_and_json() {
        let cause = TestCause::Advised {
            message: "invalid domain spelling".into(),
            advice: vec!["ignored by decode describe".into()],
        };
        let decode_cause = DecodeCause::host(&cause);
        assert_eq!(decode_cause.describe(), "invalid domain spelling");

        let decoded = DecodeCause::decode(&decode_cause.clone().encode()).unwrap();
        assert_eq!(decoded, decode_cause);
        assert_eq!(decoded.describe(), "invalid domain spelling");

        let bytes = json::to_datum_vec(&decode_cause);
        assert_eq!(
            json::from_datum_slice::<DecodeCause>(&bytes),
            Ok(decode_cause.clone())
        );

        let failure = DecodeFailure::new(decode_cause).field("entry");
        assert_eq!(
            failure.describe(),
            "field \"entry\": invalid domain spelling"
        );
        let failure_bytes = json::to_datum_vec(&failure);
        assert_eq!(
            json::from_datum_slice::<DecodeFailure>(&failure_bytes),
            Ok(failure)
        );
    }
}
