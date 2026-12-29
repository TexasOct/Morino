//! Host application version reporting and Ed25519-signed self-upgrade engine.
//!
//! Only `StandaloneSupervised` installations may apply remote upgrades. Archives
//! are verified with pinned Ed25519 manifest signatures (`nsh-updater-manifest\0`
//! domain prefix), streaming SHA-256, `build.json` verification, smoke execution,
//! atomic `.rollback` swap, and a detached `__finish-upgrade` helper invoking
//! `morino-supervisor reload` with automatic rollback on health-check failure.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use flate2::read::GzDecoder;
use morino_protocol::{OperationRequest, Outcome};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireUpdateChannel,
    error::{WireBackendError, WireErrorCode},
    host_update::{
        WireHostAppInfo, WireHostInstallMode, WireHostUpdateApplyRequest,
        WireHostUpdateServiceRequest, WireHostUpdateSetChannelRequest, WireHostUpdateSnapshot,
        WireHostUpdateState,
    },
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tar::Archive;
use tokio::sync::watch;

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

const MANIFEST_CONTEXT: &[u8] = b"nsh-updater-manifest\0";
const DEFAULT_STABLE_MANIFEST_URL: &str =
    "https://github.com/TexasOct/Morino/releases/latest/download/latest.json";
const DEFAULT_NIGHTLY_MANIFEST_URL: &str =
    "https://github.com/TexasOct/Morino/releases/download/nightly/latest.json";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
struct SignedManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    platforms: std::collections::HashMap<String, ManifestPlatformEntry>,
}

#[derive(Clone, Debug, Deserialize)]
struct ManifestPlatformEntry {
    url: String,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct BuildJson {
    version: String,
    target: String,
    binary_sha256: String,
    supervisor_sha256: String,
}

#[derive(Clone)]
struct CheckedRelease {
    version: String,
    url: String,
    sha256: Option<String>,
    channel: WireUpdateChannel,
}

/// Process-wide updater state shared by IPC handlers and `host.update_observe`.
pub(crate) struct HostUpdater {
    current_version: String,
    channel: Mutex<WireUpdateChannel>,
    target: String,
    install_mode: WireHostInstallMode,
    can_upgrade: bool,
    manifest_url_override: Option<String>,
    public_keys_b64: Vec<String>,
    allow_loopback_http: bool,
    supervisor_state_dir: Option<PathBuf>,
    listen_socket: Option<PathBuf>,
    channel_file: Option<PathBuf>,
    busy: AtomicBool,
    checked: Mutex<Option<CheckedRelease>>,
    snapshot_tx: watch::Sender<WireHostUpdateSnapshot>,
}

impl HostUpdater {
    pub(crate) fn new(
        supervisor_state_dir: Option<PathBuf>,
        listen_socket: Option<PathBuf>,
        data_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        let current_version = env!("CARGO_PKG_VERSION").to_owned();
        let channel_file = data_dir.map(|dir| dir.join("update-channel"));
        let channel = channel_file
            .as_deref()
            .and_then(read_persisted_channel)
            .unwrap_or_else(|| detect_channel(&current_version));
        let target = current_target_label().to_owned();
        let is_supervised = supervisor_state_dir
            .as_ref()
            .is_some_and(|dir| dir.join("control.sock").exists());
        let install_mode = detect_host_install_mode(is_supervised);
        let can_upgrade = install_mode == WireHostInstallMode::StandaloneSupervised
            && supervisor_state_dir.is_some()
            && listen_socket.is_some();

        let manifest_url_override = std::env::var("MORINO_UPDATE_MANIFEST_URL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let public_keys_b64: Vec<String> = std::env::var("MORINO_UPDATE_PUBLIC_KEYS")
            .ok()
            .or_else(|| std::env::var("MORINO_UPDATE_PUBLIC_KEY").ok())
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        let allow_loopback_http = std::env::var("MORINO_UPDATE_ALLOW_LOOPBACK_HTTP")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        let initial = WireHostUpdateSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            current_version: current_version.clone(),
            channel,
            target: target.clone(),
            install_mode,
            can_upgrade,
            state: WireHostUpdateState::Idle,
            last_checked_at_unix: None,
        };
        let (snapshot_tx, _) = watch::channel(initial);
        Arc::new(Self {
            current_version,
            channel: Mutex::new(channel),
            target,
            install_mode,
            can_upgrade,
            manifest_url_override,
            public_keys_b64,
            allow_loopback_http,
            supervisor_state_dir,
            listen_socket,
            channel_file,
            busy: AtomicBool::new(false),
            checked: Mutex::new(None),
            snapshot_tx,
        })
    }

    fn channel(&self) -> WireUpdateChannel {
        *self
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn manifest_url_for(&self, channel: WireUpdateChannel) -> String {
        self.manifest_url_override
            .clone()
            .unwrap_or_else(|| match channel {
                WireUpdateChannel::Stable => DEFAULT_STABLE_MANIFEST_URL.to_owned(),
                WireUpdateChannel::Nightly => DEFAULT_NIGHTLY_MANIFEST_URL.to_owned(),
            })
    }

    pub(crate) fn host_app_info(&self) -> WireHostAppInfo {
        WireHostAppInfo {
            app_version: self.current_version.clone(),
            channel: self.channel(),
            target: self.target.clone(),
            install_mode: self.install_mode,
            can_upgrade: self.can_upgrade,
        }
    }

    pub(crate) fn snapshot(&self) -> WireHostUpdateSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<WireHostUpdateSnapshot> {
        self.snapshot_tx.subscribe()
    }

    pub(crate) fn set_channel(
        self: &Arc<Self>,
        channel: WireUpdateChannel,
    ) -> Result<WireHostUpdateSnapshot, WireBackendError> {
        if self.busy.load(Ordering::Acquire) || is_busy_update_state(&self.snapshot().state) {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "cannot switch update channel while an update is in progress",
            ));
        }
        if let Some(path) = &self.channel_file {
            persist_channel(path, channel).map_err(|error| {
                WireBackendError::new(
                    WireErrorCode::WriteFailed,
                    format!("could not persist update channel: {error}"),
                )
            })?;
        }
        *self
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = channel;
        if let Ok(mut slot) = self.checked.lock() {
            *slot = None;
        }
        self.snapshot_tx.send_modify(|snap| {
            snap.channel = channel;
            snap.state = WireHostUpdateState::Idle;
        });
        self.start_check()
    }

    fn set_state(&self, state: WireHostUpdateState, checked_at: Option<u64>) {
        self.snapshot_tx.send_modify(|snap| {
            snap.state = state;
            if let Some(ts) = checked_at {
                snap.last_checked_at_unix = Some(ts);
            }
        });
    }

    pub(crate) fn start_check(
        self: &Arc<Self>,
    ) -> Result<WireHostUpdateSnapshot, WireBackendError> {
        if self.public_keys_b64.is_empty() {
            let err_msg = "update public key is not configured on this daemon".to_owned();
            self.set_state(
                WireHostUpdateState::Failed {
                    message: err_msg.clone(),
                },
                Some(now_unix()),
            );
            return Ok(self.snapshot());
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(self.snapshot());
        }
        self.set_state(WireHostUpdateState::Checking, None);
        let updater = self.clone();
        std::thread::Builder::new()
            .name("morino-update-check".into())
            .spawn(move || {
                updater.run_check();
                updater.busy.store(false, Ordering::Release);
            })
            .map_err(|error| {
                self.busy.store(false, Ordering::Release);
                WireBackendError::new(
                    WireErrorCode::WriteFailed,
                    format!("could not start update check: {error}"),
                )
            })?;
        Ok(self.snapshot())
    }

    fn run_check(&self) {
        let now = now_unix();
        let channel = self.channel();
        let manifest_url = self.manifest_url_for(channel);
        match self.fetch_and_verify_manifest(&manifest_url) {
            Ok(Some((manifest, entry))) => {
                let latest = manifest.version.trim().trim_start_matches('v').to_owned();
                let current_channel = detect_channel(&self.current_version);
                let eligible =
                    is_eligible_update(&self.current_version, current_channel, &latest, channel);
                if eligible {
                    if let Ok(mut slot) = self.checked.lock() {
                        *slot = Some(CheckedRelease {
                            version: latest.clone(),
                            url: entry.url,
                            sha256: entry.sha256,
                            channel,
                        });
                    }
                    self.set_state(
                        WireHostUpdateState::Available {
                            latest_version: latest,
                            release_notes: manifest.notes,
                        },
                        Some(now),
                    );
                } else {
                    if let Ok(mut slot) = self.checked.lock() {
                        *slot = None;
                    }
                    self.set_state(WireHostUpdateState::UpToDate, Some(now));
                }
            }
            Ok(None) => {
                self.set_state(WireHostUpdateState::UpToDate, Some(now));
            }
            Err(message) => {
                self.set_state(WireHostUpdateState::Failed { message }, Some(now));
            }
        }
    }

    fn fetch_and_verify_manifest(
        &self,
        manifest_url: &str,
    ) -> Result<Option<(SignedManifest, ManifestPlatformEntry)>, String> {
        validate_update_url(manifest_url, self.allow_loopback_http)?;
        let sig_url = format!("{manifest_url}.sig");
        validate_update_url(&sig_url, self.allow_loopback_http)?;

        let raw_json = fetch_bounded_bytes(manifest_url, MAX_MANIFEST_BYTES)?;
        let sig_bytes = fetch_bounded_bytes(&sig_url, 4096)?;
        let sig_text = String::from_utf8(sig_bytes)
            .map_err(|_| "manifest signature is not valid UTF-8".to_owned())?;
        verify_manifest_signature(&raw_json, sig_text.trim(), &self.public_keys_b64)?;

        let manifest: SignedManifest = serde_json::from_slice(&raw_json)
            .map_err(|_| "signed update manifest JSON is invalid".to_owned())?;
        let key = format!("daemon-{}", self.target);
        Ok(manifest
            .platforms
            .get(&key)
            .cloned()
            .map(|entry| (manifest, entry)))
    }

    pub(crate) fn start_apply(
        self: &Arc<Self>,
        target_version: &str,
    ) -> Result<WireHostUpdateSnapshot, WireBackendError> {
        if !self.can_upgrade {
            return Err(WireBackendError::unsupported(
                "this host installation mode cannot apply remote self-upgrades",
            ));
        }
        let cleaned_target = target_version.trim().trim_start_matches('v').to_owned();
        let checked = self
            .checked
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::Conflict,
                    "run host.update_check before applying an upgrade",
                )
            })?;
        if checked.channel != self.channel() {
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "checked release was fetched for another update channel; run host.update_check again",
            ));
        }
        if checked.version != cleaned_target {
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "requested target_version does not match the checked release",
            ));
        }
        let current_channel = detect_channel(&self.current_version);
        if !is_eligible_update(
            &self.current_version,
            current_channel,
            &checked.version,
            checked.channel,
        ) {
            return Err(WireBackendError::new(
                WireErrorCode::Rejected,
                "refusing downgrade, same-version, or ineligible channel install",
            ));
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(self.snapshot());
        }
        self.set_state(
            WireHostUpdateState::Downloading {
                latest_version: checked.version.clone(),
                downloaded_bytes: 0,
                total_bytes: None,
            },
            None,
        );
        let updater = self.clone();
        std::thread::Builder::new()
            .name("morino-update-apply".into())
            .spawn(move || {
                if let Err(message) = updater.run_apply(checked) {
                    updater.set_state(WireHostUpdateState::Failed { message }, None);
                }
                updater.busy.store(false, Ordering::Release);
            })
            .map_err(|error| {
                self.busy.store(false, Ordering::Release);
                WireBackendError::new(
                    WireErrorCode::WriteFailed,
                    format!("could not start upgrade worker: {error}"),
                )
            })?;
        Ok(self.snapshot())
    }

    fn run_apply(&self, release: CheckedRelease) -> Result<(), String> {
        validate_update_url(&release.url, self.allow_loopback_http)?;
        let expected_sha = release
            .sha256
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() == 64)
            .ok_or_else(|| "manifest entry is missing SHA-256 digest".to_owned())?;

        let stage_dir = std::env::temp_dir().join(format!(
            "morino-upgrade-{}-{}",
            std::process::id(),
            now_unix()
        ));
        fs::create_dir_all(&stage_dir)
            .map_err(|error| format!("could not create staging dir: {error}"))?;
        let cleanup = StageCleanup(stage_dir.clone());

        let archive_path = stage_dir.join("daemon.tar.gz");
        let actual_sha = self.download_with_progress(&release, &archive_path)?;
        if actual_sha != expected_sha {
            return Err(format!(
                "archive SHA-256 mismatch (expected {expected_sha}, got {actual_sha})"
            ));
        }

        self.set_state(
            WireHostUpdateState::Installing {
                latest_version: release.version.clone(),
            },
            None,
        );

        let extract_dir = stage_dir.join("extract");
        fs::create_dir_all(&extract_dir)
            .map_err(|error| format!("could not create extract dir: {error}"))?;
        unpack_safely(&archive_path, &extract_dir)?;

        let (daemon_new, sup_new, build_json) = locate_bundle_contents(&extract_dir)?;
        let expected_triple = current_rust_triple();
        if build_json.target != expected_triple {
            return Err(format!(
                "archive target {} does not match host {}",
                build_json.target, expected_triple
            ));
        }
        if build_json.version.trim().trim_start_matches('v') != release.version {
            return Err("build.json version does not match signed manifest".to_owned());
        }
        if sha256_file(&daemon_new)? != build_json.binary_sha256.to_ascii_lowercase() {
            return Err("morino-daemon binary SHA-256 mismatch against build.json".to_owned());
        }
        if sha256_file(&sup_new)? != build_json.supervisor_sha256.to_ascii_lowercase() {
            return Err("morino-supervisor binary SHA-256 mismatch against build.json".to_owned());
        }

        // Smoke execute before swapping live binaries.
        let smoke = Command::new(&daemon_new)
            .arg("--help")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|error| format!("new daemon smoke check failed: {error}"))?;
        if !smoke.success() {
            return Err("new daemon --help exited non-zero".to_owned());
        }

        let current_exe =
            std::env::current_exe().map_err(|error| format!("current_exe failed: {error}"))?;
        let sup_bin = current_exe
            .parent()
            .map(|p| p.join("morino-supervisor"))
            .ok_or_else(|| "could not resolve morino-supervisor sibling path".to_owned())?;
        let state_dir = self
            .supervisor_state_dir
            .clone()
            .ok_or_else(|| "missing supervisor state dir".to_owned())?;
        let socket = self
            .listen_socket
            .clone()
            .ok_or_else(|| "missing daemon socket path".to_owned())?;

        let daemon_backup = current_exe.with_extension("rollback");
        let sup_backup = sup_bin.with_extension("rollback");
        swap_binary(&current_exe, &daemon_new, &daemon_backup)?;
        let sup_swapped = if sup_bin.exists() {
            swap_binary(&sup_bin, &sup_new, &sup_backup)?;
            true
        } else {
            false
        };

        self.set_state(
            WireHostUpdateState::Restarting {
                latest_version: release.version.clone(),
            },
            None,
        );

        let mut helper = Command::new(&daemon_new);
        helper
            .arg("__finish-upgrade")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--socket")
            .arg(&socket)
            .arg("--daemon-bin")
            .arg(&current_exe)
            .arg("--daemon-backup")
            .arg(&daemon_backup);
        if sup_swapped {
            helper
                .arg("--supervisor-bin")
                .arg(&sup_bin)
                .arg("--supervisor-backup")
                .arg(&sup_backup);
        }
        helper
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                let _ = restore_backup(&daemon_backup, &current_exe);
                if sup_swapped {
                    let _ = restore_backup(&sup_backup, &sup_bin);
                }
                format!("could not spawn reload helper: {error}")
            })?;
        drop(cleanup);
        Ok(())
    }

    fn download_with_progress(
        &self,
        release: &CheckedRelease,
        dest: &Path,
    ) -> Result<String, String> {
        let mut response = ureq::get(&release.url)
            .call()
            .map_err(|error| format!("download failed: {error}"))?;
        let total = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let mut reader = response.body_mut().as_reader().take(MAX_ARCHIVE_BYTES + 1);
        let mut out = File::create(dest).map_err(|error| format!("stage file create: {error}"))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded = 0u64;
        let mut last_report = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|error| format!("download stream error: {error}"))?;
            if n == 0 {
                break;
            }
            downloaded += n as u64;
            if downloaded > MAX_ARCHIVE_BYTES {
                return Err("archive exceeds maximum allowed size".to_owned());
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|error| format!("stage write error: {error}"))?;
            if downloaded - last_report >= 256 * 1024 || total.is_some_and(|t| downloaded >= t) {
                last_report = downloaded;
                self.set_state(
                    WireHostUpdateState::Downloading {
                        latest_version: release.version.clone(),
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                    },
                    None,
                );
            }
        }
        out.sync_all()
            .map_err(|error| format!("stage sync error: {error}"))?;
        Ok(hex_lower(&hasher.finalize()))
    }
}

struct StageCleanup(PathBuf);

impl Drop for StageCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn maybe_run_finish_upgrade_helper(args: &[String]) -> Option<std::process::ExitCode> {
    if args.get(1).map(String::as_str) != Some("__finish-upgrade") {
        return None;
    }
    let mut state_dir = None::<PathBuf>;
    let mut socket = None::<PathBuf>;
    let mut daemon_bin = None::<PathBuf>;
    let mut daemon_backup = None::<PathBuf>;
    let mut sup_bin = None::<PathBuf>;
    let mut sup_backup = None::<PathBuf>;

    let mut i = 2;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--state-dir" => state_dir = Some(PathBuf::from(&args[i + 1])),
            "--socket" => socket = Some(PathBuf::from(&args[i + 1])),
            "--daemon-bin" => daemon_bin = Some(PathBuf::from(&args[i + 1])),
            "--daemon-backup" => daemon_backup = Some(PathBuf::from(&args[i + 1])),
            "--supervisor-bin" => sup_bin = Some(PathBuf::from(&args[i + 1])),
            "--supervisor-backup" => sup_backup = Some(PathBuf::from(&args[i + 1])),
            _ => {}
        }
        i += 2;
    }
    let (Some(state_dir), Some(socket), Some(daemon_bin), Some(daemon_backup)) =
        (state_dir, socket, daemon_bin, daemon_backup)
    else {
        return Some(std::process::ExitCode::FAILURE);
    };

    let reloaded = process_supervisor::control::reload(&state_dir).is_ok();
    let healthy = reloaded && wait_healthy(&socket, Duration::from_secs(20));
    if healthy {
        let _ = fs::remove_file(&daemon_backup);
        if let Some(backup) = &sup_backup {
            let _ = fs::remove_file(backup);
        }
        return Some(std::process::ExitCode::SUCCESS);
    }

    let _ = restore_backup(&daemon_backup, &daemon_bin);
    if let (Some(backup), Some(bin)) = (&sup_backup, &sup_bin) {
        let _ = restore_backup(backup, bin);
    }
    let _ = process_supervisor::control::reload(&state_dir);
    Some(std::process::ExitCode::FAILURE)
}

fn wait_healthy(socket: &Path, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if crate::health::run(socket.to_path_buf()).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn swap_binary(target: &Path, replacement: &Path, backup: &Path) -> Result<(), String> {
    if target.exists() {
        fs::copy(target, backup).map_err(|error| format!("backup failed: {error}"))?;
        let _ = fs::set_permissions(backup, fs::Permissions::from_mode(0o755));
    }
    let staged = target.with_extension("new");
    let _ = fs::remove_file(&staged);
    fs::copy(replacement, &staged).map_err(|error| format!("copy staged failed: {error}"))?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
        .map_err(|error| format!("chmod staged failed: {error}"))?;
    fs::rename(&staged, target).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!("atomic swap failed: {error}")
    })
}

fn restore_backup(backup: &Path, target: &Path) -> io::Result<()> {
    if !backup.exists() {
        return Ok(());
    }
    let staged = target.with_extension("rollback-stage");
    let _ = fs::remove_file(&staged);
    fs::copy(backup, &staged)?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged, target)?;
    let _ = fs::remove_file(backup);
    Ok(())
}

fn unpack_safely(archive_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|error| format!("open archive: {error}"))?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    for entry in archive
        .entries()
        .map_err(|error| format!("read archive entries: {error}"))?
    {
        let mut entry = entry.map_err(|error| format!("bad archive entry: {error}"))?;
        let path = entry
            .path()
            .map_err(|error| format!("bad entry path: {error}"))?
            .into_owned();
        if path.components().any(|comp| {
            matches!(
                comp,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(format!("unsafe path in archive: {}", path.display()));
        }
        entry
            .unpack(dest.join(path))
            .map_err(|error| format!("unpack entry failed: {error}"))?;
    }
    Ok(())
}

fn locate_bundle_contents(extract_dir: &Path) -> Result<(PathBuf, PathBuf, BuildJson), String> {
    let mut daemon_path = None;
    let mut sup_path = None;
    let mut build_path = None;
    for entry in fs::read_dir(extract_dir).map_err(|error| error.to_string())? {
        let root = entry.map_err(|error| error.to_string())?.path();
        if !root.is_dir() {
            continue;
        }
        let d = root.join("bin/morino-daemon");
        let s = root.join("bin/morino-supervisor");
        let b = root.join("build.json");
        if d.is_file() && s.is_file() && b.is_file() {
            daemon_path = Some(d);
            sup_path = Some(s);
            build_path = Some(b);
            break;
        }
    }
    let (Some(daemon), Some(sup), Some(build_file)) = (daemon_path, sup_path, build_path) else {
        return Err(
            "archive missing bin/morino-daemon, bin/morino-supervisor, or build.json".into(),
        );
    };
    let raw = fs::read_to_string(&build_file).map_err(|error| error.to_string())?;
    let parsed: BuildJson =
        serde_json::from_str(&raw).map_err(|error| format!("invalid build.json: {error}"))?;
    Ok((daemon, sup, parsed))
}

fn fetch_bounded_bytes(url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut response = ureq::get(url)
        .call()
        .map_err(|error| format!("HTTP GET {url} failed: {error}"))?;
    let mut out = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut out)
        .map_err(|error| format!("reading {url} failed: {error}"))?;
    if out.len() as u64 > max_bytes {
        return Err(format!("response from {url} exceeded max size"));
    }
    Ok(out)
}

fn validate_update_url(raw: &str, allow_loopback_http: bool) -> Result<(), String> {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("update URL missing scheme".to_owned());
    };
    let lower = scheme.to_ascii_lowercase();
    if lower == "https" {
        return Ok(());
    }
    if lower == "http" && allow_loopback_http {
        let authority = rest.split('/').next().unwrap_or_default();
        let host = if let Some(inner) = authority.strip_prefix('[') {
            inner.split_once(']').map(|(h, _)| h).unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default()
        };
        if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1" {
            return Ok(());
        }
    }
    Err("update URL must use https://".to_owned())
}

pub(crate) fn verify_manifest_signature(
    raw_json: &[u8],
    sig_b64: &str,
    pubkeys_b64: &[String],
) -> Result<(), String> {
    let sig_bytes = STANDARD
        .decode(sig_b64.trim())
        .map_err(|_| "manifest signature is not valid base64".to_owned())?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "manifest signature must be 64 bytes".to_owned())?;
    let signature = Signature::from_bytes(&sig_arr);

    let mut message = Vec::with_capacity(MANIFEST_CONTEXT.len() + raw_json.len());
    message.extend_from_slice(MANIFEST_CONTEXT);
    message.extend_from_slice(raw_json);

    for raw_key in pubkeys_b64 {
        let Ok(key_bytes) = STANDARD.decode(raw_key.trim()) else {
            continue;
        };
        let Ok(key_arr): Result<[u8; 32], _> = key_bytes.try_into() else {
            continue;
        };
        let Ok(verifying_key) = VerifyingKey::from_bytes(&key_arr) else {
            continue;
        };
        if verifying_key.verify(&message, &signature).is_ok() {
            return Ok(());
        }
    }
    Err("manifest signature verification failed".to_owned())
}

pub(crate) fn detect_host_install_mode(is_supervised: bool) -> WireHostInstallMode {
    if let Ok(raw) = std::env::var("MORINO_INSTALL_MODE") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bundled_desktop" => return WireHostInstallMode::BundledDesktop,
            "standalone_supervised" => return WireHostInstallMode::StandaloneSupervised,
            "standalone_unsupervised" => return WireHostInstallMode::StandaloneUnsupervised,
            "container" => return WireHostInstallMode::Container,
            "external" => return WireHostInstallMode::External,
            _ => {}
        }
    }
    if Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
        || std::env::var("MORINO_CONTAINER")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return WireHostInstallMode::Container;
    }
    if let Ok(exe) = std::env::current_exe() {
        let text = exe.to_string_lossy();
        if text.contains(".app/Contents/MacOS") {
            return WireHostInstallMode::BundledDesktop;
        }
        if exe
            .parent()
            .is_some_and(|dir| dir.join("morino").is_file() || dir.join("morino.exe").is_file())
        {
            return WireHostInstallMode::BundledDesktop;
        }
    }
    if is_supervised {
        WireHostInstallMode::StandaloneSupervised
    } else {
        WireHostInstallMode::StandaloneUnsupervised
    }
}

fn detect_channel(version: &str) -> WireUpdateChannel {
    if version.contains("nightly") {
        WireUpdateChannel::Nightly
    } else {
        WireUpdateChannel::Stable
    }
}

fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (
        semver::Version::parse(current),
        semver::Version::parse(candidate),
    ) {
        (Ok(c), Ok(n)) => n > c,
        _ => candidate != current,
    }
}

fn is_eligible_update(
    current_version: &str,
    current_channel: WireUpdateChannel,
    candidate_version: &str,
    candidate_channel: WireUpdateChannel,
) -> bool {
    let current = current_version.trim().trim_start_matches('v');
    let candidate = candidate_version.trim().trim_start_matches('v');
    if current_channel == candidate_channel {
        is_newer_version(current, candidate)
    } else {
        match (
            semver::Version::parse(current),
            semver::Version::parse(candidate),
        ) {
            (Ok(c), Ok(n)) => n != c,
            _ => candidate != current,
        }
    }
}

fn is_busy_update_state(state: &WireHostUpdateState) -> bool {
    matches!(
        state,
        WireHostUpdateState::Checking
            | WireHostUpdateState::Downloading { .. }
            | WireHostUpdateState::Installing { .. }
            | WireHostUpdateState::Restarting { .. }
    )
}

fn read_persisted_channel(path: &Path) -> Option<WireUpdateChannel> {
    let raw = fs::read_to_string(path).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => Some(WireUpdateChannel::Stable),
        "nightly" => Some(WireUpdateChannel::Nightly),
        _ => None,
    }
}

fn persist_channel(path: &Path, channel: WireUpdateChannel) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "update channel path has no parent",
            )
        })?;
    fs::create_dir_all(directory)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp_path = directory.join(format!(
        ".update-channel.{}.{}.tmp",
        std::process::id(),
        stamp
    ));
    let body = match channel {
        WireUpdateChannel::Stable => b"stable\n".as_slice(),
        WireUpdateChannel::Nightly => b"nightly\n".as_slice(),
    };
    let written = (|| {
        let mut file = File::create(&temp_path)?;
        file.write_all(body)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    written
}

fn current_target_label() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "macos-arm64";
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return "linux-amd64";
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return "linux-arm64";
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    return "unknown";
}

fn current_rust_triple() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "aarch64-apple-darwin";
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return "x86_64-unknown-linux-gnu";
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return "aarch64-unknown-linux-gnu";
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    return "unknown";
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|error| error.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn ensure_updater(state: &DaemonState) -> Result<&Arc<HostUpdater>, WireBackendError> {
    state
        .updater
        .as_ref()
        .ok_or_else(|| WireBackendError::unsupported("host updater is unavailable"))
}

pub(crate) fn status(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireHostUpdateServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host update status request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| ensure_updater(state))
    {
        Ok(updater) => completed(&updater.snapshot()),
        Err(error) => failed(error),
    }
}

pub(crate) fn check(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireHostUpdateServiceRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host update check request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| ensure_updater(state))
        .and_then(|updater| updater.start_check())
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn apply(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) = serde_json::from_value::<WireHostUpdateApplyRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host update apply request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| ensure_updater(state))
        .and_then(|updater| updater.start_apply(&req.target_version))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn set_channel(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) =
        serde_json::from_value::<WireHostUpdateSetChannelRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host update set channel request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| ensure_updater(state))
        .and_then(|updater| updater.set_channel(req.channel))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    fn test_updater(data_dir: Option<PathBuf>, busy: bool) -> Arc<HostUpdater> {
        let current_version = "0.1.0".to_owned();
        let channel_file = data_dir.map(|dir| dir.join("update-channel"));
        let channel = channel_file
            .as_deref()
            .and_then(read_persisted_channel)
            .unwrap_or(WireUpdateChannel::Stable);
        let initial = WireHostUpdateSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            current_version: current_version.clone(),
            channel,
            target: current_target_label().to_owned(),
            install_mode: WireHostInstallMode::StandaloneUnsupervised,
            can_upgrade: false,
            state: WireHostUpdateState::Idle,
            last_checked_at_unix: None,
        };
        let (snapshot_tx, _) = watch::channel(initial);
        Arc::new(HostUpdater {
            current_version,
            channel: Mutex::new(channel),
            target: current_target_label().to_owned(),
            install_mode: WireHostInstallMode::StandaloneUnsupervised,
            can_upgrade: false,
            manifest_url_override: None,
            public_keys_b64: Vec::new(),
            allow_loopback_http: false,
            supervisor_state_dir: None,
            listen_socket: None,
            channel_file,
            busy: AtomicBool::new(busy),
            checked: Mutex::new(None),
            snapshot_tx,
        })
    }

    #[test]
    fn manifest_signature_uses_nsh_updater_domain_prefix() {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let pub_b64 = STANDARD.encode(signing.verifying_key().to_bytes());
        let raw_json = br#"{"version":"0.2.0","platforms":{}}"#;
        let mut msg = Vec::new();
        msg.extend_from_slice(MANIFEST_CONTEXT);
        msg.extend_from_slice(raw_json);
        let sig_b64 = STANDARD.encode(signing.sign(&msg).to_bytes());

        assert!(verify_manifest_signature(raw_json, &sig_b64, &[pub_b64.clone()]).is_ok());
        assert!(
            verify_manifest_signature(br#"{"version":"0.2.1"}"#, &sig_b64, &[pub_b64]).is_err()
        );
    }

    #[test]
    fn semver_check_prevents_downgrades() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
    }

    #[test]
    fn loopback_http_only_allowed_when_opted_in() {
        assert!(validate_update_url("https://example.com/latest.json", false).is_ok());
        assert!(validate_update_url("http://127.0.0.1:18888/latest.json", false).is_err());
        assert!(validate_update_url("http://127.0.0.1:18888/latest.json", true).is_ok());
        assert!(validate_update_url("http://evil.example.com/latest.json", true).is_err());
    }

    #[test]
    fn channel_persistence_is_atomic_and_reloads_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-channel");
        persist_channel(&path, WireUpdateChannel::Nightly).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "nightly\n");
        assert_eq!(
            read_persisted_channel(&path),
            Some(WireUpdateChannel::Nightly)
        );

        let updater = test_updater(Some(dir.path().to_path_buf()), false);
        let snapshot = updater.set_channel(WireUpdateChannel::Stable).unwrap();
        assert_eq!(snapshot.channel, WireUpdateChannel::Stable);
        assert!(matches!(snapshot.state, WireHostUpdateState::Failed { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), "stable\n");
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1, "atomic temp file should not remain");

        let reloaded = HostUpdater::new(None, None, Some(dir.path().to_path_buf()));
        assert_eq!(reloaded.snapshot().channel, WireUpdateChannel::Stable);
        assert_eq!(reloaded.host_app_info().channel, WireUpdateChannel::Stable);
    }

    #[test]
    fn set_channel_rejects_switching_while_update_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-channel");
        let updater = test_updater(Some(dir.path().to_path_buf()), true);
        let error = updater.set_channel(WireUpdateChannel::Nightly).unwrap_err();
        assert_eq!(error.code, WireErrorCode::Busy);
        assert_eq!(updater.snapshot().channel, WireUpdateChannel::Stable);
        assert!(!path.exists());

        let updater = test_updater(Some(dir.path().to_path_buf()), false);
        updater.set_state(WireHostUpdateState::Checking, None);
        let error = updater.set_channel(WireUpdateChannel::Nightly).unwrap_err();
        assert_eq!(error.code, WireErrorCode::Busy);
        assert!(!path.exists());
    }

    #[test]
    fn channel_eligibility_uses_semver_same_channel_and_difference_cross_channel() {
        use WireUpdateChannel::{Nightly, Stable};
        assert!(is_eligible_update("0.1.0", Stable, "0.2.0", Stable));
        assert!(!is_eligible_update("0.2.0", Stable, "0.2.0", Stable));
        assert!(!is_eligible_update("0.2.0", Stable, "0.1.9", Stable));
        assert!(!is_eligible_update(
            "0.1.0-nightly.100",
            Nightly,
            "0.1.0-nightly.99",
            Nightly
        ));
        assert!(is_eligible_update(
            "0.1.0-nightly.99",
            Nightly,
            "0.1.0-nightly.100",
            Nightly
        ));
        assert!(is_eligible_update(
            "0.1.0",
            Stable,
            "0.1.0-nightly.202612181200",
            Nightly
        ));
        assert!(is_eligible_update(
            "0.1.0-nightly.202612181200",
            Nightly,
            "0.1.0",
            Stable
        ));
        assert!(!is_eligible_update("0.2.0", Stable, "0.2.0", Nightly));
    }
}
