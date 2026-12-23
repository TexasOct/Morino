//! Const key derivation and typed-registry validation.

use std::collections::HashSet;

use super::{MessageId, key};
use crate::test_support::validate_keys;

// Exercise acronym collisions that ordinary Rust naming conventions avoid.
#[allow(clippy::upper_case_acronyms)]
mod conversion_fixture {
    use super::key;
    messages! { HttpURLValue, URL2Value, Utf8, FileFilenameNotUtf8, Http, HTTP }
}

#[test]
fn static_keys_work_in_const_context_and_preserve_acronyms_and_digits() {
    use conversion_fixture::MessageId;
    const KEY: &str = MessageId::FileFilenameNotUtf8.key();
    const KEYS: [&str; 4] = [
        MessageId::HttpURLValue.key(),
        MessageId::URL2Value.key(),
        MessageId::Utf8.key(),
        MessageId::FileFilenameNotUtf8.key(),
    ];
    assert_eq!(KEY, "file-filename-not-utf8");
    assert_eq!(KEYS, ["http-url-value", "url2-value", "utf8", KEY]);
    assert_eq!(
        MessageId::ALL,
        &[
            MessageId::HttpURLValue,
            MessageId::URL2Value,
            MessageId::Utf8,
            MessageId::FileFilenameNotUtf8,
            MessageId::Http,
            MessageId::HTTP,
        ]
    );
    assert!(
        validate_keys(&[MessageId::Http.key(), MessageId::HTTP.key()])
            .unwrap_err()
            .contains("duplicate registry key: http")
    );
}

#[test]
fn rejects_identifiers_outside_ascii_pascal_case_policy() {
    for name in [
        "",
        "sample",
        "1Sample",
        "Sample_Key",
        "Sample-Key",
        "Sämple",
        "r#Sample",
    ] {
        assert!(
            std::panic::catch_unwind(|| key::len(name)).is_err(),
            "{name:?}"
        );
    }
    assert!(std::panic::catch_unwind(|| key::bytes::<1>("Sample")).is_err());
}

#[test]
fn registry_keys_are_unique_and_semantic() {
    let mut variants = HashSet::new();
    for id in MessageId::ALL {
        assert!(variants.insert(*id), "duplicate enum value: {id:?}");
    }
    validate_keys(&MessageId::ALL.iter().map(|id| id.key()).collect::<Vec<_>>())
        .expect("valid typed registry");
}

#[test]
fn rejects_empty_duplicate_and_invalid_keys() {
    assert!(validate_keys(&[]).is_err());
    assert!(
        validate_keys(&["sample", "sample"])
            .unwrap_err()
            .contains("duplicate")
    );
    for key in [
        "",
        "Sample",
        "sample_key",
        "sample--key",
        "-sample",
        "sample-",
        "1sample",
        "sämple",
    ] {
        assert!(validate_keys(&[key]).is_err(), "{key:?}");
    }
    assert!(validate_keys(&["sample-key2"]).is_ok());
}
