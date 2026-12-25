mod payload;
mod resync;
mod writer;

use morino_protocol::{FrameHeader, FrameKind, HEADER_BYTES};

fn decoded(bytes: &[u8]) -> (FrameKind, Vec<u8>) {
    let header = FrameHeader::decode(&bytes[..HEADER_BYTES]).expect("a frame header");
    (header.kind, bytes[HEADER_BYTES..].to_vec())
}
