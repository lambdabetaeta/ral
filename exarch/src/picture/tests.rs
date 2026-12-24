use super::*;
use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};

/// Three bars of different colours and heights, 96 by 64.
pub(crate) const SEEN: &[u8] = include_bytes!("seen.png");

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let pixels = vec![0; (width * height) as usize];
    PngEncoder::new(&mut bytes)
        .write_image(&pixels, width, height, ExtendedColorType::L8)
        .expect("a grey picture encodes");
    bytes
}

fn refused(bytes: &[u8]) -> PictureFailure {
    Picture::of("x.png".into(), bytes).expect_err("a picture some service refuses")
}

#[test]
fn a_picture_every_service_takes_is_held_as_its_file() {
    let seen = Picture::of("seen.png".into(), SEEN).unwrap();
    assert_eq!(seen.shape(), "image/png, 96×64");
    assert_eq!(STANDARD.decode(&*seen.data).unwrap(), SEEN);
    for (width, height) in [(64, 8), (8, 64), (3000, 8), (23, 23)] {
        let kept = Picture::of("x.png".into(), &png(width, height));
        assert!(kept.is_ok(), "{width}x{height}: {kept:?}");
    }
    let jpeg = Picture::of("x.jpg".into(), &jpeg(32, 32)).unwrap();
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
        let picture = Picture::of("x.png".into(), bytes).unwrap();
        message_bytes(&picture.message())
    };
    let small = weigh(&png(96, 64));
    // Two more digits in the words, and nothing for 100 times the pixels.
    assert_eq!(weigh(&png(960, 640)), small + 2);
    let message = Picture::of("x.png".into(), &png(96, 64)).unwrap().message();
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
