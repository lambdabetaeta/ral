//! The pins family of the enquiries.

use crate::card::{Card, encode_card};
use crate::record::{Pins, act_line};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::error::Error;

use super::{Dispatch, EnquiryAction, recording};

impl Dispatch<'_> {
    /// Set or empty a slot; the answer is the keys that stand after it.
    pub(super) fn apply_pin(&mut self, key: &str, card: Option<Card>) -> Result<FOValue, Error> {
        let act = if card.is_some() {
            EnquiryAction::Pin
        } else {
            EnquiryAction::Unpin
        };
        let text = act_line(act, Some(key), None, false);
        let rows = Self::row(act, Some(key), String::new(), false, text);
        self.owner
            .pin(key, card, rows.into_iter().collect())
            .map_err(|why| recording(&why))?;
        self.stood(act, Some(key), None);
        self.pin_list()
    }

    pub(super) fn pin_read(&self, key: &str) -> Result<FOValue, Error> {
        self.pins(|pins| match pins.get(key) {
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
        self.pins(|pins| Vec::from_iter(pins.keys().cloned()).encode())
    }

    fn pins<T>(&self, read: impl FnOnce(&Pins) -> T) -> Result<T, Error> {
        self.owner
            .address()
            .inspect(|view| read(view.pins()))
            .map_err(|why| recording(&why))
    }
}
