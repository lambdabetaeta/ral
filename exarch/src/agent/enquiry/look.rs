//! `exarch-look`: the agent's own view of a file.

use super::{Dispatch, EnquiryAction, failure, recording, refuse, sync_answer};
use crate::enquiry::Look;
use crate::failure::{ExarchFailure, PictureFailure};
use crate::picture::Picture;
use crate::record::LocalTranscript;
use ral_core::data::FOValue;
use ral_core::error::Error;

/// As many as keep under Gemini's 20 MB a request, which carries the newest turn whole.
const MOST_IN_A_TURN: usize = 4;

impl Dispatch<'_> {
    pub(super) fn look(&mut self, Look { path, read }: Look) -> Result<FOValue, Error> {
        let act = EnquiryAction::Look;
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(why) => {
                let row = Self::row(act, Some(&path), Err(why));
                self.owner.side_row(row).map_err(|why| recording(&why))?;
                return Ok(FOValue::Unit);
            }
        };
        let selected = self.body.client.selected();
        let picture = if !selected.sees {
            Err(PictureFailure::Blind(selected.model.clone()))
        } else if self.body.log.context().newest_pictures() == MOST_IN_A_TURN {
            Err(PictureFailure::Many(MOST_IN_A_TURN.into()))
        } else {
            Picture::of(&bytes)
        };
        let picture = picture.map_err(|cause| {
            let error = failure(&ExarchFailure::Picture(cause)).with_context(&path);
            refuse(self.owner, act, Some(&path), error)
        })?;
        let shape = picture.shape();
        let row = LocalTranscript::Looked {
            path: path.clone(),
            picture,
        };
        self.stand(Some(row.into()), act, Some(&path), shape)?;
        // The script may delete the file next.
        sync_answer(&self.body.log)?;
        Ok(FOValue::Unit)
    }
}
