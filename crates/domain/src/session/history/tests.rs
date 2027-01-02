use serde_json::json;

use super::*;

#[test]
fn compact_selects_value_json_and_deflate_tiers_without_losing_exactness() {
    let small = json!({"k": 1});
    let compacted_small = HistoryRaw::compact(small.clone());
    assert!(matches!(compacted_small.value(), Cow::Borrowed(_)));
    assert_eq!(compacted_small, small);

    let medium = json!({
        "type": "message",
        "id": "m-1",
        "parentId": "m-0",
        "message": {"role": "user", "content": "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz"}
    });
    let compacted_medium = HistoryRaw::compact(medium.clone());
    assert!(matches!(
        compacted_medium.0.as_deref(),
        Some(RawStorage::Json(_))
    ));
    assert_eq!(compacted_medium, medium);
    assert_eq!(compacted_medium, HistoryRaw::from(medium.clone()));

    let large_compressible = json!({
        "type": "message",
        "payload": "hello-world-".repeat(200),
        "neg_zero": -0.0,
        "float": 0.125,
        "u64_max": u64::MAX,
        "i64_min": i64::MIN
    });
    let mut compacted_large = HistoryRaw::compact(large_compressible.clone());
    assert!(matches!(
        compacted_large.0.as_deref(),
        Some(RawStorage::Deflate { .. })
    ));
    assert_eq!(compacted_large, large_compressible);
    assert_eq!(
        compacted_large,
        HistoryRaw::from(large_compressible.clone())
    );
    assert_eq!(
        compacted_large.value()["neg_zero"]
            .as_f64()
            .unwrap()
            .to_bits(),
        (-0.0f64).to_bits()
    );
    compacted_large.value_mut()["payload"] = Value::Null;
    assert_ne!(compacted_large, large_compressible);

    let incompressible_payload: String = {
        let mut state = 0x1234_5678_9abc_def0u64;
        (0..540)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let mut ch = b'!' + ((state >> 32) % 90) as u8;
                if ch == b'"' || ch == b'\\' {
                    ch = b'~';
                }
                ch as char
            })
            .collect()
    };
    let incompressible = json!({"blob": incompressible_payload});
    let compacted_incompressible = HistoryRaw::compact(incompressible.clone());
    assert!(matches!(
        compacted_incompressible.0.as_deref(),
        Some(RawStorage::Json(_))
    ));
    assert_eq!(compacted_incompressible, incompressible);
}

#[test]
fn deflate_tracks_exact_lengths_and_preserves_verbatim_json_on_deserialize() {
    let raw_json = format!(
        r#"{{"neg_zero": -0.0, "u64_max": {}, "text": "\u4f60", "pad": "{}"}}"#,
        u64::MAX,
        "hello-world-".repeat(200)
    );
    let parsed: HistoryRaw = serde_json::from_str(&raw_json).expect("deserialize HistoryRaw");
    assert!(matches!(
        parsed.0.as_deref(),
        Some(RawStorage::Deflate { .. })
    ));
    assert_eq!(parsed.json_len(), raw_json.len());
    assert!(parsed.resident_bytes() < parsed.json_len());

    let reencoded = serde_json::to_string(&parsed).expect("serialize HistoryRaw");
    assert_eq!(reencoded, raw_json);
    assert_eq!(
        parsed.value()["neg_zero"].as_f64().unwrap().to_bits(),
        (-0.0f64).to_bits()
    );
    assert_eq!(parsed.value()["u64_max"].as_u64(), Some(u64::MAX));
    assert_eq!(parsed.value()["text"], "你");
}
