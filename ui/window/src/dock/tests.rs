use super::*;

#[test]
fn body_fills_the_tile_below_its_header_and_clamps_small_tiles() {
    let [x, y, width, height] = body_bounds([17.0, 29.0, 800.0, 600.0]);
    assert_eq!((x, y), (17.0, 29.0 + dimension::PANE_HEADER));
    assert_eq!((x + width, y + height), (817.0, 629.0));
    assert_eq!(body_bounds([17.0, 29.0, 1.0, 1.0])[2..], [1.0, 0.0]);
}
