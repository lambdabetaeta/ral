//! `exarch-give`: a file that the agent hands to the user.

use super::{Dispatch, EnquiryAction, failure, refuse, sync_answer};
use crate::app::FILES;
use crate::enquiry::Give;
use crate::failure::{ExarchFailure, GiveFailure};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::io::TEXT_LIMIT;
use ral_core::own::OwnError;
use ral_core::path::{Visibility, portable_name, shown};

/// The bytes of all the files that one exarchate keeps.
const MOST_IN_ALL: u64 = 1 << 30;

impl Dispatch<'_> {
    /// The peer is not trusted: all of the request is judged here.
    pub(super) fn give(&mut self, Give { name, bytes }: Give) -> Result<FOValue, Error> {
        let act = EnquiryAction::Give;
        let (kept, path) = self.keep(&name, &bytes).map_err(|cause| {
            // No row holds a bad name.
            let subject = (!matches!(cause, GiveFailure::Name(_))).then_some(name.as_str());
            let error = failure(&ExarchFailure::Give(cause));
            refuse(&mut self.body.log, act, subject, error)
        })?;
        self.stand(None, act, Some(&kept), path)?;
        // The script may delete the file next.
        sync_answer(&self.body.log)?;
        Ok(kept.encode())
    }

    /// Keep `bytes` among the exarchate's files: the name they were kept under, and where.
    fn keep(&self, name: &str, bytes: &[u8]) -> Result<(String, String), GiveFailure> {
        portable_name(name).map_err(GiveFailure::Name)?;
        if self.owner.address().parent().is_some() {
            return Err(GiveFailure::Helper);
        }
        if bytes.len() > TEXT_LIMIT {
            return Err(GiveFailure::Heavy);
        }
        // Only the kind: the error names paths of the host.
        let unkept = |why: OwnError| GiveFailure::Unkept(why.kind());
        let run = self.fleet.launch.run_dir();
        let files = run.make_dir(FILES).map_err(unkept)?;
        let held: u64 = (files.list().map_err(unkept)?.iter())
            .map(|entry| entry.stat.len)
            .sum();
        if held + bytes.len() as u64 > MOST_IN_ALL {
            return Err(GiveFailure::Full);
        }
        // The folder may be new.
        run.sync().map_err(unkept)?;
        let (kept, _) = files
            .publish_beside(name, bytes, Visibility::Private)
            .map_err(unkept)?;
        files.sync().map_err(unkept)?;
        let path = shown(files.path().join(&kept));
        Ok((kept, path))
    }
}
