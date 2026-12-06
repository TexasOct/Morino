//! Check-only native update service. No dependency on a window, UI, or daemon.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use semver::Version;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use url::Url;

#[cfg(all(target_os = "macos", feature = "ota-preview"))]
pub(crate) mod exit_probe;
#[cfg(any(
    test,
    all(
        feature = "ota-preview",
        any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "ios", target_abi = "sim")
        )
    )
))]
mod fixture;
#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    any(test, not(feature = "ota-preview"))
))]
mod github;
#[cfg(target_os = "macos")]
mod handoff;
#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "ota-preview")
))]
pub(crate) mod install;
#[cfg(target_os = "macos")]
mod journal;
mod manifest;
mod package;
#[cfg(any(
    test,
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "ota-preview")
    )
))]
mod publisher;
#[cfg(all(
    target_os = "macos",
    any(test, all(target_arch = "aarch64", not(feature = "ota-preview")))
))]
mod stage;
#[cfg(target_os = "macos")]
pub(crate) mod startup;
mod store;
// The preview exercises exchange and recovery only on disposable bundles.
#[cfg(target_os = "macos")]
mod swap;
#[cfg(test)]
mod tests;

use manifest::Policy;

const AUTO_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const REMINDER_INTERVAL: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReleaseId([u8; 32]);

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub id: ReleaseId,
    pub version: Version,
    pub build: Option<u64>,
    expires_at: DateTime<Utc>,
    action: Option<Url>,
    artifact: Option<Arc<package::Artifact>>,
    /// Packaging continuity, read only by the direct-install path. Other
    /// configurations still parse and retain it from the manifest.
    #[cfg_attr(
        not(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        )),
        allow(dead_code)
    )]
    pub(crate) retains_services: bool,
}

impl Candidate {
    pub(crate) fn can_open_page(&self) -> bool {
        self.action.is_some()
    }

    pub(crate) fn has_dmg(&self) -> bool {
        self.artifact.as_ref().is_some_and(|artifact| !artifact.zip)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CheckError {
    #[cfg_attr(
        not(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        )),
        allow(dead_code)
    )]
    Offline,
    #[cfg_attr(
        not(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        )),
        allow(dead_code)
    )]
    Unavailable,
    Invalid,
    Signature,
    Expired,
    Rollback,
    Storage,
}

#[derive(Clone, Debug)]
pub(crate) enum Status {
    Disabled,
    Idle,
    Checking,
    UpToDate,
    Available(Candidate),
    Downloading(Candidate),
    Ready(Candidate),
    Opening(Candidate),
    DownloadFailed(Candidate),
    Error(CheckError),
}

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub status: Status,
    pub automatic: bool,
    pub last_success: Option<DateTime<Utc>>,
    pub nightly_channel: Option<bool>,
}

struct Feed {
    raw: Vec<u8>,
    signature: Vec<u8>,
    expected_sequence: Option<u64>,
    target_override: Option<manifest::Target>,
}
type Source = dyn Fn() -> Result<Feed, CheckError> + Send + Sync;
type Clock = dyn Fn() -> DateTime<Utc> + Send + Sync;
struct Config {
    source: Box<Source>,
    policy: Policy,
    directory: PathBuf,
    now: Box<Clock>,
    transfer: Option<package::Transfer>,
    verify_publisher: Option<Box<package::VerifyPublisher>>,
}

#[derive(Default)]
struct Admission {
    last_attempt: Option<Instant>,
    reminder: Option<(ReleaseId, Instant)>,
    transfer: Option<Arc<std::sync::atomic::AtomicBool>>,
    prepared: Option<package::Prepared>,
}

struct Inner {
    config: Option<Config>,
    nightly: Option<Config>,
    channel_file: Option<PathBuf>,
    snapshot: watch::Sender<Snapshot>,
    admission: Mutex<Admission>,
}

#[derive(Clone)]
pub(crate) struct Updates(Arc<Inner>);

impl Updates {
    pub(crate) fn for_app() -> Self {
        #[cfg(all(
            feature = "ota-preview",
            any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "ios", target_abi = "sim")
            )
        ))]
        return Self::new(Some(fixture::config()));
        #[cfg(all(
            not(feature = "ota-preview"),
            target_os = "macos",
            target_arch = "aarch64"
        ))]
        {
            let stable = github::config(false);
            let nightly = github::config(true);
            match (stable, nightly) {
                (Some(stable), Some(nightly)) => Self::with_channels(
                    stable,
                    nightly,
                    crate::preferences::client_directory().join("updates/channel-v1"),
                    github::installed_nightly(),
                ),
                (stable, nightly) => Self::new(stable.or(nightly)),
            }
        }
        #[cfg(not(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(feature = "ota-preview", target_os = "ios", target_abi = "sim")
        )))]
        Self::new(None)
    }

    fn new(config: Option<Config>) -> Self {
        Self::new_inner(config, None, None, None)
    }

    #[cfg(any(
        test,
        all(
            not(feature = "ota-preview"),
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    fn with_channels(stable: Config, nightly: Config, file: PathBuf, default: bool) -> Self {
        let selected = match std::fs::read(&file).as_deref() {
            Ok(b"stable\n") => false,
            Ok(b"nightly\n") => true,
            _ => default,
        };
        Self::new_inner(Some(stable), Some(nightly), Some(file), Some(selected))
    }

    fn new_inner(
        config: Option<Config>,
        nightly: Option<Config>,
        channel_file: Option<PathBuf>,
        nightly_channel: Option<bool>,
    ) -> Self {
        let enabled = config.is_some();
        let (snapshot, _) = watch::channel(Snapshot {
            status: if enabled {
                Status::Idle
            } else {
                Status::Disabled
            },
            automatic: enabled,
            last_success: None,
            nightly_channel,
        });
        Self(Arc::new(Inner {
            config,
            nightly,
            channel_file,
            snapshot,
            admission: Mutex::default(),
        }))
    }

    #[cfg(test)]
    pub(crate) fn fixture_available() -> Self {
        let (raw, signature) = fixture::MAC;
        let candidate = fixture::policy(false)
            .verify(raw, signature, "2026-01-01T00:00:00Z".parse().unwrap())
            .unwrap()
            .candidate
            .unwrap();
        let service = Self::new(None);
        service
            .0
            .snapshot
            .send_modify(|s| s.status = Status::Available(candidate));
        service
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.0.snapshot.borrow().clone()
    }
    pub(crate) fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.0.snapshot.subscribe()
    }

    fn active_config(&self) -> Option<&Config> {
        if self.0.snapshot.borrow().nightly_channel == Some(true) {
            self.0.nightly.as_ref()
        } else {
            self.0.config.as_ref()
        }
    }

    pub(crate) fn set_nightly_channel(&self, nightly: bool) -> bool {
        let Some(file) = &self.0.channel_file else {
            return false;
        };
        {
            let mut admission = self.0.admission.lock().unwrap();
            let snapshot = self.0.snapshot.borrow();
            if snapshot.nightly_channel == Some(nightly)
                || matches!(
                    snapshot.status,
                    Status::Checking | Status::Downloading(_) | Status::Opening(_)
                )
            {
                return false;
            }
            drop(snapshot);
            if store::save_channel(file, nightly).is_err() {
                self.0
                    .snapshot
                    .send_modify(|s| s.status = Status::Error(CheckError::Storage));
                return false;
            }
            *admission = Admission::default();
            self.0.snapshot.send_modify(|s| {
                s.nightly_channel = Some(nightly);
                s.last_success = None;
                s.status = Status::Idle;
            });
        }
        self.check_if_due();
        true
    }

    pub(crate) fn set_automatic(&self, enabled: bool) {
        if self.active_config().is_some() {
            self.0.snapshot.send_if_modified(|snapshot| {
                let changed = snapshot.automatic != enabled;
                snapshot.automatic = enabled;
                changed
            });
        }
    }

    pub(crate) fn check_now(&self) -> bool {
        self.check(true)
    }
    pub(crate) fn check_if_due(&self) {
        self.check(false);
    }

    fn check(&self, manual: bool) -> bool {
        let mut admission = self.0.admission.lock().unwrap();
        let Some(config) = self.active_config() else {
            return false;
        };
        let snapshot = self.0.snapshot.borrow();
        if matches!(
            snapshot.status,
            Status::Checking | Status::Downloading(_) | Status::Opening(_)
        ) || (!manual
            && (!snapshot.automatic
                || matches!(&snapshot.status, Status::Ready(c) if c.expires_at > (config.now)())
                || admission
                    .last_attempt
                    .is_some_and(|last| last.elapsed() < AUTO_INTERVAL)))
        {
            return false;
        }
        drop(snapshot);
        admission.last_attempt = Some(Instant::now());
        admission.prepared = None;
        self.0.snapshot.send_modify(|s| s.status = Status::Checking);
        let service = self.clone();
        crate::async_runtime::spawn(async move {
            let worker = service.clone();
            let result = crate::async_runtime::spawn_blocking(move || worker.fetch())
                .await
                .unwrap_or(Err(CheckError::Storage));
            service.finish(result, manual);
        });
        true
    }

    fn fetch(&self) -> Result<(Option<Candidate>, DateTime<Utc>), CheckError> {
        let config = self.active_config().unwrap();
        let feed = (config.source)()?;
        let now = (config.now)();
        let verified = config.policy.verify_for_target(
            &feed.raw,
            &feed.signature,
            now,
            feed.target_override.unwrap_or(config.policy.target),
        )?;
        if feed
            .expected_sequence
            .is_some_and(|sequence| sequence != verified.sequence)
        {
            return Err(CheckError::Invalid);
        }
        store::accept(&config.directory, &verified)?;
        Ok((verified.candidate, now))
    }

    fn finish(&self, result: Result<(Option<Candidate>, DateTime<Utc>), CheckError>, manual: bool) {
        let mut admission = self.0.admission.lock().unwrap();
        self.0.snapshot.send_modify(|s| match result {
            Ok((candidate, now)) => {
                s.last_success = Some(now);
                let reminded = candidate.as_ref().is_some_and(|c| {
                    admission.reminder.is_some_and(|(id, start)| {
                        c.id == id && start.elapsed() < REMINDER_INTERVAL
                    })
                });
                if !reminded || manual {
                    admission.reminder = None;
                }
                s.status = match candidate {
                    Some(c) if manual || !reminded => Status::Available(c),
                    Some(_) => Status::Idle,
                    None => Status::UpToDate,
                };
            }
            Err(error) => s.status = Status::Error(error),
        });
    }

    pub(crate) fn perform_primary_action(&self, id: ReleaseId, open: impl FnOnce(Url)) -> bool {
        let Some(config) = self.active_config() else {
            return false;
        };
        let url = match &self.0.snapshot.borrow().status {
            Status::Available(c) | Status::Ready(c) | Status::DownloadFailed(c)
                if c.id == id && c.expires_at > (config.now)() =>
            {
                c.action.clone()
            }
            _ => None,
        };
        if let Some(url) = url {
            open(url);
            true
        } else {
            false
        }
    }

    pub(crate) fn remind_later(&self, id: ReleaseId) {
        let mut admission = self.0.admission.lock().unwrap();
        self.0.snapshot.send_if_modified(|s| {
            if !matches!(&s.status, Status::Available(c) | Status::Ready(c) | Status::DownloadFailed(c) if c.id == id) {
                return false;
            }
            admission.reminder = Some((id, Instant::now()));
            admission.prepared = None;
            s.status = Status::Idle;
            true
        });
    }
}

#[cfg(any(
    test,
    feature = "ota-preview",
    all(target_os = "macos", target_arch = "aarch64")
))]
fn wall_clock() -> DateTime<Utc> {
    std::time::SystemTime::now().into()
}
