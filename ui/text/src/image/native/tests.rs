use super::{
    super::{RESIDENT_BUDGET, tests::TEST_LOCK},
    *,
};

mod mounted;

#[test]
fn native_transport_reencodes_only_admitted_static_rgba_and_holds_reservation() {
    let _lock = TEST_LOCK.lock().unwrap();
    let pool = super::super::tests::pool(RESIDENT_BUDGET);
    let decoded = super::super::decode_reserved(
        &super::super::tests::png(2, 2),
        Resolution::Thumbnail,
        pool.reserve(16).unwrap(),
    )
    .unwrap();
    let native = encode(decoded).unwrap();
    assert_eq!(pool.bytes.load(std::sync::atomic::Ordering::Relaxed), 16);
    let png = base64::engine::general_purpose::STANDARD
        .decode(native.uri.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    let raster = image::load_from_memory(&png).unwrap().into_rgba8();
    assert_eq!((raster.width(), raster.height()), (2, 2));
    assert_eq!(&raster.as_raw()[..4], &[10, 20, 30, 255]);
    // A native event listener's clone must keep the reservation even when the
    // state Arc disappears. This is the lease captured by native_image.
    let native = Arc::new(native);
    let listener = native.clone();
    drop(native);
    assert_eq!(pool.bytes.load(std::sync::atomic::Ordering::Relaxed), 16);
    drop(listener);
    assert_eq!(pool.bytes.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn native_png_encode_retains_global_permit_and_bounded_transport() {
    let _lock = TEST_LOCK.lock().unwrap();
    let a = DecoderPermit::acquire().unwrap();
    let b = DecoderPermit::acquire().unwrap();
    let decoded =
        super::super::decode_admitted(&super::super::tests::png(2, 2), Resolution::Thumbnail, &a)
            .unwrap();
    let native = encode(decoded).unwrap();
    assert!(
        DecoderPermit::acquire().is_none(),
        "encode must not release caller's global permit"
    );
    drop(a);
    assert!(DecoderPermit::acquire().is_some());
    drop(b);
    drop(native);
    let mut png = BoundedPng(Vec::new());
    let before = png.0.len();
    assert!(png.write(&vec![0; MAX_NATIVE_PNG_BYTES + 1]).is_err());
    assert_eq!(
        png.0.len(),
        before,
        "over-limit transport is refused before growing"
    );
}
