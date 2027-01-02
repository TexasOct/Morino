use std::sync::Mutex;

use super::*;

// These semantic tests share production's one decoder counter.
pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn pool(limit: usize) -> Arc<Budget> {
    Arc::new(Budget {
        bytes: AtomicUsize::new(0),
        limit,
    })
}

pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        width,
        height,
        image::Rgba([10, 20, 30, 255]),
    ))
    .write_to(&mut out, image::ImageFormat::Png)
    .unwrap();
    out.into_inner()
}

#[test]
fn decoded_image_preserves_dimensions_and_rgba_channels() {
    let _lock = TEST_LOCK.lock().unwrap();
    let image = decode(&png(12, 6)).unwrap();
    assert_eq!((image.width(), image.height()), (12, 6));
    assert_eq!(&image.pixels()[..4], &[10, 20, 30, 255]);
    assert_eq!(image.format(), "image/png");
}

#[test]
fn corrupt_oversized_and_excessive_dimensions_are_rejected() {
    let _lock = TEST_LOCK.lock().unwrap();
    assert!(decode(b"not an image").is_err());
    assert!(decode(&vec![0; MAX_ENCODED_BYTES + 1]).is_err());
    assert!(decode(&png(32_769, 1)).is_err());
    assert!(decode(&png(4097, 4096)).is_err());
    assert!(dimensions(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
}

#[test]
fn thumbnail_is_bounded_and_full_preserves_pixels() {
    let _lock = TEST_LOCK.lock().unwrap();
    let bytes = png(1024, 256);
    // Production uses separate pools for thumbnails and full-resolution decodes.
    let thumb_pool = pool(RESIDENT_BUDGET);
    let full_pool = pool(RESIDENT_BUDGET);
    let thumb = decode_reserved(
        &bytes,
        Resolution::Thumbnail,
        thumb_pool
            .reserve(Resolution::Thumbnail.reservation())
            .unwrap(),
    )
    .unwrap();
    assert_eq!((thumb.width, thumb.height), (512, 128));
    assert_eq!(&thumb.pixels[..4], &[10, 20, 30, 255]);
    assert_eq!(thumb_pool.bytes.load(Ordering::Relaxed), 512 * 128 * 4);
    let full = decode_reserved(
        &bytes,
        Resolution::Full,
        full_pool.reserve(Resolution::Full.reservation()).unwrap(),
    )
    .unwrap();
    assert_eq!((full.width, full.height), (1024, 256));
    let full = PreparedImage(Arc::new(full));
    let weak = Arc::downgrade(&full.0);
    let clone = full.clone();
    drop(full);
    assert!(weak.upgrade().is_some());
    drop(clone);
    assert!(weak.upgrade().is_none());
    drop(thumb);
    assert_eq!(thumb_pool.bytes.load(Ordering::Relaxed), 0);
    assert_eq!(full_pool.bytes.load(Ordering::Relaxed), 0);
}

#[test]
fn small_thumbnail_never_upscales_or_exceeds_its_exact_reservation() {
    let _lock = TEST_LOCK.lock().unwrap();
    let pool = pool(16);
    let decoded =
        decode_reserved(&png(2, 2), Resolution::Thumbnail, pool.reserve(16).unwrap()).unwrap();
    assert_eq!((decoded.width, decoded.height), (2, 2));
    assert_eq!(pool.bytes.load(Ordering::Relaxed), 16);
    drop(decoded);
    assert_eq!(pool.bytes.load(Ordering::Relaxed), 0);
}

#[test]
fn budget_and_global_decoder_slots_release_on_failure_or_cancellation() {
    let _lock = TEST_LOCK.lock().unwrap();
    let pool = pool(1024);
    let first = pool.reserve(768).unwrap();
    assert!(pool.reserve(257).is_none());
    drop(first);
    let reservation = pool.reserve(1024).unwrap();
    assert!(decode_reserved(b"invalid", Resolution::Full, reservation).is_err());
    assert_eq!(pool.bytes.load(Ordering::Relaxed), 0);
    let a = DecoderPermit::acquire().unwrap();
    let b = DecoderPermit::acquire().unwrap();
    assert!(DecoderPermit::acquire().is_none());
    // Both public resolutions use this same global counter.
    assert!(prepare(&png(2, 2), Resolution::Thumbnail).is_err());
    assert!(prepare(&png(2, 2), Resolution::Full).is_err());
    drop(a);
    assert!(DecoderPermit::acquire().is_some());
    drop(b);
    assert_eq!(DECODERS.load(Ordering::Relaxed), 0);
    assert!(!Arc::ptr_eq(
        &budget(Resolution::Thumbnail),
        &budget(Resolution::Full)
    ));
}

#[test]
fn animations_decode_only_one_frame_and_rejected_inputs_release_budget() {
    let _lock = TEST_LOCK.lock().unwrap();
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder
                .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
                    2,
                    2,
                    image::Rgba(color),
                )))
                .unwrap();
        }
    }
    let pool = pool(RESIDENT_BUDGET);
    let decoded = decode_reserved(
        &bytes,
        Resolution::Full,
        pool.reserve(Resolution::Full.reservation()).unwrap(),
    )
    .unwrap();
    assert_eq!(decoded.pixels.len(), 2 * 2 * 4);
    assert_eq!(&decoded.pixels[..4], &[255, 0, 0, 255]);
    drop(decoded);
    assert!(
        decode_reserved(
            &vec![0; MAX_ENCODED_BYTES + 1],
            Resolution::Thumbnail,
            pool.reserve(Resolution::Thumbnail.reservation()).unwrap()
        )
        .is_err()
    );
    assert_eq!(pool.bytes.load(Ordering::Relaxed), 0);
}

#[test]
fn jpeg_orientation_is_applied_before_thumbnail_and_full_decode() {
    let _lock = TEST_LOCK.lock().unwrap();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::from_pixel(6, 2, image::Rgb([10, 20, 30])))
        .unwrap();
    // EXIF little-endian TIFF IFD: orientation SHORT = 6 (rotate 90 CW).
    let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let mut bytes = jpeg[..2].to_vec();
    bytes.extend_from_slice(&[0xff, 0xe1]);
    bytes.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    bytes.extend_from_slice(exif);
    bytes.extend_from_slice(&jpeg[2..]);
    let thumb = prepare(&bytes, Resolution::Thumbnail).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (2, 6));
    drop(thumb);
    let full = decode(&bytes).unwrap();
    assert_eq!((full.width(), full.height()), (2, 6));
}
