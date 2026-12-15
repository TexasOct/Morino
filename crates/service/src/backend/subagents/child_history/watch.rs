//! Bounded native invalidation, independent of the history reader and backend tick rate.
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use octarium_sync::PoisonExt;

#[derive(Default)]
struct Signals {
    dirty: bool,
    failure: Option<String>,
    closed: bool,
}

pub(in crate::backend) struct HistoryWatch {
    native: Option<RecommendedWatcher>,
    signals: Arc<Mutex<Signals>>,
    loading: bool,
}

impl HistoryWatch {
    pub(in crate::backend) fn new(path: &Path) -> Self {
        let mut watch = Self::pending();
        // Register the exact parent rather than the file inode, so atomic replacement,
        // temporary absence and a final commit after a terminal receipt are observed.
        // Canonicalization is for matching native event paths only, never read authority.
        let registered = (|| {
            if matches!(
                RecommendedWatcher::kind(),
                notify::WatcherKind::PollWatcher | notify::WatcherKind::NullWatcher
            ) {
                return Err("native child history monitoring is unsupported".to_owned());
            }
            let parent = path
                .parent()
                .ok_or("child history has no parent directory")?
                .canonicalize()
                .map_err(|error| error.to_string())?;
            let target = parent.join(path.file_name().ok_or("child history has no filename")?);
            let signals = watch.signals.clone();
            let watched_parent = parent.clone();
            let mut native = notify::recommended_watcher(move |event| {
                signal(&signals, &target, &watched_parent, event);
            })
            .map_err(|error| error.to_string())?;
            native
                .watch(&parent, RecursiveMode::NonRecursive)
                .map_err(|error| error.to_string())?;
            Ok(native)
        })();
        match registered {
            Ok(native) => watch.native = Some(native),
            Err(error) => watch.signals.lock_or_recover().failure = Some(diagnostic(&error)),
        }
        watch
    }

    fn pending() -> Self {
        Self {
            native: None,
            signals: Arc::new(Mutex::new(Signals {
                // The first snapshot is scheduled only after registration returns.
                dirty: true,
                ..Default::default()
            })),
            loading: false,
        }
    }

    pub(in crate::backend) fn begin_read(&mut self) -> bool {
        let mut signals = self.signals.lock_or_recover();
        if self.loading || !signals.dirty || signals.closed {
            return false;
        }
        signals.dirty = false;
        self.loading = true;
        let failed = signals.failure.is_some();
        drop(signals);
        if failed {
            // A failing watcher gets one reconciliation and then manual Refresh;
            // it must not become a retry loop or a silently degraded polling source.
            self.native.take();
        }
        true
    }

    pub(in crate::backend) fn finish_read(&mut self) {
        self.loading = false;
        // Do not clear dirty here: a notification may have arrived during the read.
    }

    pub(in crate::backend) fn failure(&self) -> Option<String> {
        self.signals.lock_or_recover().failure.clone()
    }
}

fn diagnostic(error: &str) -> String {
    format!(
        "Child history monitoring unavailable: {}. Use Refresh to retry.",
        error.chars().take(1024).collect::<String>()
    )
}

fn signal(signals: &Mutex<Signals>, target: &Path, parent: &Path, event: notify::Result<Event>) {
    let mut signals = signals.lock_or_recover();
    if signals.closed || signals.failure.is_some() {
        return;
    }
    match event {
        Err(error) => {
            signals.failure = Some(diagnostic(&error.to_string()));
            signals.dirty = true;
        }
        Ok(event) => {
            // Reads themselves generate Access events on some backends. Ignore them
            // to avoid a read -> notification -> read feedback loop.
            if event.kind.is_access() {
                return;
            }
            let parent_removed = event.paths.iter().any(|path| path == parent)
                && (event.kind.is_remove()
                    || matches!(
                        event.kind,
                        notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                    ));
            if parent_removed {
                signals.failure = Some(diagnostic(
                    "watched parent directory was removed or renamed",
                ));
            }
            if parent_removed
                || event.need_rescan()
                || event.paths.is_empty()
                || event
                    .paths
                    .iter()
                    .any(|path| path == target || path == parent)
            {
                // One bit regardless of burst size, including while a read is in flight.
                signals.dirty = true;
            }
        }
    }
}

impl Drop for HistoryWatch {
    fn drop(&mut self) {
        self.signals.lock_or_recover().closed = true;
        // Native Drop unsubscribes/stops the platform watcher. The callback's closed
        // latch also rejects a racing delivery while the native thread is shutting down.
        self.native.take();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use notify::{
        EventKind,
        event::{AccessKind, Flag, ModifyKind},
    };

    use super::*;
    use crate::domain::SessionId;

    fn deliver(watch: &HistoryWatch, event: notify::Result<Event>) {
        signal(
            &watch.signals,
            Path::new("/sessions/child.jsonl"),
            Path::new("/sessions"),
            event,
        );
    }

    fn changed() -> notify::Result<Event> {
        Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path("/sessions/child.jsonl".into()))
    }

    #[test]
    fn registration_precedes_initial_snapshot_and_dirty_during_read_is_not_lost() {
        let mut watch = HistoryWatch::pending();
        // A notification after registration but before the initial read is coalesced.
        deliver(&watch, changed());
        assert!(watch.begin_read());
        for _ in 0..100_000 {
            deliver(&watch, changed());
        }
        assert!(!watch.begin_read());
        watch.finish_read();
        assert!(watch.begin_read());
        watch.finish_read();
        for _ in 0..1000 {
            assert!(
                !watch.begin_read(),
                "idle must never schedule another file read"
            );
        }
    }

    #[test]
    fn exact_paths_access_feedback_and_rescan() {
        let mut watch = HistoryWatch::pending();
        assert!(watch.begin_read());
        watch.finish_read();
        deliver(
            &watch,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path("/sessions/sibling.jsonl".into())),
        );
        deliver(
            &watch,
            Ok(Event::new(EventKind::Access(AccessKind::Read))
                .add_path("/sessions/child.jsonl".into())),
        );
        assert!(!watch.begin_read());
        deliver(
            &watch,
            Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)),
        );
        assert!(watch.begin_read());
        watch.finish_read();
        assert!(!watch.begin_read());
    }

    #[test]
    fn errors_are_bounded_observable_and_not_a_retry_loop() {
        let mut watch = HistoryWatch::pending();
        assert!(watch.begin_read());
        deliver(&watch, Err(notify::Error::generic(&"x".repeat(100_000))));
        assert!(watch.failure().unwrap().len() < 1200);
        watch.finish_read();
        assert!(watch.begin_read());
        watch.finish_read();
        for _ in 0..1000 {
            deliver(&watch, changed());
            deliver(&watch, Err(notify::Error::generic("still broken")));
            assert!(!watch.begin_read());
        }
        let signals = watch.signals.clone();
        drop(watch);
        assert!(signals.lock().unwrap().closed);
    }

    #[test]
    fn missing_parent_has_one_manual_snapshot_and_visible_registration_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut watch = HistoryWatch::new(&dir.path().join("missing/child.jsonl"));
        assert!(watch.failure().unwrap().contains("Use Refresh"));
        assert!(watch.begin_read());
        watch.finish_read();
        assert!(!watch.begin_read());
    }

    #[test]
    fn parent_removal_reconciles_once_and_reports_lost_monitoring() {
        let mut watch = HistoryWatch::pending();
        assert!(watch.begin_read());
        watch.finish_read();
        deliver(
            &watch,
            Ok(
                Event::new(EventKind::Remove(notify::event::RemoveKind::Folder))
                    .add_path("/sessions".into()),
            ),
        );
        assert!(watch.failure().unwrap().contains("parent directory"));
        assert!(watch.begin_read());
        watch.finish_read();
        assert!(!watch.begin_read());
    }

    fn wait_for_read(watch: &mut HistoryWatch) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !watch.begin_read() {
            assert!(
                Instant::now() < deadline,
                "native notification not delivered: {:?}",
                watch.failure()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn actual_native_append_atomic_replace_partial_tail_final_commit_and_cleanup() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("child.jsonl");
        let session = SessionId("child".into());
        let workspace = octarium_domain::workspace::WorkspaceId::new();
        let header = format!(
            "{}\n",
            serde_json::json!({"type":"session","version":3,"id":"child","cwd":dir.path()})
        );
        std::fs::write(&path, &header).unwrap();
        let mut watch = HistoryWatch::new(&path);
        assert!(watch.failure().is_none(), "{:?}", watch.failure());
        assert!(watch.begin_read());
        let first = crate::backend::subagents::child_history::read_child(
            &crate::pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &workspace,
            &path,
            &session,
            None,
        )
        .unwrap();
        watch.finish_read();
        assert!(first.entries.is_empty());

        // Open the existing path, then append a partial tail while no read is scheduled.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{{").unwrap();
        drop(file);
        wait_for_read(&mut watch);
        assert!(
            crate::backend::subagents::child_history::read_child(
                &crate::pi::agent::catalog::PiCatalog::default(),
                dir.path(),
                &workspace,
                &path,
                &session,
                None,
            )
            .is_err()
        );
        watch.finish_read();

        // Atomic replacement must follow the registered filename, not the old inode.
        let replacement = dir.path().join("replacement.tmp");
        let message = serde_json::json!({"type":"message","id":"m0","parentId":null,"message":{"role":"user","content":"committed"}});
        std::fs::write(&replacement, format!("{header}{message}\n")).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let good = loop {
            wait_for_read(&mut watch);
            let batch = crate::backend::subagents::child_history::read_child(
                &crate::pi::agent::catalog::PiCatalog::default(),
                dir.path(),
                &workspace,
                &path,
                &session,
                None,
            )
            .unwrap();
            watch.finish_read();
            if batch.entries.len() == 1 {
                break batch;
            }
            assert!(Instant::now() < deadline);
        };
        assert_eq!(good.entries[0].meta.id.as_deref(), Some("m0"));

        // A producer may announce terminal before persistence. The subscription stays
        // live and adopts the final committed record without a timer or another inspect.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "{}", serde_json::json!({"type":"message","id":"m1","parentId":"m0","message":{"role":"assistant","content":"final"}})).unwrap();
        drop(file);
        wait_for_read(&mut watch);
        let final_batch = crate::backend::subagents::child_history::read_child(
            &crate::pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &workspace,
            &path,
            &session,
            Some("m1"),
        )
        .unwrap();
        watch.finish_read();
        assert_eq!(final_batch.entries.len(), 2);
        assert_eq!(final_batch.leaf_id.as_deref(), Some("m1"));
        let signals = watch.signals.clone();
        drop(watch);
        assert!(signals.lock().unwrap().closed);
        let before = signals.lock().unwrap().dirty;
        std::fs::write(&path, &header).unwrap();
        signal(&signals, &path, dir.path(), changed());
        assert_eq!(signals.lock().unwrap().dirty, before);
    }
}
