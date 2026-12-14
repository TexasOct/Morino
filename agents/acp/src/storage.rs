//! Session-private spill storage. Queue limits bound in-flight work, not the
//! lifetime of a conversation. Closing the owner removes its private database.
use std::sync::Mutex;

use octarium_domain::session::history::{EntryMeta, SessionEntry};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

pub(crate) struct Store {
    state: Mutex<Option<Database>>,
}

struct Database {
    connection: Connection,
    // Drop the connection before deleting the file (including on Windows).
    _file: NamedTempFile,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }
}

impl Store {
    fn with<T>(&self, action: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "ACP storage lock poisoned".to_owned())?;
        if state.is_none() {
            let file = NamedTempFile::new().map_err(|error| error.to_string())?;
            let connection = Connection::open(file.path()).map_err(|error| error.to_string())?;
            connection
                .execute_batch(
                    "PRAGMA synchronous=OFF;
                     PRAGMA journal_mode=MEMORY;
                     PRAGMA locking_mode=EXCLUSIVE;
                     PRAGMA temp_store=MEMORY;
                     PRAGMA cache_size=-4096;
                     CREATE TABLE facts (position INTEGER PRIMARY KEY, lane TEXT NOT NULL, id TEXT NOT NULL,
                         payload TEXT NOT NULL, UNIQUE(lane,id));",
                )
                .map_err(|error| error.to_string())?;
            *state = Some(Database {
                connection,
                _file: file,
            });
        }
        action(&state.as_ref().expect("initialized database").connection)
    }

    pub(crate) fn put<T: Serialize>(&self, lane: &str, id: &str, value: &T) -> Result<(), String> {
        let payload = serde_json::to_string(value).map_err(|error| error.to_string())?;
        self.with(|connection| {
            connection
                .execute(
                    "INSERT INTO facts(lane,id,payload) VALUES(?1,?2,?3)
                ON CONFLICT(lane,id) DO UPDATE SET payload=excluded.payload",
                    params![lane, id, payload],
                )
                .map_err(|error| error.to_string())?;
            Ok(())
        })
    }

    pub(crate) fn get<T: DeserializeOwned>(
        &self,
        lane: &str,
        id: &str,
    ) -> Result<Option<T>, String> {
        self.with(|connection| {
            let payload: Option<String> = connection
                .query_row(
                    "SELECT payload FROM facts WHERE lane=?1 AND id=?2",
                    params![lane, id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            payload
                .map(|payload| serde_json::from_str(&payload).map_err(|error| error.to_string()))
                .transpose()
        })
    }

    pub(crate) fn contains(&self, lane: &str, id: &str) -> Result<bool, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM facts WHERE lane=?1 AND id=?2)",
                    params![lane, id],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())
        })
    }

    /// Cursor validation and the suffix come from the same immutable order.
    /// Full responses remain explicit allocations required by the History port.
    pub(crate) fn entries(&self, after: Option<&str>) -> Result<Option<Vec<SessionEntry>>, String> {
        self.with(|connection| {
            let position = if let Some(id) = after {
                let position: Option<i64> = connection
                    .query_row(
                        "SELECT position FROM facts WHERE lane='history' AND id=?1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| error.to_string())?;
                let Some(position) = position else {
                    return Ok(None);
                };
                position
            } else {
                0
            };
            let mut statement = connection.prepare(
                "SELECT payload FROM facts WHERE lane='history' AND position>?1 ORDER BY position")
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map([position], |row| row.get::<_, String>(0))
                .map_err(|error| error.to_string())?;
            let mut entries = Vec::new();
            for payload in rows {
                let value = serde_json::from_str(&payload.map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())?;
                entries.push(decode_entry(value)?);
            }
            Ok(Some(entries))
        })
    }

    pub(crate) fn put_entry(&self, entry: &SessionEntry) -> Result<(), String> {
        let id = entry
            .meta
            .id
            .as_deref()
            .ok_or("ACP history entry has no identity")?;
        let octarium_domain::session::history::SessionEntryKind::Message(message) = &entry.kind
        else {
            return Err("ACP retained a non-message history entry".into());
        };
        self.put("history", id, &json!({"id":entry.meta.id,"parent":entry.meta.parent_id,
            "time":entry.meta.timestamp,"raw":entry.meta.raw,"message":crate::history::encode(message)}))
    }

    pub(crate) fn put_entries(&self, entries: &[SessionEntry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        self.with(|connection| {
            connection
                .execute_batch("BEGIN IMMEDIATE")
                .map_err(|error| error.to_string())?;
            let result = (|| {
                let mut statement = connection
                    .prepare(
                        "INSERT INTO facts(lane,id,payload) VALUES('history',?1,?2)
                         ON CONFLICT(lane,id) DO UPDATE SET payload=excluded.payload",
                    )
                    .map_err(|error| error.to_string())?;
                for entry in entries {
                    let id = entry
                        .meta
                        .id
                        .as_deref()
                        .ok_or_else(|| "ACP history entry has no identity".to_owned())?;
                    let octarium_domain::session::history::SessionEntryKind::Message(message) =
                        &entry.kind
                    else {
                        return Err("ACP retained a non-message history entry".into());
                    };
                    let payload = serde_json::to_string(&json!({
                        "id": entry.meta.id,
                        "parent": entry.meta.parent_id,
                        "time": entry.meta.timestamp,
                        "raw": entry.meta.raw,
                        "message": crate::history::encode(message),
                    }))
                    .map_err(|error| error.to_string())?;
                    statement
                        .execute(params![id, payload])
                        .map_err(|error| error.to_string())?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => connection
                    .execute_batch("COMMIT")
                    .map_err(|error| error.to_string()),
                Err(error) => {
                    let _ = connection.execute_batch("ROLLBACK");
                    Err(error)
                }
            }
        })
    }

    pub(crate) fn entry(&self, id: &str) -> Result<Option<SessionEntry>, String> {
        self.get::<Value>("history", id)?
            .map(decode_entry)
            .transpose()
    }

    pub(crate) fn put_message(
        &self,
        id: &str,
        message: &octarium_domain::session::message::NormalizedMessage,
    ) -> Result<(), String> {
        self.put("messages", id, &crate::history::encode(message))
    }

    pub(crate) fn message(
        &self,
        id: &str,
    ) -> Result<Option<octarium_domain::session::message::NormalizedMessage>, String> {
        self.get::<Value>("messages", id)?
            .map(|raw| {
                let meta = EntryMeta::new(Some(id.to_owned()), None, None, raw);
                let entry = crate::history::retained(&[meta], None)
                    .map_err(|error| format!("{error:?}"))?
                    .entries
                    .into_iter()
                    .next()
                    .ok_or_else(|| "Missing ACP message".to_owned())?;
                let octarium_domain::session::history::SessionEntryKind::Message(mut message) =
                    entry.kind
                else {
                    return Err("Invalid ACP message".into());
                };
                // Accumulators are source messages, not yet committed entries.
                message.source_entry_id = None;
                Ok(message)
            })
            .transpose()
    }
}

/// The Load callback owns this capture until its receive-ordered response
/// frontier. Records spill immediately, without a session-length queue budget.
#[derive(Default)]
pub(crate) struct ReplayCapture {
    store: Store,
    len: usize,
}
impl ReplayCapture {
    pub(crate) fn push(
        &mut self,
        update: &crate::protocol::v1::schema::SessionNotification,
    ) -> Result<(), String> {
        self.store.put("replay", &self.len.to_string(), update)?;
        self.len += 1;
        Ok(())
    }
}

pub(crate) trait ReplaySource {
    fn len(&self) -> usize;
    fn get(&self, index: usize)
    -> Result<crate::protocol::v1::schema::SessionNotification, String>;
}
impl ReplaySource for ReplayCapture {
    fn len(&self) -> usize {
        self.len
    }
    fn get(
        &self,
        index: usize,
    ) -> Result<crate::protocol::v1::schema::SessionNotification, String> {
        self.store
            .get("replay", &index.to_string())?
            .ok_or_else(|| "Missing ACP replay record".into())
    }
}
#[cfg(test)]
impl ReplaySource for Vec<crate::protocol::v1::schema::SessionNotification> {
    fn len(&self) -> usize {
        Vec::len(self)
    }
    fn get(
        &self,
        index: usize,
    ) -> Result<crate::protocol::v1::schema::SessionNotification, String> {
        self.as_slice()
            .get(index)
            .cloned()
            .ok_or_else(|| "Missing fixture replay record".into())
    }
}

fn decode_entry(value: Value) -> Result<SessionEntry, String> {
    let optional = |field: &str| -> Result<Option<String>, String> {
        match &value[field] {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.clone())),
            _ => Err("Invalid ACP history identity".into()),
        }
    };
    let meta = EntryMeta::new(
        optional("id")?,
        optional("parent")?,
        optional("time")?,
        value["raw"].clone(),
    );
    let encoded = EntryMeta::new(
        meta.id.clone(),
        meta.parent_id.clone(),
        meta.timestamp.clone(),
        value["message"].clone(),
    );
    let mut entry = crate::history::retained(&[encoded], None)
        .map_err(|error| format!("{error:?}"))?
        .entries
        .into_iter()
        .next()
        .ok_or_else(|| "Missing ACP history entry".to_owned())?;
    entry.meta = meta;
    Ok(entry)
}
