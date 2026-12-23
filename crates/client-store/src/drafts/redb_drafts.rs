//! `redb`-backed workspace file-draft storage.
//!
//! Each workspace generation keeps one `drafts.redb` file with an explicit
//! schema version table and an ACID `file_drafts` table keyed by normalized
//! workspace-relative path.

use std::path::PathBuf;

use anyhow::{Result, bail};
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use redb::{ReadableDatabase, ReadableTable, TableDefinition, TableError, WriteTransaction};

use super::{FileDraft, decode_record_checked_in_session, encode_record_in_session};
use crate::base::kv;

const REDB_SCHEMA_VERSION: u32 = 1;
const VERSION_KEY: &str = "version";
const META_TABLE: TableDefinition<&str, u32> = TableDefinition::new("meta");
const DRAFTS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("file_drafts");

#[derive(Clone, Debug)]
pub(super) struct RedbDraftStore {
    db_path: PathBuf,
}

impl RedbDraftStore {
    pub(super) fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }

    pub(super) fn save(
        &self,
        draft: &FileDraft,
        expected_session: Option<&SessionId>,
    ) -> Result<()> {
        let bytes = encode_record_in_session(draft, expected_session)?;
        let key = draft.file_id.to_string();
        let db = kv::open_or_create(&self.db_path)?;
        let write_txn = db.begin_write()?;
        ensure_schema_version(&write_txn)?;
        {
            let mut table = write_txn.open_table(DRAFTS_TABLE)?;
            table.insert(key.as_str(), bytes.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Insert `draft` only when no record for that file exists yet.
    #[cfg(test)]
    pub(super) fn import_if_absent(
        &self,
        draft: &FileDraft,
        expected_session: Option<&SessionId>,
    ) -> Result<()> {
        self.import_batch_if_absent(std::slice::from_ref(draft), expected_session)
    }

    /// Insert each draft whose key is absent in one write transaction.
    #[cfg(test)]
    pub(super) fn import_batch_if_absent(
        &self,
        drafts: &[FileDraft],
        expected_session: Option<&SessionId>,
    ) -> Result<()> {
        if drafts.is_empty() {
            return Ok(());
        }
        let encoded = drafts
            .iter()
            .map(|draft| {
                Ok((
                    draft.file_id.to_string(),
                    encode_record_in_session(draft, expected_session)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let db = kv::open_or_create(&self.db_path)?;
        let write_txn = db.begin_write()?;
        ensure_schema_version(&write_txn)?;
        let mut inserted = false;
        {
            let mut table = write_txn.open_table(DRAFTS_TABLE)?;
            for (key, bytes) in &encoded {
                if table.get(key.as_str())?.is_none() {
                    table.insert(key.as_str(), bytes.as_slice())?;
                    inserted = true;
                }
            }
        }
        if inserted {
            write_txn.commit()?;
        } else {
            write_txn.abort()?;
        }
        Ok(())
    }

    pub(super) fn load(
        &self,
        workspace: &WorkspaceId,
        expected_session: Option<&SessionId>,
        file: &WorkspaceFileId,
    ) -> Result<Option<FileDraft>> {
        let Some(db) = kv::open_existing(&self.db_path)? else {
            return Ok(None);
        };
        let read_txn = db.begin_read()?;
        if !read_schema_version_ok(&read_txn)? {
            return Ok(None);
        }
        let table = match read_txn.open_table(DRAFTS_TABLE) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let key = file.to_string();
        let Some(guard) = table.get(key.as_str())? else {
            return Ok(None);
        };
        decode_record_checked_in_session(workspace, expected_session, guard.value(), |id| {
            id == file
        })
        .map(Some)
    }

    /// Enumerate all drafts in this database. Corrupt rows are reported without
    /// hiding the remaining recoverable buffers.
    pub(super) fn load_workspace(
        &self,
        workspace: &WorkspaceId,
        expected_session: Option<&SessionId>,
    ) -> (Vec<FileDraft>, Vec<String>) {
        let mut drafts = Vec::new();
        let mut errors = Vec::new();
        let db = match kv::open_existing(&self.db_path) {
            Ok(Some(db)) => db,
            Ok(None) => return (drafts, errors),
            Err(error) => return (drafts, vec![error.to_string()]),
        };
        let read_txn = match db.begin_read() {
            Ok(txn) => txn,
            Err(error) => return (drafts, vec![error.to_string()]),
        };
        match read_schema_version_ok(&read_txn) {
            Ok(true) => {}
            Ok(false) => return (drafts, errors),
            Err(error) => return (drafts, vec![error.to_string()]),
        }
        let table = match read_txn.open_table(DRAFTS_TABLE) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => return (drafts, errors),
            Err(error) => return (drafts, vec![error.to_string()]),
        };
        let iter = match table.iter() {
            Ok(iter) => iter,
            Err(error) => return (drafts, vec![error.to_string()]),
        };
        for entry in iter {
            match entry {
                Ok((key, value)) => {
                    let key_str = key.value();
                    match decode_record_checked_in_session(
                        workspace,
                        expected_session,
                        value.value(),
                        |id| id.to_string() == key_str,
                    ) {
                        Ok(draft) => drafts.push(draft),
                        Err(error) => errors.push(format!("{key_str}: {error}")),
                    }
                }
                Err(error) => errors.push(error.to_string()),
            }
        }
        (drafts, errors)
    }

    pub(super) fn remove_through_revision(
        &self,
        workspace: &WorkspaceId,
        expected_session: Option<&SessionId>,
        file: &WorkspaceFileId,
        revision: u64,
    ) -> Result<()> {
        let Some(db) = kv::open_existing(&self.db_path)? else {
            return Ok(());
        };
        let write_txn = db.begin_write()?;
        ensure_schema_version(&write_txn)?;
        let key = file.to_string();
        let removed = {
            let mut table = write_txn.open_table(DRAFTS_TABLE)?;
            let should_remove = match table.get(key.as_str())? {
                Some(guard) => {
                    let draft = decode_record_checked_in_session(
                        workspace,
                        expected_session,
                        guard.value(),
                        |id| id == file,
                    )?;
                    draft.revision <= revision
                }
                None => false,
            };
            if should_remove {
                table.remove(key.as_str())?;
            }
            should_remove
        };
        if removed {
            write_txn.commit()?;
        } else {
            write_txn.abort()?;
        }
        Ok(())
    }
}

fn ensure_schema_version(write_txn: &WriteTransaction) -> Result<()> {
    let mut meta = write_txn.open_table(META_TABLE)?;
    let existing = meta.get(VERSION_KEY)?.map(|guard| guard.value());
    match existing {
        Some(REDB_SCHEMA_VERSION) => Ok(()),
        Some(other) => bail!("unsupported redb draft schema version {other}"),
        None => {
            meta.insert(VERSION_KEY, REDB_SCHEMA_VERSION)?;
            Ok(())
        }
    }
}

fn read_schema_version_ok(read_txn: &redb::ReadTransaction) -> Result<bool> {
    let meta = match read_txn.open_table(META_TABLE) {
        Ok(table) => table,
        Err(TableError::TableDoesNotExist(_)) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    match meta.get(VERSION_KEY)? {
        Some(guard) if guard.value() == REDB_SCHEMA_VERSION => Ok(true),
        Some(guard) => bail!("unsupported redb draft schema version {}", guard.value()),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::files::{DraftSourceState, LineEnding};
    use redb::Database;
    use tempfile::tempdir;

    use super::*;

    fn make_draft(workspace: &WorkspaceId, path: &str, revision: u64, text: &str) -> FileDraft {
        FileDraft {
            workspace_id: workspace.clone(),
            session_id: None,
            file_id: WorkspaceFileId::new(path).unwrap(),
            revision,
            text: text.into(),
            baseline_text: None,
            baseline_fingerprint: None,
            line_ending: LineEnding::Lf,
            source_state: DraftSourceState::Dirty,
        }
    }

    #[test]
    fn corrupt_row_does_not_hide_valid_drafts_in_same_database() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("drafts.redb");
        let store = RedbDraftStore::new(&db_path);
        let workspace = WorkspaceId::new();
        let good = make_draft(&workspace, "src/good.rs", 2, "safe text");
        store.save(&good, None).unwrap();

        let db = kv::open_or_create(&db_path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(DRAFTS_TABLE).unwrap();
            table
                .insert("src/corrupt.rs", b"not json".as_slice())
                .unwrap();
        }
        txn.commit().unwrap();
        drop(db);

        let (loaded, errors) = store.load_workspace(&workspace, None);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].file_id, good.file_id);
        assert_eq!(loaded[0].text, "safe text");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("src/corrupt.rs"));
    }

    #[test]
    fn unsupported_schema_version_is_rejected_without_overwriting() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("drafts.redb");
        let db = Database::create(&db_path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut meta = txn.open_table(META_TABLE).unwrap();
            meta.insert(VERSION_KEY, 99).unwrap();
        }
        txn.commit().unwrap();
        drop(db);

        let store = RedbDraftStore::new(&db_path);
        let workspace = WorkspaceId::new();
        let draft = make_draft(&workspace, "src/main.rs", 1, "body");
        assert!(store.save(&draft, None).is_err());
        assert!(store.load(&workspace, None, &draft.file_id).is_err());
        let (loaded, errors) = store.load_workspace(&workspace, None);
        assert!(loaded.is_empty());
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn simultaneous_store_handles_and_bulk_round_trip_work_without_lock_errors() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("drafts.redb");
        let first = RedbDraftStore::new(&db_path);
        let second = RedbDraftStore::new(&db_path);
        let workspace = WorkspaceId::new();

        for index in 0..20 {
            let path = format!("src/individual_{index}.rs");
            first
                .save(
                    &make_draft(&workspace, &path, index as u64 + 1, "draft body"),
                    None,
                )
                .unwrap();
        }
        let batch = (0..500)
            .map(|index| {
                make_draft(
                    &workspace,
                    &format!("src/module_{index}.rs"),
                    index as u64 + 1,
                    "batch body",
                )
            })
            .collect::<Vec<_>>();
        second.import_batch_if_absent(&batch, None).unwrap();

        let (loaded, errors) = second.load_workspace(&workspace, None);
        assert!(errors.is_empty());
        assert_eq!(loaded.len(), 520);

        let target = WorkspaceFileId::new("src/module_42.rs").unwrap();
        first
            .import_if_absent(
                &make_draft(&workspace, "src/module_42.rs", 99, "overwrite"),
                None,
            )
            .unwrap();
        assert_eq!(
            second
                .load(&workspace, None, &target)
                .unwrap()
                .unwrap()
                .text,
            "batch body"
        );

        second
            .remove_through_revision(&workspace, None, &target, 42)
            .unwrap();
        assert_eq!(
            first
                .load(&workspace, None, &target)
                .unwrap()
                .unwrap()
                .revision,
            43
        );
        second
            .remove_through_revision(&workspace, None, &target, 43)
            .unwrap();
        assert!(first.load(&workspace, None, &target).unwrap().is_none());
    }
}
