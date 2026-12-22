//! Host failures and optional advice, projected through [`HostFailure::of`].

use crate::record;

/// A downstream host's typed failure, projectable into [`HostFailure`].
pub trait HostCause {
    const HOST: &'static str;
    fn describe(&self) -> String;
    fn advice(&self) -> Vec<String> {
        Vec::new()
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
    pub fn of<C: HostCause>(cause: &C) -> Self {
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

    pub(super) fn describe(&self) -> String {
        format!("{}: {}", self.host, self.message)
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct TestCause {
    pub message: String,
    pub advice: Vec<String>,
}

#[cfg(test)]
impl HostCause for TestCause {
    const HOST: &'static str = "test-host";

    fn describe(&self) -> String {
        self.message.clone()
    }

    fn advice(&self) -> Vec<String> {
        self.advice.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fact::{DecodeCause, DecodeFailure, Reason};

    #[test]
    fn a_host_failure_is_named_for_its_host_except_within_a_decode() {
        let cause = TestCause {
            message: "bad spelling".into(),
            advice: vec!["a hint".into()],
        };
        let reason = Reason::host(&cause);
        assert_eq!(reason.describe(), "test-host: bad spelling");
        assert_eq!(reason.advice(), ["a hint"]);
        let decode = DecodeFailure::new(DecodeCause::host(&cause)).field("entry");
        assert_eq!(decode.describe(), "field \"entry\": bad spelling");
    }
}
