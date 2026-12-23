//! Bounded read-only display metadata. Never derives titles from conversation
//! content, changes native files, or treats name availability as activity.
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

use serde_json::Value;

use crate::adapter::TerminalAgentAdapter;

const READ_LIMIT: u64 = 256 * 1024;
const LINE_LIMIT: usize = 8192;

/// None means unavailable; Some(None) is an authoritative unnamed session.
pub(crate) type Name = Option<Option<String>>;

/// Preserve explicit-name provenance until the adapter's sources are merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CurrentName {
    pub explicit: Name,
    pub automatic: Option<String>,
    /// A title-only sidecar leaves automatic metadata in the transcript/index.
    pub use_index_automatic: bool,
}

impl CurrentName {
    fn display_name(&self, index: &Name, index_automatic: &Name) -> Option<String> {
        let automatic = self.automatic.clone().or_else(|| {
            self.use_index_automatic
                .then(|| index_automatic.clone().flatten())
                .flatten()
        });
        match &self.explicit {
            // A current native clear supersedes a stale explicit index rename,
            // but can still use a native automatic title from the transcript.
            Some(name) => name.clone().or(automatic),
            None => index.clone().flatten().or(automatic),
        }
    }
}

/// Preserve an explicit rename across read windows. A new session or replacement
/// file owns a fresh cache, never another run's title.
#[derive(Default)]
pub(crate) struct Cache {
    explicit: Name,
    automatic: Name,
    summary: Name,
    last_prompt: Name,
    first_prompt: Option<String>,
}

impl Cache {
    pub(crate) fn automatic_name(&self) -> Name {
        let name = self
            .automatic
            .clone()
            .flatten()
            .or_else(|| self.summary.clone().flatten())
            .or_else(|| self.last_prompt.clone().flatten())
            .or_else(|| self.first_prompt.clone());
        if name.is_some()
            || self.automatic.is_some()
            || self.summary.is_some()
            || self.last_prompt.is_some()
        {
            Some(name)
        } else {
            None
        }
    }

    pub(crate) fn update_claude(
        &mut self,
        explicit: Name,
        automatic: Name,
        summary: Name,
        last_prompt: Name,
        first_prompt: Option<String>,
    ) -> Name {
        let fallback_changed = summary.is_some()
            || last_prompt.is_some()
            || (self.first_prompt.is_none() && first_prompt.is_some());
        if summary.is_some() {
            self.summary = summary;
        }
        if last_prompt.is_some() {
            self.last_prompt = last_prompt;
        }
        if self.first_prompt.is_none() {
            self.first_prompt = first_prompt;
        }
        self.update(explicit, automatic)
            .or_else(|| fallback_changed.then(|| self.value()).flatten())
    }

    fn value(&self) -> Name {
        match &self.explicit {
            Some(Some(name)) => Some(Some(name.clone())),
            explicit => self
                .automatic_name()
                .or_else(|| explicit.as_ref().map(|_| None)),
        }
    }

    pub(crate) fn update(&mut self, explicit: Name, automatic: Name) -> Name {
        if explicit.is_none() && automatic.is_none() {
            return None;
        }
        if explicit.is_some() {
            self.explicit = explicit;
        }
        if automatic.is_some() {
            self.automatic = automatic;
        }
        self.value()
    }
}

pub(crate) fn clean(name: &str) -> Option<String> {
    let value: String = name.chars().filter(|c| !c.is_control()).take(256).collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(crate) fn records(bytes: &[u8]) -> impl DoubleEndedIterator<Item = Value> + '_ {
    bytes.split_inclusive(|b| *b == b'\n').filter_map(|line| {
        (line.ends_with(b"\n") && line.len() <= LINE_LIMIT)
            .then(|| serde_json::from_slice(line).ok())
            .flatten()
    })
}

/// Exact display-metadata paths, supplied explicitly or by the native agent.
/// Neither path is inferred from an install directory or a user's home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub index: Option<PathBuf>,
    pub metadata: Option<PathBuf>,
}

impl Source {
    pub(crate) fn index(path: PathBuf) -> Self {
        Self {
            index: Some(path),
            metadata: None,
        }
    }
}

struct NameCheckpoint {
    identity: Option<(u64, u64)>,
    end: u64,
    name: Option<String>,
}

pub(crate) struct Watch {
    source: Source,
    stamp: Option<(u64, Option<SystemTime>)>,
    next: Instant,
    identity: Option<(u64, u64)>,
    offset: u64,
    pending: Vec<u8>,
    oversized: bool,
    cache: Cache,
    latest: Name,
    published: Name,
    prefix: Vec<u8>,
    boundary: Vec<u8>,
    checkpoint: Option<NameCheckpoint>,
    native: Option<CurrentName>,
    pending_name: bool,
}

impl Watch {
    #[cfg(test)]
    pub(crate) fn new(path: PathBuf) -> Self {
        Self::from_source(Source::index(path))
    }

    pub(crate) fn from_source(source: Source) -> Self {
        Self {
            source,
            stamp: None,
            next: Instant::now(),
            identity: None,
            offset: 0,
            pending: Vec::new(),
            oversized: false,
            cache: Cache::default(),
            latest: None,
            published: None,
            prefix: Vec::new(),
            boundary: Vec::new(),
            checkpoint: None,
            native: None,
            pending_name: false,
        }
    }

    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    pub(crate) fn seed(&mut self, name: Option<String>) {
        // Capture receipt-time EOF, not the end of a later bounded scan. New
        // records must remain observable even while historical data is read.
        let metadata = self
            .source
            .index
            .as_ref()
            .and_then(|path| fs::metadata(path).ok())
            .filter(|m| m.is_file());
        self.checkpoint = Some(NameCheckpoint {
            identity: metadata.as_ref().map(|m| (m.dev(), m.ino())),
            end: metadata.as_ref().map_or(0, |m| m.len()),
            name: name.clone(),
        });
        self.latest = Some(name.clone());
        self.published = Some(name);
        self.pending_name = false;
    }

    pub(crate) fn poll(&mut self, adapter: &dyn TerminalAgentAdapter, session: &str) -> Name {
        if Instant::now() < self.next {
            return None;
        }
        self.next = Instant::now() + Duration::from_millis(500);
        let file_name = self.poll_file(adapter, session);
        if let Some(native) = adapter.current_session_name(&self.source, session) {
            self.native = Some(native);
        }
        let candidate = if let Some(native) = &self.native {
            // A transient native-source error is not a clear. An explicitly
            // absent sidecar delegates to the transcript's current metadata.
            let needs_index = native.explicit.is_none()
                || (native.explicit.as_ref().is_some_and(Option::is_none)
                    && native.use_index_automatic
                    && native.automatic.is_none());
            if needs_index && self.stamp.is_some_and(|(length, _)| self.offset < length) {
                None // Never expose a historical name from an incomplete scan.
            } else if native.use_index_automatic && native.explicit.is_none() {
                self.latest
                    .clone()
                    .or_else(|| self.published.as_ref().map(|_| None))
            } else {
                Some(native.display_name(&self.latest, &self.cache.automatic_name()))
            }
        } else {
            file_name
        };
        if candidate.is_some() && candidate != self.published {
            self.published = candidate.clone();
            candidate
        } else {
            None
        }
    }

    fn poll_file(&mut self, adapter: &dyn TerminalAgentAdapter, session: &str) -> Name {
        // A hook path is untrusted. Opening nonblocking and validating the
        // descriptor avoids a symlink/FIFO replacement hanging the observer.
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(self.source.index.as_ref()?)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        let stamp = (metadata.len(), metadata.modified().ok());
        let identity = (metadata.dev(), metadata.ino());
        if self.stamp == Some(stamp) && self.identity == Some(identity) && self.offset == stamp.0 {
            return None;
        }
        let rewritten = !self.prefix.is_empty()
            && stamp.0 >= self.offset
            && (sample(&mut file, 0, self.prefix.len()).ok()? != self.prefix
                || sample(
                    &mut file,
                    self.offset.saturating_sub(self.boundary.len() as u64),
                    self.boundary.len(),
                )
                .ok()?
                    != self.boundary);
        if self.identity.is_some_and(|old| old != identity)
            || stamp.0 < self.offset
            || rewritten
            || (self.stamp.is_some_and(|old| old != stamp) && stamp.0 == self.offset)
        {
            self.offset = 0;
            self.pending.clear();
            self.oversized = false;
            self.cache = Cache::default();
            self.latest = None;
            self.pending_name = false;
        }
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(READ_LIMIT.min(stamp.0.saturating_sub(self.offset)))
            .read_to_end(&mut bytes)
            .ok()?;
        self.offset += bytes.len() as u64;
        // Native stores append metadata; bounded anchors also detect common
        // in-place rewrites/compaction without rereading conversation bodies.
        self.prefix = sample(&mut file, 0, self.offset.min(256) as usize).ok()?;
        let size = self.offset.min(256) as usize;
        self.boundary = sample(&mut file, self.offset - size as u64, size).ok()?;
        self.identity = Some(identity);
        self.stamp = Some(stamp);
        if self.checkpoint.as_ref().is_some_and(|checkpoint| {
            checkpoint
                .identity
                .is_some_and(|original| original != identity)
                || checkpoint.end > stamp.0
                || rewritten
        }) {
            // A receipt for the old file cannot seed the replacement's cache
            // or survive as its published name when no naming records remain.
            self.checkpoint = None;
            self.cache = Cache::default();
            self.latest = Some(None);
            self.pending_name = true;
        }
        let checkpoint = self
            .checkpoint
            .as_ref()
            .map_or(0, |checkpoint| checkpoint.end);
        let mut records = Vec::new();
        let mut history = Vec::new();
        let mut position = self.offset - bytes.len() as u64;
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            position += part.len() as u64;
            if !self.oversized {
                if self.pending.len() + part.len() <= LINE_LIMIT {
                    self.pending.extend_from_slice(part);
                } else {
                    self.pending.clear();
                    self.oversized = true;
                }
            }
            if part.ends_with(b"\n") {
                if !self.oversized {
                    if position <= checkpoint {
                        history.append(&mut self.pending);
                    } else {
                        records.append(&mut self.pending);
                    }
                }
                self.oversized = false;
            }
        }
        if !history.is_empty() {
            adapter.session_name(&history, session, &mut self.cache);
        }
        // The hook is a newer checkpoint than historical transcript records.
        // It must also supersede cached explicit-name provenance, not merely
        // suppress publication of that history. Preserve its name against later
        // automatic updates, or let an explicit clear use the native fallback.
        // History still owns fallback provenance: replacing the whole cache
        // would let a later user message displace an existing AI title/summary.
        if self.checkpoint.is_some() && self.offset >= checkpoint {
            let checkpoint = self.checkpoint.take().unwrap();
            self.cache.explicit = Some(checkpoint.name);
            if let Some(name) = self.cache.value()
                && self.latest.as_ref() != Some(&name)
            {
                self.latest = Some(name);
                self.pending_name = true;
            }
        }
        if let Some(name) = adapter.session_name(&records, session, &mut self.cache)
            && self.latest.as_ref() != Some(&name)
        {
            self.latest = Some(name);
            self.pending_name = true;
        }
        // Scan a large pre-existing file over bounded ticks, then publish its
        // latest metadata. Do not briefly expose an older historical rename.
        if self.offset != stamp.0 {
            return None;
        }
        std::mem::take(&mut self.pending_name)
            .then(|| self.latest.clone())
            .flatten()
    }
}

fn sample(file: &mut File, offset: u64, length: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use octarium_domain::workspace::TerminalAgentKind;
    use serde_json::{Value, json};

    use super::*;
    use crate::adapter::adapter;

    fn line(value: Value) -> Vec<u8> {
        format!("{value}\n").into_bytes()
    }

    fn poll(watch: &mut Watch, kind: TerminalAgentKind, session: &str) -> Name {
        watch.next = Instant::now();
        watch.poll(adapter(kind), session)
    }

    #[test]
    fn codex_metadata_uses_an_explicit_database_without_inventing_an_index_path() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("custom-state.sqlite");
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT NOT NULL, name TEXT);\n         INSERT INTO threads VALUES('s1','Native configured title',NULL);",
        ).unwrap();
        let mut watch = Watch::from_source(Source {
            index: None,
            metadata: Some(database),
        });
        if unsafe { libc::geteuid() } == 0 {
            // The production reader deliberately declines privileged SQLite opens.
            assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
            assert!(!directory.path().join("session_index.jsonl").exists());
            return;
        }
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Native configured title".into())),
        );
        connection
            .execute(
                "UPDATE threads SET name='Configured rename' WHERE id='s1'",
                [],
            )
            .unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Configured rename".into())),
        );
        assert!(!directory.path().join("session_index.jsonl").exists());
        assert!(!directory.path().join("state_5.sqlite").exists());
    }

    #[test]
    fn claude_sidecar_name_is_visible_before_transcript_creation_and_tracks_rename() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        let sidecar = directory.path().join("s1/custom-title.json");
        fs::create_dir(sidecar.parent().unwrap()).unwrap();
        fs::write(&sidecar, r#"{"customTitle":" Sidecar native name "}"#).unwrap();
        let mut watch = Watch::new(path.clone());
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Sidecar native name".into()))
        );
        fs::write(&sidecar, r#"{"customTitle":"Idle rename"}"#).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Idle rename".into()))
        );
        fs::write(
            &path,
            line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Native generated name"})),
        )
        .unwrap();
        fs::write(&sidecar, r#"{"customTitle":""}"#).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Native generated name".into()))
        );
        fs::remove_file(&sidecar).unwrap();
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        fs::write(&sidecar, r#"{"customTitle":"Foreign directory"}"#).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "../s1"),
            None
        );
    }

    #[test]
    fn a_replaced_transcript_does_not_inherit_the_previous_hook_name() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        fs::write(
            &path,
            line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
        )
        .unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(Some("Receipt for old inode".into()));
        let replacement = directory.path().join("replacement.jsonl");
        fs::write(
            &replacement,
            line(
                json!({"type":"ai-title","sessionId":"s1","aiTitle":"Replacement automatic title"}),
            ),
        )
        .unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Replacement automatic title".into()))
        );
    }

    #[test]
    fn replacing_a_seeded_transcript_without_a_name_clears_the_previous_title() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        fs::write(
            &path,
            line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
        )
        .unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(Some("Receipt for old inode".into()));
        let replacement = directory.path().join("replacement.jsonl");
        fs::write(
            &replacement,
            line(json!({"type":"user","sessionId":"s1","message":{"content":[{"type":"tool_result","content":"not a label"}]}})),
        )
        .unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(None)
        );
    }

    #[test]
    fn hook_checkpoints_keep_native_fallback_provenance() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        for fallback in [
            json!({"type":"ai-title","sessionId":"s1","aiTitle":"Native fallback"}),
            json!({"type":"summary","sessionId":"s1","summary":"Native fallback"}),
            json!({"type":"last-prompt","sessionId":"s1","lastPrompt":"Native fallback"}),
            json!({"type":"user","sessionId":"s1","message":{"content":"Native fallback"}}),
        ] {
            for receipt in [Some("Hook name".into()), None] {
                let mut history = line(fallback.clone());
                history.extend(line(
                    json!({"type":"custom-title","sessionId":"s1","customTitle":"Old explicit"}),
                ));
                fs::write(&path, history).unwrap();
                let mut watch = Watch::new(path.clone());
                watch.seed(receipt.clone());
                assert_eq!(
                    poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
                    receipt.is_none().then(|| Some("Native fallback".into())),
                    "fallback {fallback}, receipt {receipt:?}"
                );
                let mut records =
                    line(json!({"type":"custom-title","sessionId":"s1","customTitle":""}));
                records.extend(line(
                    json!({"type":"user","sessionId":"s1","message":{"content":"Later user text"}}),
                ));
                fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap()
                    .write_all(&records)
                    .unwrap();
                assert_eq!(
                    poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
                    receipt.is_some().then(|| Some("Native fallback".into())),
                    "fallback {fallback}, receipt {receipt:?}"
                );
            }
        }
    }

    #[test]
    fn hook_checkpoint_does_not_hide_a_new_rename_or_republish_history() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        let historical = line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"}));
        for seed in [Some("Current".into()), None] {
            fs::write(&path, &historical).unwrap();
            let mut watch = Watch::new(path.clone());
            watch.seed(seed);
            assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
            // Reusing an old value is still a new authoritative rename.
            fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&historical)
                .unwrap();
            assert_eq!(
                poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
                Some(Some("Old".into()))
            );
        }
        fs::remove_file(&path).unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(Some("Startup".into()));
        fs::write(&path, &historical).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Old".into()))
        );
    }

    #[test]
    fn hook_checkpoint_is_receipt_time_eof_not_a_later_scan_boundary() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        let mut bytes = line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"}));
        let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
        while bytes.len() < READ_LIMIT as usize * 2 {
            bytes.extend_from_slice(&filler);
        }
        fs::write(&path, bytes).unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(Some("Hook name".into()));
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&line(
                json!({"type":"custom-title","sessionId":"s1","customTitle":"After checkpoint"}),
            ))
            .unwrap();
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("After checkpoint".into()))
        );
    }

    #[test]
    fn a_hook_clear_does_not_resurrect_an_old_explicit_title() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        fs::write(
            &path,
            line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
        )
        .unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(None);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&line(
                json!({"type":"ai-title","sessionId":"s1","aiTitle":"New automatic"}),
            ))
            .unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("New automatic".into()))
        );
    }

    #[test]
    fn native_explicit_clear_and_index_fallback_keep_source_precedence() {
        let index = Some(Some("Stale index rename".into()));
        let mut native = CurrentName {
            explicit: None,
            automatic: Some("Native default".into()),
            use_index_automatic: false,
        };
        assert_eq!(
            native.display_name(&None, &None).as_deref(),
            Some("Native default")
        );
        assert_eq!(
            native.display_name(&index, &None).as_deref(),
            Some("Stale index rename")
        );
        native.explicit = Some(Some("Current native rename".into()));
        assert_eq!(
            native.display_name(&index, &None).as_deref(),
            Some("Current native rename")
        );
        native.explicit = Some(None);
        assert_eq!(
            native.display_name(&index, &None).as_deref(),
            Some("Native default")
        );
        native.automatic = None;
        assert_eq!(native.display_name(&index, &None), None);
    }

    #[test]
    fn names_are_bounded_plain_text_not_terminal_control_sequences() {
        assert_eq!(clean(" \x1b\n会话\r\t "), Some("会话".into()));
        assert_eq!(clean(" \n\t"), None);
        assert_eq!(clean(&"界".repeat(300)).unwrap().chars().count(), 256);
    }

    #[test]
    fn claude_preserves_explicit_names_across_windows_and_honors_a_clear() {
        let reader = adapter(TerminalAgentKind::ClaudeCode);
        let mut cache = Cache::default();
        let mut bytes = line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Automatic"}));
        bytes.extend(line(
            json!({"type":"custom-title","sessionId":"s1","customTitle":"My task"}),
        ));
        bytes.extend(line(
            json!({"type":"custom-title","sessionId":"other","customTitle":"Foreign"}),
        ));
        assert_eq!(
            reader.session_name(&bytes, "s1", &mut cache),
            Some(Some("My task".into()))
        );
        assert_eq!(
            reader.session_name(
                &line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"New automatic"})),
                "s1",
                &mut cache
            ),
            Some(Some("My task".into()))
        );
        assert_eq!(
            reader.session_name(
                &line(json!({"type":"custom-title","sessionId":"s1","customTitle":""})),
                "s1",
                &mut cache
            ),
            Some(Some("New automatic".into()))
        );
        assert_eq!(
            reader.session_name(
                &line(json!({"type":"ai-title","sessionId":"s1","aiTitle":""})),
                "s1",
                &mut cache
            ),
            Some(None)
        );
        let mut fresh = Cache::default();
        assert_eq!(
            reader.session_name(
                &line(
                    json!({"type":"user","sessionId":"s1","message":{"content":"Native default label"}})
                ),
                "s1",
                &mut fresh
            ),
            Some(Some("Native default label".into()))
        );
    }

    #[test]
    fn codex_uses_latest_matching_index_record_including_an_empty_name() {
        let reader = adapter(TerminalAgentKind::Codex);
        let mut cache = Cache::default();
        let mut bytes = line(json!({"id":"s1","thread_name":"Before","updated_at":"later"}));
        bytes.extend(line(
            json!({"id":"s1","thread_name":"After","updated_at":"earlier"}),
        ));
        bytes.extend(line(json!({"id":"foreign","thread_name":"Foreign"})));
        assert_eq!(
            reader.session_name(&bytes, "s1", &mut cache),
            Some(Some("After".into()))
        );
        bytes.extend(line(json!({"id":"s1","thread_name":""})));
        assert_eq!(reader.session_name(&bytes, "s1", &mut cache), Some(None));
        assert_eq!(reader.session_name(&bytes, "missing", &mut cache), None);
    }

    #[test]
    fn watch_scans_in_bounded_ticks_and_follows_idle_renames_without_hooks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        let mut bytes =
            line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Original"}));
        let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
        while bytes.len() < READ_LIMIT as usize * 2 {
            bytes.extend_from_slice(&filler);
        }
        bytes.extend(line(
            json!({"type":"ai-title","sessionId":"s1","aiTitle":"Not the rename"}),
        ));
        bytes.extend(line(
            json!({"type":"custom-title","sessionId":"s1","customTitle":"Current"}),
        ));
        fs::write(&path, &bytes).unwrap();
        let mut watch = Watch::new(path.clone());
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert!(watch.offset <= READ_LIMIT);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Current".into()))
        );
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&line(
            json!({"type":"custom-title","sessionId":"s1","customTitle":"Renamed while idle"}),
        ))
        .unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Renamed while idle".into()))
        );
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    }

    #[test]
    fn an_explicit_clear_waits_for_the_current_automatic_title_at_eof() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("transcript.jsonl");
        let sidecar = directory.path().join("s1/custom-title.json");
        fs::create_dir(sidecar.parent().unwrap()).unwrap();
        fs::write(sidecar, r#"{"customTitle":""}"#).unwrap();
        let mut bytes = line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Historical"}));
        let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
        while bytes.len() < READ_LIMIT as usize * 2 {
            bytes.extend_from_slice(&filler);
        }
        bytes.extend(line(
            json!({"type":"ai-title","sessionId":"s1","aiTitle":"Current"}),
        ));
        fs::write(&path, bytes).unwrap();
        let mut watch = Watch::new(path);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Current".into()))
        );
    }

    #[test]
    fn watch_reloads_a_growing_in_place_rewrite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session_index.jsonl");
        fs::write(&path, line(json!({"id":"s1","thread_name":"Before"}))).unwrap();
        let mut watch = Watch::new(path.clone());
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Before".into()))
        );
        let mut replacement = line(json!({"id":"s1","thread_name":"After a rewrite"}));
        replacement.extend(line(json!({"id":"foreign","thread_name":"Padding"})));
        fs::write(&path, replacement).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("After a rewrite".into()))
        );
        fs::write(&path, line(json!({"id":"s1","thread_name":"Short"}))).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Short".into()))
        );
    }

    #[test]
    fn watch_rejects_non_regular_descriptors_without_waiting_for_a_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("not-a-transcript");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let mut watch = Watch::new(path);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        assert_eq!(watch.offset, 0);
    }

    #[test]
    fn watch_handles_split_records_oversize_lines_and_file_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session_index.jsonl");
        fs::write(&path, b"{\"id\":\"s1\",\"thread_name\":\"Incomplete").unwrap();
        let mut watch = Watch::new(path.clone());
        assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"\"}\n").unwrap();
        file.write_all(&line(
            json!({"id":"s1","thread_name":"x".repeat(LINE_LIMIT)}),
        ))
        .unwrap();
        file.write_all(&line(json!({"id":"foreign","thread_name":"Foreign"})))
            .unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Incomplete".into()))
        );
        fs::remove_file(&path).unwrap();
        assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
        fs::write(&path, line(json!({"id":"s1","thread_name":"Replacement"}))).unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::Codex, "s1"),
            Some(Some("Replacement".into()))
        );
    }
}
