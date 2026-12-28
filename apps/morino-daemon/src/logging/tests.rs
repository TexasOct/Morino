use morino_logging as logging;
use morino_protocol::{CodecError, FrameKind};

use super::*;

#[test]
fn inventory_is_valid() {
    logging::validate_inventory(INVENTORY).unwrap();
}

#[test]
fn subscription_inventory_is_valid() {
    logging::validate_inventory(subscription::INVENTORY).unwrap();
}

#[test]
fn combined_inventory_has_unique_events() {
    assert!(inventories_are_valid());
}

#[test]
fn lifecycle_events_encode_without_invalid_fields() {
    let logger = test_logger();
    started(4, 11, 11, 8);
    listening(4);
    connection_refused(8, 8);
    client_connected(Lane::Business);
    client_connected(Lane::PtyOutput);
    client_disconnected(Lane::Business, "end_of_stream");
    client_disconnected(Lane::PtyOutput, "end_of_stream");
    connection_failed(
        Lane::PtyOutput,
        "output",
        Some(&TransportError::WriteTimeout {
            written: 4096,
            total: 8192,
        }),
    );
    connection_failed_with_write(
        Lane::Business,
        "write_transport",
        Some(&TransportError::WriteTimeout {
            written: 0,
            total: 2379,
        }),
        "event",
        1_048_576,
        Duration::from_millis(10_000),
    );
    for reason in [
        "setup",
        "output",
        "peer_stopped_reading",
        "serialize_result",
        "encode_result",
        "writer_gone",
        "subscription_loss",
        "resync_barrier",
        "read_transport",
        "write_transport",
        "protocol",
    ] {
        connection_failed(Lane::Business, reason, None);
        connection_failed(Lane::Business, reason, Some(&TransportError::Timeout));
    }
    heartbeat_delayed();
    output_refused(OutputErrorCode::Unauthorized);
    start_failed("store_lock");
    accept_failed();
    shutdown_started();
    stopped(Duration::from_millis(1));
    shutdown_failed();
    assert_eq!(logger.health().invalid_fields(), 0);
}

#[test]
fn handshake_reasons_are_bounded_labels() {
    use morino_protocol::Refusal;

    let logger = test_logger();
    let errors = [
        HandshakeError::Transport(TransportError::Timeout),
        HandshakeError::Transport(TransportError::WriteTimeout {
            written: 12,
            total: 24,
        }),
        HandshakeError::Transport(TransportError::Backpressure),
        HandshakeError::Protocol(CodecError::UnknownKind(255)),
        HandshakeError::UnexpectedFrame {
            expected: FrameKind::Hello,
            received: FrameKind::Cancel,
        },
        HandshakeError::Refused(Refusal {
            reason: RefusalReason::Unauthorized,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }),
        HandshakeError::Refused(Refusal {
            reason: RefusalReason::Busy,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }),
        HandshakeError::Refused(Refusal {
            reason: RefusalReason::ShuttingDown,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }),
        HandshakeError::Refused(Refusal {
            reason: RefusalReason::InvalidRequest,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }),
    ];
    for error in &errors {
        handshake_failed(error);
    }
    assert_eq!(logger.health().invalid_fields(), 0);
}

fn test_logger() -> &'static Logger {
    static GUARD: OnceLock<LoggingGuard> = OnceLock::new();
    let guard = GUARD.get_or_init(|| {
        logging::start(LoggingOptions::new().with_files(false).with_stderr(false)).unwrap()
    });
    let _ = LOGGER.set(guard.logger());
    LOGGER.get().expect("test logger installed")
}
