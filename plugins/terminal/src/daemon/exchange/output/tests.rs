use std::{os::unix::net::UnixStream, time::Duration};

use octarium_transport::{DuplexTransport, FRAME_WRITE_TIMEOUT, Transport, UnixTransport};
use octarium_ui_core::ipc::{UnixHalf, output::OutputHalf};

use super::*;

#[test]
fn one_drain_writes_consumed_credit_before_input() {
    let (client, peer) = UnixStream::pair().unwrap();
    let lane = UnixTransport::from_stream(client)
        .into_lane(FRAME_WRITE_TIMEOUT)
        .unwrap();
    let mut writer = OutputHalf::from_unix_half(UnixHalf::new(lane.writer).unwrap());
    octarium_ui_core::ipc::async_runtime::io_runtime()
        .block_on(send(
            &mut writer,
            Some((3, 42)),
            Some(Input {
                sequence: 7,
                bytes: b"input".to_vec(),
            }),
        ))
        .unwrap();

    let mut peer = UnixTransport::from_stream(peer);
    let mut receive = || {
        let frame = peer.receive_timeout(Duration::from_secs(1)).unwrap();
        OutputMessage::decode(&frame).unwrap()
    };
    assert!(matches!(
        receive(),
        OutputMessage::Consumed {
            generation: 3,
            next: 42
        }
    ));
    assert!(
        matches!(receive(), OutputMessage::InputData { sequence: 7, bytes } if bytes == b"input")
    );
}
