//! Bounded owner-only notification journal separate from S2 identity shards.
//!
//! Stores daemon-owned notification records and forward-compatible mobile push
//! registrations in `<notifications_dir>/notifications-v1.json`. Failure to
//! open, read, or write this journal degrades notification persistence without
//! blocking daemon startup or business execution.

use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use morino_domain::notification::{
    NotificationDisposition, NotificationId, NotificationRecord, PushRegistration,
};
use morino_paths::private::ensure_private_directory;
use serde::{Deserialize, Serialize};

use crate::persistence::base::atomic::write_atomic_private;

pub const NOTIFICATION_JOURNAL_FILE_NAME: &str = "notifications-v1.json";
pub const NOTIFICATION_JOURNAL_SCHEMA_VERSION: u32 = 1;
pub const MAX_NOTIFICATION_JOURNAL_BYTES: usize = 1024 * 1024;
pub const MAX_RETAINED_RECORDS: usize = 200;
pub const MAX_UNRESOLVED_TASKS: usize = 256;
pub const RETENTION_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Persisted notification journal document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationJournalDocument {
    pub schema_version: u32,
    pub backend_id: String,
    pub next_seq: u64,
    pub records: Vec<NotificationRecord>,
    #[serde(default)]
    pub push_registrations: Vec<PushRegistration>,
}

impl NotificationJournalDocument {
    pub fn empty(backend_id: String) -> Self {
        Self {
            schema_version: NOTIFICATION_JOURNAL_SCHEMA_VERSION,
            backend_id,
            next_seq: 1,
            records: Vec::new(),
            push_registrations: Vec::new(),
        }
    }
}

/// Owner-only atomic JSON journal for daemon notification state.
#[derive(Clone, Debug)]
pub struct NotificationJournal {
    path: PathBuf,
    backend_id: String,
}

impl NotificationJournal {
    pub fn open(dir: PathBuf, backend_id: String) -> Result<Self, String> {
        ensure_private_directory(&dir).map_err(|err| err.to_string())?;
        Ok(Self {
            path: dir.join(NOTIFICATION_JOURNAL_FILE_NAME),
            backend_id,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<NotificationJournalDocument>, String> {
        let meta = match fs::symlink_metadata(&self.path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("stat notification journal: {err}")),
        };
        if !meta.file_type().is_file() {
            return Err("notification journal path is not a regular file".into());
        }
        let len = usize::try_from(meta.len())
            .map_err(|_| "notification journal size overflows usize".to_owned())?;
        if len > MAX_NOTIFICATION_JOURNAL_BYTES {
            return Err(format!(
                "notification journal exceeds maximum size ({len} > {MAX_NOTIFICATION_JOURNAL_BYTES})"
            ));
        }
        let bytes = fs::read(&self.path).map_err(|err| format!("read notification journal: {err}"))?;
        if bytes.len() > MAX_NOTIFICATION_JOURNAL_BYTES {
            return Err("notification journal exceeds maximum size".into());
        }
        let doc: NotificationJournalDocument = serde_json::from_slice(&bytes)
            .map_err(|err| format!("decode notification journal: {err}"))?;
        if doc.schema_version != NOTIFICATION_JOURNAL_SCHEMA_VERSION {
            return Err(format!(
                "unsupported notification journal schema version {}",
                doc.schema_version
            ));
        }
        if doc.backend_id != self.backend_id {
            return Err(format!(
                "notification journal backend mismatch: expected {}, got {}",
                self.backend_id, doc.backend_id
            ));
        }
        if doc.next_seq == 0 {
            return Err("notification journal next_seq must be positive".into());
        }
        Ok(Some(doc))
    }

    pub fn save(&self, doc: &NotificationJournalDocument) -> Result<(), String> {
        if doc.schema_version != NOTIFICATION_JOURNAL_SCHEMA_VERSION {
            return Err("cannot save unsupported notification journal schema version".into());
        }
        if doc.backend_id != self.backend_id {
            return Err("cannot save notification journal for a different backend".into());
        }
        let bytes = serde_json::to_vec(doc)
            .map_err(|err| format!("encode notification journal: {err}"))?;
        if bytes.len() > MAX_NOTIFICATION_JOURNAL_BYTES {
            return Err(format!(
                "encoded notification journal exceeds maximum size ({} > {MAX_NOTIFICATION_JOURNAL_BYTES})",
                bytes.len()
            ));
        }
        write_atomic_private(&self.path, &bytes)
            .map_err(|err| format!("write notification journal: {err}"))
    }
}

/// Applies retention bounds: unresolved Tasks are kept up to
/// [`MAX_UNRESOLVED_TASKS`]; resolved records and Events are bounded by both
/// [`RETENTION_WINDOW_MS`] and [`MAX_RETAINED_RECORDS`]. Returns pruned IDs.
pub fn prune_records(records: &mut Vec<NotificationRecord>, now_ms: u64) -> Vec<NotificationId> {
    let mut unresolved_tasks: Vec<usize> = Vec::new();
    let mut others: Vec<usize> = Vec::new();
    for (idx, record) in records.iter().enumerate() {
        if record.disposition == NotificationDisposition::Task && !record.is_resolved() {
            unresolved_tasks.push(idx);
        } else {
            others.push(idx);
        }
    }

    unresolved_tasks.sort_by_key(|&idx| Reverse((records[idx].updated_at_ms, records[idx].revision)));
    others.sort_by_key(|&idx| Reverse((records[idx].updated_at_ms, records[idx].revision)));

    let mut keep = HashSet::with_capacity(records.len());
    for idx in unresolved_tasks.into_iter().take(MAX_UNRESOLVED_TASKS) {
        keep.insert(idx);
    }
    let cutoff = now_ms.saturating_sub(RETENTION_WINDOW_MS);
    let mut kept_others = 0usize;
    for idx in others {
        if kept_others >= MAX_RETAINED_RECORDS {
            break;
        }
        if records[idx].updated_at_ms < cutoff {
            continue;
        }
        keep.insert(idx);
        kept_others += 1;
    }

    let mut pruned = Vec::new();
    let mut idx = 0usize;
    records.retain(|record| {
        let should_keep = keep.contains(&idx);
        idx += 1;
        if !should_keep {
            pruned.push(record.id.clone());
        }
        should_keep
    });
    pruned
}

#[cfg(test)]
mod tests {
    use morino_domain::{
        notification::{
            NotificationArgs, NotificationKey, NotificationProducer, NotificationResolution,
            NotificationResource, NotificationSeverity, NotificationTarget, NotificationTemplate,
        },
        workspace::WorkspaceId,
    };

    use super::*;

    fn sample_record(
        seq: u64,
        disposition: NotificationDisposition,
        updated_at_ms: u64,
        resolved: bool,
    ) -> NotificationRecord {
        NotificationRecord {
            id: NotificationId::parse(format!("n-{seq}")).unwrap(),
            key: NotificationKey::new(NotificationProducer::sessions(), format!("k-{seq}"))
                .unwrap(),
            template: if disposition == NotificationDisposition::Task {
                NotificationTemplate::SessionPermissionNeeded
            } else {
                NotificationTemplate::SessionTurnCompleted
            },
            args: NotificationArgs::default(),
            severity: if disposition == NotificationDisposition::Task {
                NotificationSeverity::Warning
            } else {
                NotificationSeverity::Success
            },
            disposition,
            target: NotificationTarget {
                workspace_id: WorkspaceId::parse("ws-1").unwrap(),
                resource: NotificationResource::Workspace,
                focus: None,
            },
            service_epoch: 1,
            created_at_ms: updated_at_ms,
            updated_at_ms,
            revision: 1,
            read_at_ms: None,
            resolved_at_ms: resolved.then_some(updated_at_ms),
            resolution: resolved.then_some(NotificationResolution::SourceResolved),
        }
    }

    #[test]
    fn journal_roundtrips_with_private_permissions_and_rejects_bad_docs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("notifications");
        let journal = NotificationJournal::open(dir.clone(), "backend-1".into()).unwrap();
        assert!(journal.load().unwrap().is_none());

        let mut doc = NotificationJournalDocument::empty("backend-1".into());
        doc.next_seq = 2;
        doc.records.push(sample_record(
            1,
            NotificationDisposition::Event,
            1_000,
            false,
        ));
        journal.save(&doc).unwrap();
        assert_eq!(journal.load().unwrap(), Some(doc));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            let file_mode = fs::metadata(journal.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Corrupt JSON, future schema, and wrong backend must all be rejected.
        fs::write(journal.path(), b"{not-json").unwrap();
        assert!(journal.load().is_err());

        let future = serde_json::json!({
            "schema_version": NOTIFICATION_JOURNAL_SCHEMA_VERSION + 1,
            "backend_id": "backend-1",
            "next_seq": 1,
            "records": [],
        });
        fs::write(journal.path(), serde_json::to_vec(&future).unwrap()).unwrap();
        assert!(journal.load().is_err());

        let wrong_backend = NotificationJournalDocument::empty("backend-other".into());
        fs::write(journal.path(), serde_json::to_vec(&wrong_backend).unwrap()).unwrap();
        assert!(journal.load().is_err());
    }

    #[test]
    fn prune_records_preserves_unresolved_tasks_and_bounds_events() {
        let now_ms = RETENTION_WINDOW_MS + 10_000;
        let mut records = Vec::new();
        // One old unresolved task (must survive age pruning).
        records.push(sample_record(1, NotificationDisposition::Task, 100, false));
        // One expired resolved event (must be pruned).
        records.push(sample_record(2, NotificationDisposition::Event, 100, true));
        // Recent events exceeding MAX_RETAINED_RECORDS.
        for i in 0..(MAX_RETAINED_RECORDS as u64 + 5) {
            records.push(sample_record(
                10 + i,
                NotificationDisposition::Event,
                now_ms - 1000 + i,
                false,
            ));
        }

        let pruned = prune_records(&mut records, now_ms);
        assert!(pruned.contains(&NotificationId::parse("n-2").unwrap()));
        assert_eq!(pruned.len(), 6);
        assert!(records.iter().any(|r| r.id.as_str() == "n-1"));
        assert_eq!(records.len(), MAX_RETAINED_RECORDS + 1);
    }
}
