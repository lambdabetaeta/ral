//! The pins family of the enquiries.

use crate::card::{Card, encode_card};
use crate::record::{Authored, Forensic, Transient, act_line};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;

use super::{Dispatch, EnquiryAction};

impl Dispatch<'_> {
    pub(super) fn apply_pin(&mut self, key: String, card: Option<Card>) -> Result<FOValue, Error> {
        let (act, effect) = if card.is_some() {
            (EnquiryAction::Pin, Forensic::Pin { key: key.clone() })
        } else {
            (EnquiryAction::Unpin, Forensic::Unpin { key: key.clone() })
        };
        let subject = Some(key.as_str());
        self.stand(
            Some(Authored::Present(effect.into())),
            act,
            subject,
            String::new(),
            act_line(act, subject, None, false),
        )?;
        let transient = if let Some(card) = card {
            self.body.pins.insert(key.clone(), card.clone());
            Transient::Pin { key, card }
        } else {
            self.body.pins.remove(&key);
            Transient::Unpin { key }
        };
        self.body.log.seam().transient(transient);
        Ok(FOValue::Unit)
    }

    pub(super) fn pin_read(&self, key: &str) -> FOValue {
        match self.body.pins.get(key) {
            Some(card) => FOValue::Variant {
                label: "some".into(),
                payload: Some(encode_card(card).into()),
            },
            None => FOValue::Variant {
                label: "none".into(),
                payload: None,
            },
        }
    }

    pub(super) fn pin_list(&self) -> FOValue {
        Vec::from_iter(self.body.pins.keys().cloned()).encode()
    }
}
