//! Core workspace observation intake and localization dispatch.

use octarium_domain::settings::locale::SupportedLocale;

use crate::runtime::{Worker, connection::Connection, failure::Failure};

impl Connection {
    /// Transcript rows are projected strings, so the locale has to reach feature
    /// workers: a change reprojects every live reading.
    pub(crate) fn set_locale(&self, locale: SupportedLocale) {
        if let Ok(mut slot) = self.locale.lock() {
            *slot = locale;
        }
    }
}

impl Worker {
    /// Localization is a presentation input, not an observation.
    pub(super) fn apply_locale(&mut self) {
        let Ok(locale) = self.locale.lock().map(|slot| *slot) else {
            return;
        };
        if locale == self.locale_applied {
            return;
        }
        self.locale_applied = locale;
        self.with_workspace_runtime(|worker, ws| {
            let scope_healthy = worker.scope_healthy();
            let mut turn = crate::runtime::lifecycle::WorkerTurn {
                stop: &worker.stop,
                request: &worker.request,
                active_request: worker.model.request,
                scope_healthy,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.workers_mut().event(
                octarium_ui_core::runtime::worker::WorkerEvent::LocaleChanged(locale),
                &mut turn,
            );
        });
    }

    pub(super) fn events(&mut self) -> Result<bool, Failure> {
        let Some(observation) = &mut self.observation else {
            return Ok(false);
        };
        let mut changed = observation.observer.poll(&observation.backend);
        if observation.observer.is_released() {
            return Err(Failure::new(
                crate::logging::FailureCause::Released,
                "Workspace observation released. Select it again to reacquire.",
            ));
        }
        if observation.observer.is_closed() {
            let state_error = observation.observer.error().cloned();
            let cause = observation
                .workspace
                .invalidation()
                .map(|failure| {
                    if failure.reason == crate::InvalidationReason::ObservationFailed {
                        crate::logging::FailureCause::Observation(failure.error_code)
                    } else {
                        crate::logging::FailureCause::Link(failure.reason, failure.error_code)
                    }
                })
                .unwrap_or_else(|| {
                    crate::logging::FailureCause::Observation(
                        state_error.as_ref().map(|error| error.code),
                    )
                });
            return Err(Failure::new(
                cause,
                state_error
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "Workspace connection closed. Reconnect explicitly.".into()),
            ));
        }
        if self.model.service.as_ref() != Some(&observation.service) {
            changed = true;
        }
        if observation.observer.is_refreshing() {
            return Ok(changed);
        }
        if let Some(error) = observation.observer.error() {
            let error = error.to_string();
            changed |= self.model.error.as_ref() != Some(&error);
            self.model.error = Some(error);
        }
        if let Some(registry) = observation.observer.take_registry().cloned() {
            if self
                .daemons
                .update_registry_for(&observation.daemon_service, &registry)
                && self.model.registry_service.as_ref() == Some(&observation.daemon_service)
            {
                self.model
                    .registry(&observation.daemon_service.backend, &registry);
            }
            changed = true;
        }
        if observation.observer.snapshot().is_some() {
            self.has_observed_content = true;
            if let Some(hints) = observation.initial_hints.take()
                && let Some(mut observation) = self.observation.take()
            {
                self.reveal_workspace(&mut observation, hints);
                self.observation = Some(observation);
                changed = true;
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    //! Production Worker projection/intent regressions without a daemon or native window.
    use std::{
        sync::{Arc, atomic::Ordering},
        thread,
        time::{Duration, Instant},
    };

    use octarium_api::{BackendId, WorkspaceKey, snapshots::RegistrySnapshot};
    use octarium_domain::settings::file_tree::{
        FileTreePreferenceChange as Change, FileTreePreferences,
        FileTreeSortDirection as Direction, FileTreeSortField as Field,
    };
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use octarium_ui_files::{
        DirectoryReplica, DirectoryUpdate, FilesTreePath, TreeProjectionKey,
        browser::{Disclosure, FileBrowser, FilesAction, FilesIntent, FilesScope, FilesView},
        runtime::{FilesHandle, FilesPublication},
    };
    use octarium_ui_settings::preferences::{Preferences, Update};

    use crate::ipc::backend::RemoteWorkspace;

    use super::*;

    fn store(path: &std::path::Path) -> octarium_client_store::ClientPreferenceStore {
        octarium_client_store::ClientPreferenceStore::remote(
            path,
            BackendId::parse("close-custody").unwrap(),
            None,
            || Ok(RegistrySnapshot::default()),
        )
        .unwrap()
    }
    fn until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(Instant::now() < deadline, "Files projection timed out");
            thread::sleep(Duration::from_millis(4));
        }
    }
    fn scope() -> FilesScope {
        FilesScope {
            workspace: WorkspaceKey {
                backend: BackendId::parse("close-custody").unwrap(),
                workspace: octarium_domain::workspace::WorkspaceId::parse("one").unwrap(),
            },
            request: 1,
            incarnation: 1,
        }
    }
    #[derive(Default)]
    struct EmptyReplica {
        pending: Vec<DirectoryUpdate>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    }
    impl DirectoryReplica for EmptyReplica {
        fn set_interest(&mut self, dirs: Vec<(std::path::PathBuf, u64)>) {
            self.pending
                .extend(dirs.into_iter().map(|(path, token)| DirectoryUpdate {
                    path,
                    token,
                    entries: Ok(vec![]),
                }));
            if let Some(w) = &self.wake {
                w();
            }
        }
        fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String> {
            Ok(std::mem::take(&mut self.pending))
        }
        fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
            self.wake = Some(wake);
        }
    }
    fn install_files(worker: &mut Worker) -> FilesHandle<RemoteWorkspace> {
        let env = octarium_ui_core::runtime::worker::RuntimeEnv {
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            worker_notify: Arc::new(tokio::sync::Notify::new()),
            ui_wake: worker.ui_wake.clone(),
            client_directory: std::path::PathBuf::new(),
        };
        let (files, files_feature) = octarium_ui_files::plugin::build::<RemoteWorkspace, _>(
            &env,
            crate::persistence::preferences::ClientDraftPersistenceHost,
        );
        worker.with_workspace_runtime(|_, ws| {
            ws.workers_mut().register(Box::new(files_feature));
        });
        files
    }
    fn actor(worker: &mut Worker, files: &FilesHandle<RemoteWorkspace>) {
        let scope = scope();
        files.install_browser_for_test(
            scope.clone(),
            FileBrowser::subscribe(
                scope,
                "root".into(),
                || Ok(Box::new(EmptyReplica::default())),
                worker.request.clone(),
                FileTreePreferences::default(),
                Disclosure {
                    expanded: vec![],
                    save: Box::new(|_, _| Ok(())),
                },
                || {},
            )
            .unwrap(),
        );
        until(|| {
            worker.poll_features();
            let view = files.snapshot().value.view;
            view.tree.is_some() && view.loading.is_none()
        });
    }

    #[test]
    fn bootstrap_preference_failure_is_projected_without_replacing_tree_error() {
        let preferences =
            Preferences::start(|| Err("preference bootstrap refused".into())).unwrap();
        let local = preferences.local_state();
        until(|| matches!(preferences.take(), Some(Update::Error(_))));
        let mut worker = crate::runtime::tests::worker();
        let files = install_files(&mut worker);
        files.install_preferences(Arc::new(
            crate::persistence::preferences::LocalFileTreePreferences(local),
        ));
        files.install_browser_for_test(
            scope(),
            FileBrowser::subscribe(
                scope(),
                "root".into(),
                || Err("tree observation failed".into()),
                worker.request.clone(),
                FileTreePreferences::default(),
                Disclosure {
                    expanded: vec![],
                    save: Box::new(|_, _| Ok(())),
                },
                || {},
            )
            .unwrap(),
        );
        until(|| {
            worker.poll_features();
            files.snapshot().value.view.error.is_some()
        });
        let view = files.snapshot().value.view;
        assert_eq!(view.error.as_deref(), Some("tree observation failed"));
        assert_eq!(
            view.preferences_error.as_deref(),
            Some("preference bootstrap refused")
        );
        assert!(
            !worker.poll_features(),
            "same error must not republish on every frame"
        );
    }

    #[test]
    fn retryable_preference_recovery_clears_preferences_error_and_hydrates_file_tree() {
        let dir = tempfile::tempdir().unwrap();
        let original = store(&dir.path().join("client-state-v4.json"));
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = attempts.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let preferences = Preferences::start_with_local_retry_on(
            runtime.handle(),
            || Ok(Default::default()),
            move || {
                if count.fetch_add(1, Ordering::AcqRel) == 0 {
                    Err("daemon management connect: external daemon is unavailable; this profile has no start authority".into())
                } else {
                    Ok(original.clone())
                }
            },
        )
        .unwrap();
        until(|| matches!(preferences.take(), Some(Update::LocalLoaded(Ok(_)))));
        preferences.activate();
        until(|| matches!(preferences.take(), Some(Update::Error(_))));
        let local = preferences.local_state();
        let mut worker = crate::runtime::tests::worker();
        let files = install_files(&mut worker);
        files.install_preferences(Arc::new(
            crate::persistence::preferences::LocalFileTreePreferences(local.clone()),
        ));
        files.publish_for_test(
            ScopeStamp {
                request: 1,
                service: None,
                workspace: Some(scope().workspace),
            },
            FilesPublication {
                view: FilesView {
                    scope: Some(scope()),
                    ..Default::default()
                },
                editor_error: None,
            },
        );
        // Drive the runtime projection directly once installed.
        files.install_browser_for_test(
            scope(),
            FileBrowser::subscribe(
                scope(),
                "root".into(),
                || Ok(Box::new(EmptyReplica::default())),
                worker.request.clone(),
                FileTreePreferences::default(),
                Disclosure {
                    expanded: vec![],
                    save: Box::new(|_, _| Ok(())),
                },
                || {},
            )
            .unwrap(),
        );
        assert!(worker.poll_features());
        assert!(files.snapshot().value.view.preferences_error.is_some());

        local.retry_open();
        until(|| matches!(preferences.take(), Some(Update::Recovered(_))));
        assert!(worker.poll_features());
        assert!(files.snapshot().value.view.preferences_error.is_none());
        assert!(local.file_tree().is_some());
    }

    #[test]
    fn writer_failure_survives_actor_progress_and_keeps_exact_admission_diagnostic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let original = store(&path);
        let preferences = Preferences::start(move || Ok(original)).unwrap();
        until(|| matches!(preferences.take(), Some(Update::Loaded(_))));
        let local = preferences.local_state();
        let mut worker = crate::runtime::tests::worker();
        let files = install_files(&mut worker);
        files.install_preferences(Arc::new(
            crate::persistence::preferences::LocalFileTreePreferences(local.clone()),
        ));
        actor(&mut worker, &files);
        std::fs::write(&path, b"corrupt input").unwrap();
        let expected = FileTreePreferences {
            field: Field::Modified,
            ..Default::default()
        };
        let request = |key| FilesIntent {
            scope: scope(),
            key,
            action: FilesAction::SetPreferences(Change::SortField(Field::Modified)),
        };
        files
            .submit(request(TreeProjectionKey::Node(FilesTreePath::Root)))
            .unwrap();
        files
            .submit(request(TreeProjectionKey::Node(
                FilesTreePath::entry("child").unwrap(),
            )))
            .unwrap();
        worker.poll_features();
        until(|| local.error().is_some());
        until(|| {
            worker.poll_features();
            files.snapshot().value.view.preferences == expected
        });
        let view = files.snapshot().value.view;
        assert_eq!(
            view.error.as_deref(),
            Some("File-tree preferences require the current root")
        );
        assert_eq!(view.preferences_error, local.error());
        assert!(view.preferences_error.is_some());
        assert_eq!(std::fs::read(path).unwrap(), b"corrupt input");
    }

    #[test]
    fn runtime_rapid_preference_intents_compose_from_owner_and_reject_stale_targets() {
        let dir = tempfile::tempdir().unwrap();
        let original = store(&dir.path().join("client-state-v4.json"));
        let preferences = Preferences::start(move || Ok(original)).unwrap();
        until(|| matches!(preferences.take(), Some(Update::Loaded(_))));
        let local = preferences.local_state();
        let mut worker = crate::runtime::tests::worker();
        let files = install_files(&mut worker);
        files.install_preferences(Arc::new(
            crate::persistence::preferences::LocalFileTreePreferences(local.clone()),
        ));
        actor(&mut worker, &files);
        let intent = |scope, key, change| FilesIntent {
            scope,
            key,
            action: FilesAction::SetPreferences(change),
        };
        let root = TreeProjectionKey::Node(FilesTreePath::Root);
        for change in [
            Change::SortField(Field::Type),
            Change::ToggleDirection,
            Change::ToggleHidden,
            Change::ToggleHidden,
        ] {
            files.submit(intent(scope(), root.clone(), change)).unwrap();
        }
        worker.poll_features();
        let expected = FileTreePreferences {
            field: Field::Type,
            direction: Direction::Descending,
            show_hidden: true,
        };
        assert_eq!(local.file_tree(), Some(expected));
        until(|| {
            worker.poll_features();
            files.snapshot().value.view.preferences == expected
        });
        let mut stale = scope();
        stale.incarnation += 1;
        files
            .submit(intent(stale, root, Change::ToggleHidden))
            .unwrap();
        files
            .submit(intent(
                scope(),
                TreeProjectionKey::Node(FilesTreePath::entry("foreign").unwrap()),
                Change::ToggleHidden,
            ))
            .unwrap();
        worker.poll_features();
        assert_eq!(local.file_tree(), Some(expected));
        assert!(
            files
                .snapshot()
                .value
                .view
                .error
                .as_ref()
                .unwrap()
                .contains("current root")
        );
    }
}
