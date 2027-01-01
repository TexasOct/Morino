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
    os::unix::{fs::PermissionsExt, process::CommandExt},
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
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const MANIFEST_BODY_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const RELOAD_FLUSH_GRACE: Duration = Duration::from_millis(150);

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

#[derive(Clone, Debug, Default, Deserialize)]
struct SidecarBuildMeta {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    public_keys: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct BundledUpdaterConfig {
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "publicKey")]
    public_key: Option<String>,
    #[serde(default, rename = "extraPublicKeys")]
    extra_public_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstallMetadata {
    version: String,
    public_keys_b64: Vec<String>,
}

struct UpgradePaths {
    daemon_bin: PathBuf,
    daemon_backup: PathBuf,
    sup_bin: PathBuf,
    sup_backup: PathBuf,
    build_meta_dest: PathBuf,
    build_meta_backup: PathBuf,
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
        let env_keys_override = std::env::var("MORINO_UPDATE_PUBLIC_KEYS")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("MORINO_UPDATE_PUBLIC_KEY")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            });
        let exe_path = resolve_current_exe().ok();
        let metadata =
            resolve_install_metadata_with(exe_path.as_deref(), env_keys_override.as_deref());
        let current_version = metadata.version;
        let channel_file = data_dir.map(|dir| dir.join("update-channel"));
        let channel = channel_file
            .as_deref()
            .and_then(read_persisted_channel)
            .unwrap_or_else(|| detect_channel(&current_version));
        let target = current_target_label().to_owned();
        let is_supervised = supervisor_state_dir
            .as_ref()
            .is_some_and(|dir| dir.join("control.sock").exists());
        let install_mode = detect_host_install_mode_for_exe(is_supervised, exe_path.as_deref());
        let can_upgrade = install_mode == WireHostInstallMode::StandaloneSupervised
            && supervisor_state_dir.is_some()
            && listen_socket.is_some();

        let manifest_url_override = std::env::var("MORINO_UPDATE_MANIFEST_URL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let public_keys_b64 = metadata.public_keys_b64;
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

    pub(crate) fn current_version(&self) -> &str {
        &self.current_version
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

        let raw_json = fetch_bounded_bytes(
            manifest_url,
            MAX_MANIFEST_BYTES,
            self.allow_loopback_http,
        )?;
        let sig_bytes = fetch_bounded_bytes(&sig_url, 4096, self.allow_loopback_http)?;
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

        let (daemon_new, sup_new, build_json_path, build_json) =
            locate_bundle_contents(&extract_dir)?;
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

        let current_exe = resolve_current_exe()?;
        let sup_bin = current_exe
            .parent()
            .map(|p| p.join("morino-supervisor"))
            .ok_or_else(|| "could not resolve morino-supervisor sibling path".to_owned())?;
        let build_meta_dest = sidecar_build_json_path(&current_exe)
            .ok_or_else(|| "could not resolve morino-daemon.build.json sidecar path".to_owned())?;
        let state_dir = self
            .supervisor_state_dir
            .clone()
            .ok_or_else(|| "missing supervisor state dir".to_owned())?;
        let socket = self
            .listen_socket
            .clone()
            .ok_or_else(|| "missing daemon socket path".to_owned())?;

        let paths = UpgradePaths {
            daemon_backup: append_suffix(&current_exe, ".rollback"),
            sup_backup: append_suffix(&sup_bin, ".rollback"),
            build_meta_backup: append_suffix(&build_meta_dest, ".rollback"),
            daemon_bin: current_exe,
            sup_bin,
            build_meta_dest,
        };
        let sup_swapped =
            apply_upgrade_swaps(&paths, &daemon_new, &sup_new, &build_json_path)?;

        self.set_state(
            WireHostUpdateState::Restarting {
                latest_version: release.version.clone(),
            },
            None,
        );

        let mut helper = Command::new(&paths.daemon_bin);
        helper
            .process_group(0)
            .arg("__finish-upgrade")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--socket")
            .arg(&socket)
            .arg("--daemon-bin")
            .arg(&paths.daemon_bin)
            .arg("--daemon-backup")
            .arg(&paths.daemon_backup)
            .arg("--build-json")
            .arg(&paths.build_meta_dest)
            .arg("--build-json-backup")
            .arg(&paths.build_meta_backup);
        if sup_swapped {
            helper
                .arg("--supervisor-bin")
                .arg(&paths.sup_bin)
                .arg("--supervisor-backup")
                .arg(&paths.sup_backup);
        }
        helper
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                rollback_upgrade_swaps(&paths, sup_swapped);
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
        let mut response = download_agent(self.allow_loopback_http)
            .get(&release.url)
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
    let mut build_json = None::<PathBuf>;
    let mut build_json_backup = None::<PathBuf>;

    let mut i = 2;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--state-dir" => state_dir = Some(PathBuf::from(&args[i + 1])),
            "--socket" => socket = Some(PathBuf::from(&args[i + 1])),
            "--daemon-bin" => daemon_bin = Some(PathBuf::from(&args[i + 1])),
            "--daemon-backup" => daemon_backup = Some(PathBuf::from(&args[i + 1])),
            "--supervisor-bin" => sup_bin = Some(PathBuf::from(&args[i + 1])),
            "--supervisor-backup" => sup_backup = Some(PathBuf::from(&args[i + 1])),
            "--build-json" => build_json = Some(PathBuf::from(&args[i + 1])),
            "--build-json-backup" => build_json_backup = Some(PathBuf::from(&args[i + 1])),
            _ => {}
        }
        i += 2;
    }
    let (Some(state_dir), Some(socket), Some(daemon_bin), Some(daemon_backup)) =
        (state_dir, socket, daemon_bin, daemon_backup)
    else {
        return Some(std::process::ExitCode::FAILURE);
    };

    // Give the outgoing daemon a brief window to flush `Restarting` over IPC.
    std::thread::sleep(RELOAD_FLUSH_GRACE);

    let reloaded = process_supervisor::control::reload(&state_dir).is_ok();
    let healthy = reloaded && wait_healthy(&socket, Duration::from_secs(20));
    if healthy {
        let _ = fs::remove_file(&daemon_backup);
        if let Some(backup) = &sup_backup {
            let _ = fs::remove_file(backup);
        }
        if let Some(backup) = &build_json_backup {
            let _ = fs::remove_file(backup);
        }
        return Some(std::process::ExitCode::SUCCESS);
    }

    let _ = restore_file(&daemon_backup, &daemon_bin, 0o755, false);
    if let (Some(backup), Some(bin)) = (&sup_backup, &sup_bin) {
        let _ = restore_file(backup, bin, 0o755, false);
    }
    if let (Some(backup), Some(dest)) = (&build_json_backup, &build_json) {
        let _ = restore_file(backup, dest, 0o644, true);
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

fn strip_linux_deleted_suffix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(cleaned) => PathBuf::from(cleaned),
        None => path,
    }
}

fn resolve_current_exe() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map(strip_linux_deleted_suffix)
        .map_err(|error| format!("current_exe failed: {error}"))
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    match path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

fn sidecar_build_json_path(exe: &Path) -> Option<PathBuf> {
    exe.file_name()?;
    Some(append_suffix(exe, ".build.json"))
}

fn bundled_updater_config_candidates(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    vec![
        dir.join("../Resources/nsh/assets/nsh-updater.json"),
        dir.join("nsh-updater.json"),
    ]
}

fn normalize_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('v').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn dedupe_keys(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let key = item.trim();
        if !key.is_empty() && !out.iter().any(|existing| existing == key) {
            out.push(key.to_owned());
        }
    }
    out
}

fn split_keys(raw: &str) -> Vec<String> {
    dedupe_keys(raw.split(',').map(ToOwned::to_owned))
}

fn read_sidecar_meta(path: &Path) -> Option<SidecarBuildMeta> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn read_bundled_updater_config(exe: &Path) -> Option<BundledUpdaterConfig> {
    for candidate in bundled_updater_config_candidates(exe) {
        if let Ok(raw) = fs::read_to_string(&candidate)
            && let Ok(parsed) = serde_json::from_str(&raw)
        {
            return Some(parsed);
        }
    }
    None
}

fn resolve_install_metadata_with(
    exe_path: Option<&Path>,
    env_keys_override: Option<&str>,
) -> InstallMetadata {
    let sidecar = exe_path
        .and_then(sidecar_build_json_path)
        .and_then(|path| read_sidecar_meta(&path));
    let bundled = exe_path.and_then(read_bundled_updater_config);

    let version = sidecar
        .as_ref()
        .and_then(|m| m.version.as_deref())
        .and_then(normalize_version)
        .or_else(|| {
            bundled
                .as_ref()
                .and_then(|m| m.version.as_deref())
                .and_then(normalize_version)
        })
        .or_else(|| option_env!("MORINO_OTA_NIGHTLY_IDENTITY").and_then(normalize_version))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    let env_keys = env_keys_override.map(split_keys).unwrap_or_default();
    let public_keys_b64 = if !env_keys.is_empty() {
        env_keys
    } else {
        let sidecar_keys = sidecar
            .map(|m| dedupe_keys(m.public_keys))
            .unwrap_or_default();
        if !sidecar_keys.is_empty() {
            sidecar_keys
        } else {
            let bundled_keys = bundled
                .map(|m| {
                    dedupe_keys(
                        m.public_key
                            .into_iter()
                            .chain(m.extra_public_keys),
                    )
                })
                .unwrap_or_default();
            if !bundled_keys.is_empty() {
                bundled_keys
            } else {
                option_env!("MORINO_OTA_PUBLIC_KEYS")
                    .map(split_keys)
                    .unwrap_or_default()
            }
        }
    };

    InstallMetadata {
        version,
        public_keys_b64,
    }
}

fn apply_upgrade_swaps(
    paths: &UpgradePaths,
    daemon_new: &Path,
    sup_new: &Path,
    build_meta_new: &Path,
) -> Result<bool, String> {
    swap_file(&paths.daemon_bin, daemon_new, &paths.daemon_backup, 0o755)?;
    let sup_swapped = if paths.sup_bin.exists() {
        if let Err(error) = swap_file(&paths.sup_bin, sup_new, &paths.sup_backup, 0o755) {
            let _ = restore_file(&paths.daemon_backup, &paths.daemon_bin, 0o755, false);
            return Err(error);
        }
        true
    } else {
        false
    };
    if let Err(error) = swap_file(
        &paths.build_meta_dest,
        build_meta_new,
        &paths.build_meta_backup,
        0o644,
    ) {
        rollback_upgrade_swaps(paths, sup_swapped);
        return Err(error);
    }
    Ok(sup_swapped)
}

fn rollback_upgrade_swaps(paths: &UpgradePaths, sup_swapped: bool) {
    let _ = restore_file(&paths.daemon_backup, &paths.daemon_bin, 0o755, false);
    if sup_swapped {
        let _ = restore_file(&paths.sup_backup, &paths.sup_bin, 0o755, false);
    }
    let _ = restore_file(
        &paths.build_meta_backup,
        &paths.build_meta_dest,
        0o644,
        true,
    );
}

fn swap_file(target: &Path, replacement: &Path, backup: &Path, mode: u32) -> Result<(), String> {
    let _ = fs::remove_file(backup);
    if target.exists() {
        fs::copy(target, backup).map_err(|error| format!("backup failed: {error}"))?;
        let _ = fs::set_permissions(backup, fs::Permissions::from_mode(mode));
    }
    let staged = append_suffix(target, ".new");
    let _ = fs::remove_file(&staged);
    fs::copy(replacement, &staged).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!("copy staged failed: {error}")
    })?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(mode)).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!("chmod staged failed: {error}")
    })?;
    fs::rename(&staged, target).map_err(|error| {
        let _ = fs::remove_file(&staged);
        format!("atomic swap failed: {error}")
    })
}

fn restore_file(
    backup: &Path,
    target: &Path,
    mode: u32,
    remove_if_missing_backup: bool,
) -> io::Result<()> {
    if !backup.exists() {
        if remove_if_missing_backup {
            match fs::remove_file(target) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        return Ok(());
    }
    let staged = append_suffix(target, ".rollback-stage");
    let _ = fs::remove_file(&staged);
    fs::copy(backup, &staged)?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(mode))?;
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
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err("unsafe link entry in archive".to_owned());
        }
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

fn locate_bundle_contents(
    extract_dir: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf, BuildJson), String> {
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
    Ok((daemon, sup, build_file, parsed))
}

fn manifest_agent(allow_loopback_http: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(RESPONSE_TIMEOUT))
        .timeout_recv_body(Some(MANIFEST_BODY_TIMEOUT))
        .max_redirects(8)
        .https_only(!allow_loopback_http)
        .proxy(ureq::Proxy::try_from_env())
        .user_agent(concat!("morino-daemon/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn download_agent(allow_loopback_http: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(RESPONSE_TIMEOUT))
        .timeout_per_read(Some(DOWNLOAD_READ_TIMEOUT))
        .max_redirects(8)
        .https_only(!allow_loopback_http)
        .proxy(ureq::Proxy::try_from_env())
        .user_agent(concat!("morino-daemon/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn fetch_bounded_bytes(
    url: &str,
    max_bytes: u64,
    allow_loopback_http: bool,
) -> Result<Vec<u8>, String> {
    let mut response = manifest_agent(allow_loopback_http)
        .get(url)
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
    let exe = resolve_current_exe().ok();
    detect_host_install_mode_for_exe(is_supervised, exe.as_deref())
}

fn detect_host_install_mode_for_exe(
    is_supervised: bool,
    exe: Option<&Path>,
) -> WireHostInstallMode {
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
    if let Some(exe) = exe {
        let text = exe.to_string_lossy();
        if text.contains(".app/Contents/MacOS") {
            return WireHostInstallMode::BundledDesktop;
        }
        if exe.parent().is_some_and(|dir| {
            dir.join("morino").is_file()
                || dir.join("morino.exe").is_file()
                || dir.join("morino-ui").is_file()
        }) {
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

    #[test]
    fn strip_linux_deleted_suffix_cleans_proc_exe_paths() {
        assert_eq!(
            strip_linux_deleted_suffix(PathBuf::from("/home/u/.local/bin/morino-daemon (deleted)")),
            PathBuf::from("/home/u/.local/bin/morino-daemon")
        );
        assert_eq!(
            strip_linux_deleted_suffix(PathBuf::from("/home/u/.local/bin/morino-daemon")),
            PathBuf::from("/home/u/.local/bin/morino-daemon")
        );
    }

    #[test]
    fn install_metadata_reads_sidecar_build_json_and_respects_env_override() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("morino-daemon");
        fs::write(&exe, b"bin").unwrap();
        let sidecar = sidecar_build_json_path(&exe).unwrap();
        assert_eq!(sidecar, dir.path().join("morino-daemon.build.json"));
        fs::write(
            &sidecar,
            r#"{"version":"v0.1.0-nightly.202701010101","public_keys":[" keyA ","keyB","keyA",""]}"#,
        )
        .unwrap();

        let loaded = resolve_install_metadata_with(Some(&exe), None);
        assert_eq!(loaded.version, "0.1.0-nightly.202701010101");
        assert_eq!(loaded.public_keys_b64, vec!["keyA", "keyB"]);

        let overridden = resolve_install_metadata_with(Some(&exe), Some(" override1 , override2,override1 "));
        assert_eq!(overridden.version, "0.1.0-nightly.202701010101");
        assert_eq!(overridden.public_keys_b64, vec!["override1", "override2"]);
    }

    #[test]
    fn install_metadata_reads_bundled_desktop_nsh_updater_json() {
        let mac_dir = tempfile::tempdir().unwrap();
        let mac_exe = mac_dir.path().join("Morino.app/Contents/MacOS/morino-daemon");
        let mac_updater = mac_dir
            .path()
            .join("Morino.app/Contents/Resources/nsh/assets/nsh-updater.json");
        fs::create_dir_all(mac_exe.parent().unwrap()).unwrap();
        fs::create_dir_all(mac_updater.parent().unwrap()).unwrap();
        fs::write(&mac_exe, b"bin").unwrap();
        fs::write(
            &mac_updater,
            r#"{"version":"0.1.0-nightly.202612312350","publicKey":"macKey1","extraPublicKeys":["macKey2","macKey1"]}"#,
        )
        .unwrap();

        let mac_meta = resolve_install_metadata_with(Some(&mac_exe), None);
        assert_eq!(mac_meta.version, "0.1.0-nightly.202612312350");
        assert_eq!(mac_meta.public_keys_b64, vec!["macKey1", "macKey2"]);
        assert_eq!(
            detect_host_install_mode_for_exe(true, Some(&mac_exe)),
            WireHostInstallMode::BundledDesktop
        );

        let linux_dir = tempfile::tempdir().unwrap();
        let linux_exe = linux_dir.path().join("morino-daemon");
        let linux_ui = linux_dir.path().join("morino-ui");
        let linux_updater = linux_dir.path().join("nsh-updater.json");
        fs::write(&linux_exe, b"bin").unwrap();
        fs::write(&linux_ui, b"ui").unwrap();
        fs::write(
            &linux_updater,
            r#"{"version":"0.1.0-nightly.202612312355","publicKey":"linuxKey1"}"#,
        )
        .unwrap();

        let linux_meta = resolve_install_metadata_with(Some(&linux_exe), None);
        assert_eq!(linux_meta.version, "0.1.0-nightly.202612312355");
        assert_eq!(linux_meta.public_keys_b64, vec!["linuxKey1"]);
        assert_eq!(
            detect_host_install_mode_for_exe(true, Some(&linux_exe)),
            WireHostInstallMode::BundledDesktop
        );
    }

    #[test]
    fn swap_and_rollback_handle_binaries_and_optional_build_json() {
        let dir = tempfile::tempdir().unwrap();
        let paths = UpgradePaths {
            daemon_bin: dir.path().join("morino-daemon"),
            daemon_backup: dir.path().join("morino-daemon.rollback"),
            sup_bin: dir.path().join("morino-supervisor"),
            sup_backup: dir.path().join("morino-supervisor.rollback"),
            build_meta_dest: dir.path().join("morino-daemon.build.json"),
            build_meta_backup: dir.path().join("morino-daemon.build.json.rollback"),
        };
        let stage = dir.path().join("stage");
        fs::create_dir_all(&stage).unwrap();
        let daemon_new = stage.join("morino-daemon");
        let sup_new = stage.join("morino-supervisor");
        let meta_new = stage.join("build.json");
        fs::write(&daemon_new, b"new-daemon").unwrap();
        fs::write(&sup_new, b"new-sup").unwrap();
        fs::write(&meta_new, br#"{"version":"0.2.0"}"#).unwrap();

        fs::write(&paths.daemon_bin, b"old-daemon").unwrap();
        fs::write(&paths.sup_bin, b"old-sup").unwrap();
        fs::write(&paths.build_meta_dest, br#"{"version":"0.1.0"}"#).unwrap();

        let sup_swapped = apply_upgrade_swaps(&paths, &daemon_new, &sup_new, &meta_new).unwrap();
        assert!(sup_swapped);
        assert_eq!(fs::read(&paths.daemon_bin).unwrap(), b"new-daemon");
        assert_eq!(fs::read(&paths.sup_bin).unwrap(), b"new-sup");
        assert_eq!(
            fs::read(&paths.build_meta_dest).unwrap(),
            br#"{"version":"0.2.0"}"#
        );
        assert_eq!(
            fs::metadata(&paths.daemon_bin).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::metadata(&paths.build_meta_dest)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );

        rollback_upgrade_swaps(&paths, sup_swapped);
        assert_eq!(fs::read(&paths.daemon_bin).unwrap(), b"old-daemon");
        assert_eq!(fs::read(&paths.sup_bin).unwrap(), b"old-sup");
        assert_eq!(
            fs::read(&paths.build_meta_dest).unwrap(),
            br#"{"version":"0.1.0"}"#
        );
        assert!(!paths.build_meta_backup.exists());

        // Upgrading from an older daemon without sidecar build.json removes it on rollback.
        fs::remove_file(&paths.build_meta_dest).unwrap();
        let sup_swapped = apply_upgrade_swaps(&paths, &daemon_new, &sup_new, &meta_new).unwrap();
        assert!(paths.build_meta_dest.exists());
        assert!(!paths.build_meta_backup.exists());
        rollback_upgrade_swaps(&paths, sup_swapped);
        assert_eq!(fs::read(&paths.daemon_bin).unwrap(), b"old-daemon");
        assert!(!paths.build_meta_dest.exists());
    }

    #[test]
    fn unpack_safely_rejects_symlinks_and_parent_traversal() {
        let dir = tempfile::tempdir().unwrap();

        let symlink_archive = dir.path().join("symlink.tar.gz");
        {
            let file = File::create(&symlink_archive).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_cksum();
            builder
                .append_link(&mut header, "pkg/link", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err = unpack_safely(&symlink_archive, &dir.path().join("out-symlink")).unwrap_err();
        assert!(err.contains("unsafe link entry"), "unexpected error: {err}");

        let traversal_archive = dir.path().join("traversal.tar.gz");
        {
            let file = File::create(&traversal_archive).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_old();
            let bad = b"../evil";
            header.as_old_mut().name[..bad.len()].copy_from_slice(bad);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, io::empty()).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err =
            unpack_safely(&traversal_archive, &dir.path().join("out-traversal")).unwrap_err();
        assert!(err.contains("unsafe path in archive"), "unexpected error: {err}");
    }

    #[test]
    fn loopback_manifest_check_verifies_nightly_signature_and_marks_available() {
        let dir = tempfile::tempdir().unwrap();
        let signing = SigningKey::from_bytes(&[9u8; 32]);
        let pub_b64 = STANDARD.encode(signing.verifying_key().to_bytes());
        let exe = dir.path().join("morino-daemon");
        fs::write(&exe, b"bin").unwrap();
        fs::write(
            sidecar_build_json_path(&exe).unwrap(),
            serde_json::json!({
                "version": "0.1.0",
                "public_keys": [pub_b64],
            })
            .to_string(),
        )
        .unwrap();
        let metadata = resolve_install_metadata_with(Some(&exe), None);
        assert_eq!(metadata.version, "0.1.0");
        assert_eq!(metadata.public_keys_b64.len(), 1);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let target_key = format!("daemon-{}", current_target_label());
        let latest_version = "0.1.0-nightly.202701010101";
        let manifest_json = serde_json::json!({
            "version": latest_version,
            "notes": "nightly daemon update",
            "platforms": {
                target_key: {
                    "url": format!("http://{addr}/daemon.tar.gz"),
                    "sha256": "0".repeat(64),
                }
            }
        });
        let raw_json = serde_json::to_vec(&manifest_json).unwrap();
        let mut msg = Vec::with_capacity(MANIFEST_CONTEXT.len() + raw_json.len());
        msg.extend_from_slice(MANIFEST_CONTEXT);
        msg.extend_from_slice(&raw_json);
        let sig_b64 = STANDARD.encode(signing.sign(&msg).to_bytes());

        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap();
                let req_text = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req_text.lines().next().unwrap_or_default();
                let (content_type, body): (&str, Vec<u8>) =
                    if first_line.contains("latest.json.sig") {
                        ("text/plain", sig_b64.as_bytes().to_vec())
                    } else {
                        ("application/json", raw_json.clone())
                    };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
                let _ = stream.flush();
            }
        });

        let initial = WireHostUpdateSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            current_version: metadata.version.clone(),
            channel: WireUpdateChannel::Nightly,
            target: current_target_label().to_owned(),
            install_mode: WireHostInstallMode::StandaloneSupervised,
            can_upgrade: true,
            state: WireHostUpdateState::Idle,
            last_checked_at_unix: None,
        };
        let (snapshot_tx, _) = watch::channel(initial);
        let updater = HostUpdater {
            current_version: metadata.version,
            channel: Mutex::new(WireUpdateChannel::Nightly),
            target: current_target_label().to_owned(),
            install_mode: WireHostInstallMode::StandaloneSupervised,
            can_upgrade: true,
            manifest_url_override: Some(format!("http://{addr}/latest.json")),
            public_keys_b64: metadata.public_keys_b64,
            allow_loopback_http: true,
            supervisor_state_dir: None,
            listen_socket: None,
            channel_file: None,
            busy: AtomicBool::new(false),
            checked: Mutex::new(None),
            snapshot_tx,
        };

        updater.run_check();
        server.join().unwrap();

        match updater.snapshot().state {
            WireHostUpdateState::Available {
                latest_version: actual,
                release_notes,
            } => {
                assert_eq!(actual, latest_version);
                assert_eq!(release_notes.as_deref(), Some("nightly daemon update"));
            }
            other => panic!("expected Available state, got {other:?}"),
        }
    }
}
