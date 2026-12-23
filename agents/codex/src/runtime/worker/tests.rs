//! Wire cancellation cannot discard unrelated or partially written JSONL frames.
use std::collections::VecDeque;

use serde_json::json;

use super::{PendingWrite, StderrTail, withdraw_server_reply};

#[test]
fn server_resolution_withdraws_only_unwritten_exact_native_id() {
    for offset in [0, 1] {
        let mut writes: VecDeque<_> = [Some(json!(99)), None, Some(json!("99")), Some(json!(99))]
            .into_iter()
            .map(|server_request| PendingWrite {
                bytes: vec![b'x'; 4],
                server_request,
            })
            .collect();
        let mut bytes = 16 - offset;
        withdraw_server_reply(&mut writes, offset, &mut bytes, &json!(99));
        assert_eq!(writes.len(), if offset == 0 { 2 } else { 3 });
        assert_eq!(bytes, if offset == 0 { 8 } else { 11 });
        assert!(
            writes
                .iter()
                .any(|write| write.server_request == Some(json!("99")))
        );
        assert!(writes.iter().any(|write| write.server_request.is_none()));
        withdraw_server_reply(&mut writes, offset, &mut bytes, &json!(99));
        assert_eq!(bytes, if offset == 0 { 8 } else { 11 });
    }
}

#[test]
fn stderr_tail_evicts_old_bytes_across_reads() {
    let mut tail = StderrTail::default();
    for _ in 0..3 {
        tail.push(&[b'x'; 4096]);
    }
    tail.push(b"end");
    assert_eq!(tail.0.len(), 8192);
    assert!(tail.0.make_contiguous().ends_with(b"end"));
}
