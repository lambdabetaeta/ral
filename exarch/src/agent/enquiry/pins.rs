//! The pins family of the enquiries.

use crate::card::{Card, encode_card};
use crate::record::{Forensic, Transient};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;
use ral_core::shell::runtime::no_enquiry_handler;

use super::{AgentEnquiries, EnquiryAction};

impl AgentEnquiries {
    pub(super) fn apply_pin(&self, key: String, card: Option<Card>) -> Result<FOValue, Error> {
        let mut body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        let (act, effect) = if card.is_some() {
            (EnquiryAction::Pin, Forensic::Pin { key: key.clone() })
        } else {
            (EnquiryAction::Unpin, Forensic::Unpin { key: key.clone() })
        };
        let subject = Some(key.as_str());
        self.call.stand(
            &mut body.log,
            Some(effect.into()),
            act,
            subject,
            String::new(),
            act.done(subject),
        )?;
        let transient = if let Some(card) = card {
            body.pins.insert(key.clone(), card.clone());
            Transient::Pin { key, card }
        } else {
            body.pins.remove(&key);
            Transient::Unpin { key }
        };
        body.log.record_emitter().transient(transient);
        Ok(FOValue::Unit)
    }

    pub(super) fn pin_read(&self, key: &str) -> Result<FOValue, Error> {
        let body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        Ok(match body.pins.get(key) {
            Some(card) => FOValue::Variant {
                label: "some".into(),
                payload: Some(encode_card(card).into()),
            },
            None => FOValue::Variant {
                label: "none".into(),
                payload: None,
            },
        })
    }

    pub(super) fn pin_list(&self) -> Result<FOValue, Error> {
        let body = self.loan.get().ok_or_else(no_enquiry_handler)?;
        Ok(Vec::from_iter(body.pins.keys().cloned()).encode())
    }
}
