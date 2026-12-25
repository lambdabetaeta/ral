//! `exarch-look`: the agent's own view of a file.

use super::{Dispatch, EnquiryAction, failure, refuse, sync_answer};
use crate::enquiry::Look;
use crate::failure::{ExarchFailure, PictureFailure};
use crate::picture::Picture;
use crate::record::LocalTranscript;
use ral_core::data::FOValue;
use ral_core::error::Error;

/// As many as keep one call's pictures under Gemini's 20 MB a request.
const MOST_IN_A_CALL: usize = 4;

impl Dispatch<'_> {
    pub(super) fn look(&mut self, Look { path, bytes }: Look) -> Result<FOValue, Error> {
        let act = EnquiryAction::Look;
        let looked = self.acts.iter().filter(|(done, ..)| *done == act).count();
        let selected = self.body.client.selected();
        let picture = if !selected.sees {
            Err(PictureFailure::Blind(selected.model.clone()))
        } else if looked == MOST_IN_A_CALL {
            Err(PictureFailure::Many(MOST_IN_A_CALL.into()))
        } else {
            Picture::of(path.clone(), &bytes)
        };
        let picture = picture.map_err(|cause| {
            let error = failure(&ExarchFailure::Picture(cause));
            // The act's row has the path already; the error's words need it.
            refuse(&mut self.body.log, act, Some(&path), error).with_context(&path)
        })?;
        let shape = picture.shape();
        let row = LocalTranscript::Looked(picture).into();
        self.stand(Some(row), act, Some(&path), shape.clone(), shape)?;
        // The script may delete the file next.
        sync_answer(&self.body.log)?;
        Ok(FOValue::Unit)
    }
}
