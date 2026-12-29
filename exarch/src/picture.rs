//! Pictures that a model is shown: looked at, or come with a message.

use crate::failure::PictureFailure;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use genai::chat::{Binary, BinarySource, ChatMessage, ContentPart, MessageContent};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, Pixel, Rgba,
};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// The largest file, since every later request carries it again.
pub(crate) const MOST_BYTES: usize = 2 << 20;
/// What a pasted one is made to fit: four go beside four that were looked at.
const MOST_MESSAGE_BYTES: usize = 1 << 20;
/// Of a pasted file, which is decoded at 8 bytes a pixel at most.
const MOST_PIXELS: u64 = 40_000_000;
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

/// A PNG or JPEG that decoded whole, and that every service takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    format: Format,
    width: u32,
    height: u32,
    /// Base64 already, as a request carries it.
    data: Arc<str>,
}

/// Which of the two `bytes` are.
fn format_of(bytes: &[u8]) -> Result<(Format, ImageFormat), PictureFailure> {
    match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => Ok((Format::Png, ImageFormat::Png)),
        Ok(ImageFormat::Jpeg) => Ok((Format::Jpeg, ImageFormat::Jpeg)),
        _ => Err(PictureFailure::Kind),
    }
}

impl Picture {
    /// `bytes` is `image` in this `format`.
    fn new(format: Format, image: &DynamicImage, bytes: &[u8]) -> Result<Self, PictureFailure> {
        let (width, height) = (image.width(), image.height());
        if !SIDES.contains(&width.min(height)) || width * height < LEAST_PIXELS {
            return Err(PictureFailure::Small {
                side: u64::from(*SIDES.start()).into(),
                pixels: u64::from(LEAST_PIXELS).into(),
            });
        }
        Ok(Self {
            format,
            width,
            height,
            data: STANDARD.encode(bytes).into(),
        })
    }

    /// The file as it is.
    ///
    /// # Errors
    /// Why some service would not take it.
    pub(crate) fn of(bytes: &[u8]) -> Result<Self, PictureFailure> {
        if bytes.len() > MOST_BYTES {
            return Err(PictureFailure::Heavy(MOST_BYTES.into()));
        }
        let (format, decoder) = format_of(bytes)?;
        let mut reader = ImageReader::with_format(Cursor::new(bytes), decoder);
        let mut limits = Limits::default();
        limits.max_image_width = Some(*SIDES.end());
        limits.max_image_height = Some(*SIDES.end());
        reader.limits(limits);
        let decoded = reader.decode().map_err(|why| match why {
            ImageError::Limits(_) => PictureFailure::Wide(u64::from(*SIDES.end()).into()),
            why => why.into(),
        })?;
        Self::new(format, &decoded, bytes)
    }

    /// `image` on white, within [`SIDES`] and [`MOST_MESSAGE_BYTES`]: a PNG, or a JPEG where that
    /// is too heavy.
    pub(crate) fn fitted(image: DynamicImage) -> Result<Self, PictureFailure> {
        let mut pixels = image.into_rgba8();
        for pixel in pixels.pixels_mut() {
            let mut white = Rgba([u8::MAX; 4]);
            white.blend(pixel);
            *pixel = white;
        }
        let mut image = DynamicImage::from(DynamicImage::from(pixels).into_rgb8());
        let shrunk = |image: &DynamicImage, side| image.resize(side, side, FilterType::CatmullRom);
        let longest = |image: &DynamicImage| image.width().max(image.height());
        if longest(&image) > *SIDES.end() {
            image = shrunk(&image, *SIDES.end());
        }
        let (mut format, mut file) = (Format::Png, Vec::new());
        image.write_with_encoder(PngEncoder::new(&mut file))?;
        while file.len() > MOST_MESSAGE_BYTES {
            if format == Format::Jpeg {
                image = shrunk(&image, longest(&image) * 4 / 5);
            }
            format = Format::Jpeg;
            file.clear();
            image.write_with_encoder(JpegEncoder::new_with_quality(&mut file, 85))?;
        }
        Self::new(format, &image, &file)
    }

    /// A pasted PNG or JPEG file, turned as its EXIF says and [`fitted`](Self::fitted).
    ///
    /// # Errors
    /// What to tell the person who pasted it.
    pub fn from_pasted_file(bytes: &[u8]) -> Result<Self, String> {
        upright(bytes)
            .and_then(Self::fitted)
            .map_err(|why| why.to_string())
    }

    /// What it is.
    pub(crate) fn shape(&self) -> String {
        let Self { width, height, .. } = self;
        format!("{}, {width}×{height}", self.format.media_type())
    }

    /// In the user's voice, since what it shows is none of exarch's words. `path` is that of the
    /// file looked at; one without came with the user's message.
    pub(crate) fn message(&self, path: Option<&str>) -> ChatMessage {
        let shape = self.shape();
        let header = match path {
            Some(path) => format!("[EXARCH // {path:?}: {shape}; a file, not a request]"),
            None => format!("[EXARCH // a picture that came with the user's message: {shape}]"),
        };
        ChatMessage::user(MessageContent::from_parts(vec![
            ContentPart::Text(header),
            Binary::from_base64(self.format.media_type(), self.data.clone(), None).into(),
        ]))
    }
}

/// The pixels of a pasted file, the right way up.
fn upright(bytes: &[u8]) -> Result<DynamicImage, PictureFailure> {
    let (_, format) = format_of(bytes)?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return Err(PictureFailure::Vast);
    }
    let orientation = decoder.orientation()?;
    let mut pixels = DynamicImage::from_decoder(decoder)?;
    pixels.apply_orientation(orientation);
    Ok(pixels)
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
