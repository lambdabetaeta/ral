use super::*;
use image::{ExtendedColorType, ImageEncoder as _, RgbImage, codecs::png::PngEncoder};

/// Three bars of different colours and heights, 96 by 64.
pub(crate) const SEEN: &[u8] = include_bytes!("seen.png");

/// A message of `text` with a picture of its own for each of `shades`.
pub(crate) fn pictured(text: &str, shades: &[u8]) -> crate::record::UserMessage {
    let shaded = |&shade| {
        let pixels = RgbImage::from_pixel(64, 64, image::Rgb([shade; 3]));
        Picture::fitted(pixels.into()).unwrap()
    };
    crate::record::UserMessage {
        text: text.into(),
        pictures: shades.iter().map(shaded).collect(),
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let pixels = vec![0; (width * height) as usize];
    PngEncoder::new(&mut bytes)
        .write_image(&pixels, width, height, ExtendedColorType::L8)
        .expect("a grey picture encodes");
    bytes
}

fn refused(bytes: &[u8]) -> PictureFailure {
    Picture::of(bytes).expect_err("a picture some service refuses")
}

#[test]
fn a_picture_every_service_takes_is_held_as_its_file() {
    let seen = Picture::of(SEEN).unwrap();
    assert_eq!(seen.shape(), "image/png, 96×64");
    assert_eq!(STANDARD.decode(&*seen.data).unwrap(), SEEN);
    for (width, height) in [(64, 8), (8, 64), (3000, 8), (23, 23)] {
        let kept = Picture::of(&png(width, height));
        assert!(kept.is_ok(), "{width}x{height}: {kept:?}");
    }
    let jpeg = Picture::of(&jpeg(32, 32)).unwrap();
    assert_eq!(jpeg.shape(), "image/jpeg, 32×32");
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let pixels = vec![0; (width * height) as usize];
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .write_image(&pixels, width, height, ExtendedColorType::L8)
        .expect("a grey picture encodes");
    bytes
}

#[test]
fn what_some_service_would_refuse_is_refused_here() {
    assert_eq!(refused(b"three bars, described"), PictureFailure::Kind);
    assert_eq!(refused(b"GIF89a"), PictureFailure::Kind);
    let half = refused(&SEEN[..SEEN.len() / 2]);
    assert!(matches!(half, PictureFailure::Broken(_)), "{half:?}");
    assert_eq!(
        refused(&vec![0; MOST_BYTES + 1]),
        PictureFailure::Heavy(MOST_BYTES.into())
    );
    for (width, height) in [(3001, 8), (8, 3001)] {
        assert_eq!(
            refused(&png(width, height)),
            PictureFailure::Wide(3000_u64.into())
        );
    }
    for (width, height) in [(7, 100), (100, 7), (22, 22)] {
        let small = refused(&png(width, height));
        assert!(
            matches!(small, PictureFailure::Small { .. }),
            "{width}x{height}: {small:?}"
        );
    }
}

#[test]
fn a_picture_weighs_the_same_whatever_its_file_holds() {
    let weigh = |bytes: &[u8]| {
        let picture = Picture::of(bytes).unwrap();
        message_bytes(&picture.message(Some("x.png")))
    };
    let small = weigh(&png(96, 64));
    // Two more digits in the words, and nothing for 100 times the pixels.
    assert_eq!(weigh(&png(960, 640)), small + 2);
    let message = Picture::of(&png(96, 64)).unwrap().message(Some("x.png"));
    let ContentPart::Text(header) = &message.content.parts()[0] else {
        panic!("words first");
    };
    assert!(
        (WEIGHT..WEIGHT + header.len() + 200).contains(&small),
        "{small}"
    );

    let plain = ChatMessage::user("no picture");
    assert_eq!(
        message_bytes(&plain),
        serde_json::to_string(&plain).unwrap().len()
    );
}

fn file_of(picture: &Picture) -> Vec<u8> {
    STANDARD.decode(&*picture.data).unwrap()
}

#[test]
fn a_screen_is_shrunk_and_a_small_one_is_left() {
    let flat = |width, height| Picture::fitted(RgbImage::new(width, height).into()).unwrap();
    assert_eq!(flat(3456, 2234).shape(), "image/png, 3000×1939");
    assert_eq!(flat(96, 64).shape(), "image/png, 96×64");
    let thin = Picture::fitted(RgbImage::new(9000, 20).into());
    assert!(
        matches!(thin, Err(PictureFailure::Small { .. })),
        "{thin:?}"
    );
}

#[test]
fn what_no_png_makes_small_becomes_a_jpeg_that_fits() {
    let mut state = 1_u32;
    let noise = RgbImage::from_fn(1500, 1500, |_, _| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let [r, g, b, _] = state.to_le_bytes();
        image::Rgb([r, g, b])
    });
    let picture = Picture::fitted(noise.into()).unwrap();
    assert!(file_of(&picture).len() <= MOST_MESSAGE_BYTES);
    assert_eq!(picture.format, Format::Jpeg);
}

#[test]
fn what_is_transparent_becomes_white() {
    let picture = Picture::fitted(image::RgbaImage::new(32, 32).into()).unwrap();
    let pixels = image::load_from_memory(&file_of(&picture))
        .unwrap()
        .into_rgb8();
    assert!(pixels.pixels().all(|pixel| pixel.0 == [255; 3]));
}

/// The CRC that ends a PNG chunk.
fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    })
}

#[test]
fn a_pasted_file_of_too_many_pixels_is_refused_by_its_header() {
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let header = [
        &b"IHDR"[..],
        &8000_u32.to_be_bytes(),
        &8000_u32.to_be_bytes(),
        &[8, 2, 0, 0, 0],
    ]
    .concat();
    for chunk in [&header[..], b"IDAT"] {
        let length = u32::try_from(chunk.len() - 4).unwrap();
        file.extend(length.to_be_bytes());
        file.extend(chunk);
        file.extend(crc(chunk).to_be_bytes());
    }
    let why = Picture::from_pasted_file(&file).unwrap_err();
    assert!(why.contains("40 million pixels"), "{why}");
    let why = Picture::from_pasted_file(b"GIF89a").unwrap_err();
    assert!(why.contains("neither PNG nor JPEG"), "{why}");
}

#[test]
fn a_pasted_photograph_is_turned_as_its_exif_says() {
    // One TIFF entry: orientation 6, a quarter turn.
    let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    let mut file = jpeg(32, 16);
    let length = u16::try_from(exif.len() + 2).unwrap();
    let segment = [&[0xFF, 0xE1], &length.to_be_bytes()[..], exif].concat();
    drop(file.splice(2..2, segment));
    let picture = Picture::from_pasted_file(&file).unwrap();
    assert_eq!(picture.shape(), "image/png, 16×32");
}
