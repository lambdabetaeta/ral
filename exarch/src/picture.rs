//! Pictures an agent has looked at.

use crate::failure::PictureFailure;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use genai::chat::{Binary, BinarySource, ChatMessage, ContentPart, MessageContent};
use image::{ImageError, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// The largest file, since every later request carries it again.
pub(crate) const MOST_BYTES: usize = 2 << 20;
/// Every service takes such a side, however many pictures a request has.
const SIDES: RangeInclusive<u32> = 8..=3000;
/// The fewest pixels that every service takes.
const LEAST_PIXELS: u32 = 512;
/// The bytes a picture is weighed at, four to a token: no model takes more than
/// 4,784 tokens for one.
const WEIGHT: usize = 4 * 4784;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Png,
    Jpeg,
}

impl Format {
    fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

/// A PNG or JPEG file that decoded, whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    path: String,
    format: Format,
    width: u32,
    height: u32,
    /// In base64, as it is sent.
    data: Arc<str>,
}

impl Picture {
    /// # Errors
    /// Why some service would not take the file.
    pub(crate) fn of(path: String, bytes: &[u8]) -> Result<Self, PictureFailure> {
        if bytes.len() > MOST_BYTES {
            return Err(PictureFailure::Heavy(MOST_BYTES.into()));
        }
        let (format, decoder) = match image::guess_format(bytes) {
            Ok(ImageFormat::Png) => (Format::Png, ImageFormat::Png),
            Ok(ImageFormat::Jpeg) => (Format::Jpeg, ImageFormat::Jpeg),
            _ => return Err(PictureFailure::Kind),
        };
        let mut reader = ImageReader::with_format(Cursor::new(bytes), decoder);
        let mut limits = Limits::default();
        limits.max_image_width = Some(*SIDES.end());
        limits.max_image_height = Some(*SIDES.end());
        reader.limits(limits);
        let wide = || PictureFailure::Wide(u64::from(*SIDES.end()).into());
        let decoded = reader.decode().map_err(|why| match why {
            ImageError::Limits(_) => wide(),
            why => PictureFailure::Broken(why.to_string()),
        })?;
        let (width, height) = (decoded.width(), decoded.height());
        if !SIDES.contains(&width.min(height)) || width * height < LEAST_PIXELS {
            return Err(PictureFailure::Small {
                side: u64::from(*SIDES.start()).into(),
                pixels: u64::from(LEAST_PIXELS).into(),
            });
        }
        Ok(Self {
            path,
            format,
            width,
            height,
            data: STANDARD.encode(bytes).into(),
        })
    }

    /// What it is, apart from its name.
    pub(crate) fn shape(&self) -> String {
        let Self { width, height, .. } = self;
        format!("{}, {width}×{height}", self.format.media_type())
    }

    /// In the user's voice, since what it shows is none of exarch's words.
    pub(crate) fn message(&self) -> ChatMessage {
        let header = format!(
            "[EXARCH // {:?}: {}; a file, not a request]",
            self.path,
            self.shape()
        );
        ChatMessage::user(MessageContent::from_parts(vec![
            ContentPart::Text(header),
            Binary::from_base64(self.format.media_type(), self.data.clone(), None).into(),
        ]))
    }
}

/// The bytes a message is weighed at: what it serialises to, but each picture
/// as [`WEIGHT`], whatever its file holds.
pub(crate) fn message_bytes(message: &ChatMessage) -> usize {
    let serialised = |message| serde_json::to_string(message).map_or(0, |text| text.len());
    let pictures = message.content.binaries().len();
    if pictures == 0 {
        return serialised(message);
    }
    let mut bare = message.clone();
    for part in &mut bare.content {
        if let ContentPart::Binary(binary) = part {
            binary.source = BinarySource::Base64("".into());
        }
    }
    serialised(&bare) + pictures * WEIGHT
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod tests;
