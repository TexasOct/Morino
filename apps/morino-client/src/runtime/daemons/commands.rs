//! Mailbox command routing between `Connection` and `DaemonPool`.

use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::Instant,
};

use morino_api::BackendId;

use crate::{
    daemon::{HostColor, ProfileCatalog, ProfileDraft, ProfileId},
    runtime::{PaneIntent, Worker, connection::Connection},
};

pub(super) type DialReply = SyncSender<Result<(), String>>;

pub(in crate::runtime) enum Command {
    Connect {
        id: ProfileId,
        result: SyncSender<Result<(), String>>,
    },
    AddPairedAndConnect {
        draft: ProfileDraft,
        expected_backend: BackendId,
        result: SyncSender<Result<(), String>>,
    },
    #[cfg(feature = "service-tests")]
    AddUrlAndConnect {
        id: ProfileId,
        label: String,
        url: String,
        result: SyncSender<Result<(), String>>,
    },
    Disconnect {
        id: ProfileId,
    },
    ProbeOffline,
    ProbeLatency,
    RevalidateNow,
    #[cfg(any(test, feature = "service-tests"))]
    Reload,
    LoadProfiles {
        result: SyncSender<Result<ProfileCatalog, String>>,
    },
    EditProfiles {
        revision: u64,
        change: ProfileChange,
        result: SyncSender<Result<ProfileCatalog, String>>,
    },
    NotificationsCommand {
        backend: BackendId,
        command: morino_api::notifications::NotificationCommand,
        result: SyncSender<Result<morino_api::notifications::NotificationCommandOutcome, String>>,
    },
}

pub(crate) enum ProfileChange {
    #[allow(dead_code)]
    Add(ProfileDraft),
    Update(ProfileId, ProfileDraft),
    UpdateAppearance {
        id: ProfileId,
        label: Option<String>,
        color: Option<Option<HostColor>>,
    },
    SetLocalColor(Option<HostColor>),
    Remove(ProfileId),
}

fn mailbox_command(command: Command) -> PaneIntent {
    PaneIntent::with_refusal(
        command,
        |command, worker| worker.dispatch_daemon_command(command),
        |command| match command {
            Command::Connect { result, .. } | Command::AddPairedAndConnect { result, .. } => {
                let _ = result.try_send(Err("The worker stopped before connecting".into()));
            }
            #[cfg(feature = "service-tests")]
            Command::AddUrlAndConnect { result, .. } => {
                let _ = result.try_send(Err("The worker stopped before connecting".into()));
            }
            Command::LoadProfiles { result, .. } | Command::EditProfiles { result, .. } => {
                let _ = result.try_send(Err(
                    "The worker stopped before processing the host profiles".into(),
                ));
            }
            Command::NotificationsCommand { result, .. } => {
                let _ = result.try_send(Err(
                    "The worker stopped before updating notification state".into(),
                ));
            }
            _ => {}
        },
    )
}

impl Worker {
    fn dispatch_daemon_command(&mut self, command: Command) {
        if matches!(&command, Command::RevalidateNow) {
            let now = Instant::now();
            self.observation_retry.reset_and_retry_now(now);
            self.last_revalidate = None;
            self.maybe_emit_revalidate(
                morino_ui_core::runtime::activity::RevalidateReason::LinkVerified,
            );
            return;
        }
        if matches!(&command, Command::ProbeOffline) {
            let now = Instant::now();
            if !self.model.connected
                && (self.reconnect.next_at.is_some() || self.reconnect.exhausted)
            {
                self.reconnect.retry_now(now);
                self.model.reconnect = self.reconnect.snapshot();
            }
            if self.observation_retry.next_at.is_some() {
                self.observation_retry.retry_now(now);
            }
        }
        let active_disconnect = match &command {
            Command::Disconnect { id } => self
                .model
                .selected
                .as_ref()
                .is_some_and(|key| self.daemons.profile_backend(id) == Some(&key.backend)),
            _ => false,
        };
        // An opening workspace has no observation ServiceId yet. Use
        // its selected backend so removing the host also fences that open.
        let edited_backend = if matches!(&command, Command::EditProfiles { .. }) {
            self.model
                .selected
                .as_ref()
                .map(|key| key.backend.clone())
                .filter(|backend| self.daemons.owns_backend(backend))
        } else {
            None
        };
        let detach_startup = self.daemons.handle_command(command, &self.backend);
        if detach_startup {
            self.detach_startup_profile();
        } else if active_disconnect
            || edited_backend.is_some_and(|backend| !self.daemons.owns_backend(&backend))
        {
            self.disconnect_selected_daemon();
        }
    }
}

impl Connection {
    pub(crate) fn wake_worker(&self) {
        self.worker_notify.notify_one();
    }

    pub(crate) fn load_daemon_profiles(
        &self,
    ) -> Result<Receiver<Result<ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| Command::LoadProfiles { result })
    }

    pub(crate) fn edit_daemon_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<Receiver<Result<ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| Command::EditProfiles {
            revision,
            change,
            result,
        })
    }

    fn daemon_profiles(
        &self,
        command: impl FnOnce(SyncSender<Result<ProfileCatalog, String>>) -> Command,
    ) -> Result<Receiver<Result<ProfileCatalog, String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(command(sender)))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    /// Connect a registered daemon profile inside the worker without touching UI threads.
    pub(crate) fn connect_daemon(
        &self,
        id: ProfileId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::Connect { id, result: sender }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    pub(crate) fn add_paired_and_connect(
        &self,
        draft: ProfileDraft,
        expected_backend: BackendId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::AddPairedAndConnect {
                draft,
                expected_backend,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[cfg(feature = "service-tests")]
    pub(crate) fn add_daemon_url(
        &self,
        id: ProfileId,
        label: String,
        url: String,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::AddUrlAndConnect {
                id,
                label,
                url,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    pub(crate) fn disconnect_daemon(&self, id: ProfileId) -> Result<(), String> {
        self.panes
            .try_send(mailbox_command(Command::Disconnect { id }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }

    pub(crate) fn probe_offline_daemons(&self) {
        if self
            .panes
            .try_send(mailbox_command(Command::ProbeOffline))
            .is_ok()
        {
            self.wake_worker();
        }
    }

    pub(crate) fn probe_daemon_latency(&self) -> bool {
        if self
            .panes
            .try_send(mailbox_command(Command::ProbeLatency))
            .is_ok()
        {
            self.wake_worker();
            true
        } else {
            false
        }
    }

    pub(crate) fn revalidate_now(&self) -> bool {
        if self
            .panes
            .try_send(mailbox_command(Command::RevalidateNow))
            .is_ok()
        {
            self.wake_worker();
            true
        } else {
            false
        }
    }

    pub(crate) fn send_platform_signal(
        &self,
        signal: morino_ui_core::runtime::activity::PlatformSignal,
    ) {
        if let Ok(mut pending) = self.platform_signals.lock() {
            pending.push_back(signal);
        }
        self.wake_worker();
    }

    /// Sends a non-replayed backend-scoped `notifications.command` to the host.
    pub(crate) fn send_notification_command(
        &self,
        backend: BackendId,
        command: morino_api::notifications::NotificationCommand,
    ) -> Result<Receiver<Result<morino_api::notifications::NotificationCommandOutcome, String>>, String>
    {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(mailbox_command(Command::NotificationsCommand {
                backend,
                command,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[cfg(feature = "service-tests")]
    pub(crate) fn reload_daemons(&self) -> Result<(), String> {
        self.panes
            .try_send(mailbox_command(Command::Reload))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }
}
