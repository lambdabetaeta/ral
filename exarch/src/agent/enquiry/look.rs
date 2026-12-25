//! `exarch-look`: the agent's own view of a file.

use super::{Dispatch, EnquiryAction, failure, sync_answer};
use crate::enquiry::Look;
use crate::failure::{ExarchFailure, PictureFailure};
use crate::picture::Picture;
use crate::record::LocalTranscript;
use ral_core::data::FOValue;
use ral_core::error::Error;

/// As many as keep one call's pictures under Gemini's 20 MB a request.
const MOST_IN_A_CALL: usize = 4;

impl Dispatch<'_> {
    pub(super) fn look(&mut self, Look { path, read }: Look) -> Result<FOValue, Error> {
        let act = EnquiryAction::Look;
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(why) => {
                self.refused_look(&path, &why, why.clone())?;
                return Ok(FOValue::Unit);
            }
        };
        let looked = self.acts.iter().filter(|(done, ..)| *done == act).count();
        let selected = self.body.client.selected();
        let picture = if !selected.sees {
            Err(PictureFailure::Blind(selected.model.clone()))
        } else if looked == MOST_IN_A_CALL {
            Err(PictureFailure::Many(MOST_IN_A_CALL.into()))
        } else {
            Picture::of(path.clone(), &bytes)
        };
        let picture = match picture {
            Ok(picture) => picture,
            Err(cause) => {
                let why = cause.describe();
                let error = failure(&ExarchFailure::Picture(cause));
                self.refused_look(&path, &why, error.plain())?;
                // The act's row has the path already; the error's words need it.
                return Err(error.with_context(&path));
            }
        };
        let shape = picture.shape();
        let row = LocalTranscript::Looked(picture).into();
        self.stand(Some(row), act, Some(&path), shape.clone(), shape)?;
        // The script may delete the file next.
        sync_answer(&self.body.log)?;
        Ok(FOValue::Unit)
    }

    /// The row says `why` alone; `told` is the whole diagnostic.
    fn refused_look(&mut self, path: &str, why: &str, told: String) -> Result<(), Error> {
        let payload = format!("refused: {why}");
        let act = EnquiryAction::Look;
        Self::decline(&mut self.body.log, act, Some(path), payload, told)
    }
}
