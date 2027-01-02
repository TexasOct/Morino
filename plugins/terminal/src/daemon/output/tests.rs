use super::*;

#[test]
fn fragmented_output_and_metadata_stay_bounded_without_skipping_bytes() {
    let mut queue = VecDeque::new();
    let end = u64::from(OUTPUT_WINDOW_BYTES);
    let mut offset = 0;
    while offset < end {
        let count = (end - offset).min(509) as usize;
        enqueue_output(
            &mut queue,
            OutputEvent::Data {
                generation: 1,
                offset,
                bytes: vec![(offset % 251) as u8; count],
            },
        );
        enqueue_output(
            &mut queue,
            OutputEvent::Metadata(Box::new(WirePtyOutputMetadata {
                schema: WIRE_SCHEMA_VERSION,
                status: WirePtyStatus::Exited {
                    code: offset as u32,
                },
                program_status: None,
                agent: None,
                focus_owned: true,
                size: None,
            })),
        );
        offset += count as u64;
    }
    enqueue_output(&mut queue, OutputEvent::End);

    assert_eq!(
        queue.len(),
        OUTPUT_WINDOW_BYTES as usize / OUTPUT_DATA_BYTES + 2
    );
    assert!(matches!(queue.pop_back(), Some(OutputEvent::End)));
    let last_offset = (end - 1) / 509 * 509;
    assert!(matches!(
        queue.pop_back(),
        Some(OutputEvent::Metadata(metadata))
            if matches!(metadata.status, WirePtyStatus::Exited { code } if u64::from(code) == last_offset)
    ));
    let mut cursor = 0;
    for message in queue {
        let OutputEvent::Data {
            generation: 1,
            offset,
            bytes,
        } = message
        else {
            panic!("expected a queued PTY data event");
        };
        assert_eq!(offset, cursor);
        for byte in bytes {
            assert_eq!(byte, ((cursor / 509 * 509) % 251) as u8);
            cursor += 1;
        }
    }
    assert_eq!(cursor, end);
}
