//! A bounded source-order page, never a complete-history or execution claim.
use octarium_api::SessionHistoryPage;
use octarium_domain::session::history::HistoryPageContinuity;
use serde::{Deserialize, Serialize};

use super::{BorrowedSessionEntries, WireSessionEntry};
use crate::{
    error::WireBackendError,
    ids::{BorrowedServiceId, BorrowedSessionKey, WireServiceId, WireSessionKey},
};

/// Advertises support for opt-in history reads that never fall back to EOF.
pub const FEATURE_HISTORY_PAGE_STRICT_ANCHOR: &str = "session.history_page.strict_anchor.v1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSessionHistoryPage {
    pub session: WireSessionKey,
    pub service: WireServiceId,
    pub incarnation: u64,
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuity: Option<HistoryPageContinuity>,
    pub entries: Vec<WireSessionEntry>,
    pub next_older: Option<String>,
    pub source_bytes: u64,
    pub scanned_bytes: u64,
}
impl From<&SessionHistoryPage> for WireSessionHistoryPage {
    fn from(value: &SessionHistoryPage) -> Self {
        Self {
            session: (&value.session).into(),
            service: (&value.service).into(),
            incarnation: value.incarnation,
            view: value.view.clone(),
            continuity: value.continuity.clone(),
            entries: value.entries.iter().map(Into::into).collect(),
            next_older: value.next_older.clone(),
            source_bytes: value.source_bytes,
            scanned_bytes: value.scanned_bytes,
        }
    }
}
impl TryFrom<WireSessionHistoryPage> for SessionHistoryPage {
    type Error = WireBackendError;
    fn try_from(value: WireSessionHistoryPage) -> Result<Self, Self::Error> {
        let session = value.session.to_api()?;
        let service = value.service.to_api()?;
        service
            .validate_workspace(&session.workspace)
            .map_err(|_| {
                WireBackendError::invalid("history page service does not own its workspace")
            })?;
        if value.view.len() > 128
            || value
                .next_older
                .as_ref()
                .is_some_and(|token| token.len() > 128)
            || value.entries.len() > 512
            || value
                .continuity
                .as_ref()
                .is_some_and(|continuity| !continuity.is_valid_for(value.entries.len()))
        {
            return Err(WireBackendError::invalid("history page exceeds its limits"));
        }
        Ok(Self {
            session,
            service,
            incarnation: value.incarnation,
            view: value.view,
            continuity: value.continuity,
            entries: value.entries.into_iter().map(Into::into).collect(),
            next_older: value.next_older,
            source_bytes: value.source_bytes,
            scanned_bytes: value.scanned_bytes,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedSessionHistoryPage<'a> {
    session: BorrowedSessionKey<'a>,
    service: BorrowedServiceId<'a>,
    incarnation: u64,
    view: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    continuity: Option<&'a HistoryPageContinuity>,
    entries: BorrowedSessionEntries<'a>,
    next_older: Option<&'a str>,
    source_bytes: u64,
    scanned_bytes: u64,
}

impl<'a> From<&'a SessionHistoryPage> for BorrowedSessionHistoryPage<'a> {
    fn from(value: &'a SessionHistoryPage) -> Self {
        Self {
            session: (&value.session).into(),
            service: (&value.service).into(),
            incarnation: value.incarnation,
            view: value.view.as_str(),
            continuity: value.continuity.as_ref(),
            entries: BorrowedSessionEntries(&value.entries),
            next_older: value.next_older.as_deref(),
            source_bytes: value.source_bytes,
            scanned_bytes: value.scanned_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn page() -> WireSessionHistoryPage {
        let backend = BackendId::parse("pages").unwrap();
        let value = SessionHistoryPage {
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend: backend.clone(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new("saved"),
            },
            service: ServiceId { backend, epoch: 71 },
            incarnation: 9,
            view: "opaque-view".into(),
            entries: Vec::new(),
            next_older: Some("opaque-older".into()),
            continuity: None,
            source_bytes: 12,
            scanned_bytes: 4096,
        };
        (&value).into()
    }

    #[test]
    fn page_result_roundtrips_service_and_continuation_fences() {
        let wire = page();
        let bytes = serde_json::to_vec(&wire).unwrap();
        let decoded: WireSessionHistoryPage = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, wire);
        let api = SessionHistoryPage::try_from(decoded).unwrap();
        assert_eq!(api.service.epoch, 71);
        assert_eq!(api.incarnation, 9);
        assert_eq!(api.view, "opaque-view");
        assert_eq!(api.next_older.as_deref(), Some("opaque-older"));
        assert_eq!(api.source_bytes, 12);
        assert_eq!(api.scanned_bytes, 4096);
        assert_eq!(WireSessionHistoryPage::from(&api), wire);
    }

    #[test]
    fn history_page_preserves_raw_metadata_from_legacy_json() {
        let original = r#"{"z": -0.0, "id": 18446744073709551615, "text": "\u4f60"}"#;
        let mut page_json = serde_json::to_value(page()).unwrap();
        page_json["entries"] = serde_json::json!([{
            "meta": {"id": "entry", "parent_id": null, "timestamp": null, "raw": "RAW"},
            "kind": "Usage"
        }]);
        let bytes = page_json.to_string().replace("\"RAW\"", original);

        let wire: WireSessionHistoryPage = serde_json::from_str(&bytes).unwrap();
        let api = SessionHistoryPage::try_from(wire).unwrap();
        assert_eq!(api.entries[0].meta.raw.value()["text"], "你");
        assert_eq!(
            api.entries[0].meta.raw.value()["id"].as_u64(),
            Some(u64::MAX)
        );
        let owned = serde_json::to_string(&WireSessionHistoryPage::from(&api)).unwrap();
        let borrowed = serde_json::to_string(&BorrowedSessionHistoryPage::from(&api)).unwrap();
        for output in [owned, borrowed] {
            assert!(output.contains(original), "original JSON was rewritten");
        }
    }

    #[test]
    fn history_result_reads_metadata_even_when_the_tag_follows_the_value() {
        use crate::catalog::WireQueryResult;

        let mut page_json = serde_json::to_value(page()).unwrap();
        page_json["entries"] = serde_json::json!([{
            "meta": {
                "id": "entry", "parent_id": null, "timestamp": null,
                "canonical_kind": "unknown", "raw": {"text": "你"}
            },
            "kind": "Usage"
        }]);
        let frame = format!(r#"{{"value":{page_json},"kind":"session_history_page"}}"#);
        let decoded: WireQueryResult = serde_json::from_str(&frame).unwrap();
        let expected = serde_json::json!({"kind": "session_history_page", "value": page_json});
        assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
        let decoded: WireQueryResult = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
    }

    #[test]
    fn history_metadata_roundtrips_a_float_from_a_buffered_result() {
        use crate::conversation::WireEntryMetadata;

        let number = f64::from_bits(0x7800_fec1_8e28_0768);
        let original = serde_json::json!({
            "id": null, "parent_id": null, "timestamp": null,
            "canonical_kind": "unknown", "raw": {"number": number}
        });
        let wire: WireEntryMetadata = serde_json::from_value(original.clone()).unwrap();
        let meta = octarium_domain::session::history::EntryMeta::from(wire);

        assert_eq!(
            meta.raw.value()["number"].as_f64().unwrap().to_bits(),
            number.to_bits()
        );
        assert_eq!(
            serde_json::to_value(WireEntryMetadata::from(&meta)).unwrap(),
            original
        );
    }

    #[test]
    fn history_metadata_rejects_json_that_cannot_be_inspected() {
        let meta = r#"{"id":null,"parent_id":null,"timestamp":null,"raw":RAW}"#;
        let overly_nested = format!("{}null{}", "[".repeat(130), "]".repeat(130));
        for bad in [
            "1e999",
            r#"{"\uD800":true}"#,
            r#"[{"$serde_json::private::RawValue":true}]"#,
            &overly_nested,
        ] {
            let input = meta.replace("RAW", bad);
            assert!(serde_json::from_str::<super::super::WireEntryMetadata>(&input).is_err());
        }
    }

    #[test]
    fn continuity_is_optional_bounded_and_preserved_on_both_encoding_paths() {
        let legacy = serde_json::to_value(page()).unwrap();
        assert!(legacy.get("continuity").is_none());
        let mut api = SessionHistoryPage::try_from(
            serde_json::from_value::<WireSessionHistoryPage>(legacy).unwrap(),
        )
        .unwrap();
        assert_eq!(api.continuity, None);
        api.entries
            .push(octarium_domain::session::history::SessionEntry {
                meta: octarium_domain::session::history::EntryMeta::without_raw(
                    Some("e0".into()),
                    None,
                    None,
                ),
                kind: octarium_domain::session::history::SessionEntryKind::Usage,
            });
        api.continuity = Some(HistoryPageContinuity {
            certified_entries: vec![0],
        });
        let owned = serde_json::to_value(WireSessionHistoryPage::from(&api)).unwrap();
        let borrowed = serde_json::to_value(BorrowedSessionHistoryPage::from(&api)).unwrap();
        assert_eq!(owned, borrowed);
        let decoded = serde_json::from_value::<WireSessionHistoryPage>(borrowed).unwrap();
        assert_eq!(
            SessionHistoryPage::try_from(decoded).unwrap().continuity,
            api.continuity
        );
        for invalid in [vec![1], vec![0, 0], vec![1, 0]] {
            let mut bad = WireSessionHistoryPage::from(&api);
            bad.continuity = Some(HistoryPageContinuity {
                certified_entries: invalid.clone(),
            });
            assert!(
                SessionHistoryPage::try_from(bad).is_err(),
                "accepted {invalid:?}"
            );
        }
    }

    #[test]
    fn expanded_page_boundary_is_accepted_but_not_one_extra_entry() {
        use crate::conversation::{
            WireCanonicalEntryKind, WireEntryMetadata, WireSessionEntry, WireSessionEntryKind,
        };
        let mut value = page();
        value.source_bytes = 9 * 1024 * 1024;
        value.scanned_bytes = 16 * 1024 * 1024;
        value.entries = (0..512)
            .map(|id| WireSessionEntry {
                meta: WireEntryMetadata {
                    id: Some(id.to_string()),
                    parent_id: None,
                    timestamp: None,
                    raw: serde_json::Value::Null.into(),
                    canonical_kind: WireCanonicalEntryKind::Unknown,
                },
                kind: WireSessionEntryKind::Usage,
            })
            .collect();
        assert_eq!(
            SessionHistoryPage::try_from(value.clone())
                .unwrap()
                .entries
                .len(),
            512
        );
        value.entries.push(value.entries[0].clone());
        assert!(SessionHistoryPage::try_from(value).is_err());
    }

    #[test]
    fn foreign_service_and_oversized_page_metadata_are_refused() {
        let mut foreign = page();
        foreign.service = (&ServiceId {
            backend: BackendId::parse("other").unwrap(),
            epoch: 71,
        })
            .into();
        assert!(SessionHistoryPage::try_from(foreign).is_err());
        for field in ["view", "next"] {
            let mut value = page();
            match field {
                "view" => value.view = "x".repeat(129),
                "next" => value.next_older = Some("x".repeat(129)),
                _ => unreachable!(),
            }
            assert!(
                SessionHistoryPage::try_from(value).is_err(),
                "accepted {field}"
            );
        }
    }
}
