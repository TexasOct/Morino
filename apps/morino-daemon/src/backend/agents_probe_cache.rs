//! Automatic, fingerprint-validated agent binary probe cache.
//!
//! Static configuration (`agents-config.json`) never stores probe results. This
//! cache resolves executable paths synchronously in sub-millisecond time,
//! checks `(mtime, size)` fingerprints to detect upgrades or replacements,
//! coalesces concurrent probes for the same resolved path, bounds background
//! subprocess concurrency, and persists only `Ready` results to a sibling
//! cache file so restarts stay warm without caching transient failures.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_sync::PoisonExt;
use morino_wire::host_agents::{WireAgentProbe, WireAgentProbeStatus};
use serde::{Deserialize, Serialize};

const CACHE_SCHEMA_VERSION: u32 = 1;
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const FAILURE_RETRY_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_CONCURRENT_PROBES: usize = 4;
const PROBE_VERSION_MAX_CHARS: usize = 120;

static PROBE_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BinaryFingerprint {
    modified_nanos: u128,
    len: u64,
}

impl BinaryFingerprint {
    fn from_path(path: &Path) -> Result<Self, String> {
        let metadata = fs::metadata(path)
            .map_err(|error| format!("failed to stat {}: {error}", path.display()))?;
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos());
        Ok(Self {
            modified_nanos,
            len: metadata.len(),
        })
    }
}

#[derive(Clone, Debug)]
struct CachedEntry {
    fingerprint: BinaryFingerprint,
    probe: WireAgentProbe,
    retry_after: Option<Instant>,
}

#[derive(Default)]
struct ProbeCacheState {
    entries: HashMap<PathBuf, CachedEntry>,
    in_flight: HashSet<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct PersistedProbeCache {
    schema: u32,
    entries: BTreeMap<String, PersistedProbeEntry>,
}

#[derive(Serialize, Deserialize)]
struct PersistedProbeEntry {
    modified_nanos: u128,
    len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

struct ConcurrencySlot<'a> {
    limiter: &'a (Mutex<usize>, Condvar),
}

impl<'a> ConcurrencySlot<'a> {
    fn acquire(limiter: &'a (Mutex<usize>, Condvar)) -> Self {
        let (lock, cvar) = limiter;
        let mut active = lock.lock_or_recover();
        while *active >= MAX_CONCURRENT_PROBES {
            active = cvar
                .wait(active)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *active += 1;
        Self { limiter }
    }
}

impl Drop for ConcurrencySlot<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = self.limiter;
        let mut active = lock.lock_or_recover();
        *active = active.saturating_sub(1);
        cvar.notify_one();
    }
}

pub(crate) struct AgentProbeCache {
    cache_path: Option<PathBuf>,
    state: Mutex<ProbeCacheState>,
    concurrency: (Mutex<usize>, Condvar),
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl AgentProbeCache {
    #[cfg(test)]
    pub(crate) fn new(cache_path: Option<PathBuf>) -> Arc<Self> {
        Self::new_with_notifier(cache_path, None)
    }

    pub(crate) fn new_with_notifier(
        cache_path: Option<PathBuf>,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        let entries = cache_path
            .as_deref()
            .map(load_persisted_entries)
            .unwrap_or_default();
        Arc::new(Self {
            cache_path,
            state: Mutex::new(ProbeCacheState {
                entries,
                in_flight: HashSet::new(),
            }),
            concurrency: (Mutex::new(0), Condvar::new()),
            on_change,
        })
    }

    /// Resolve executable synchronously, returning a cached `Ready` or cooled-down
    /// `Unavailable` result immediately. On cache miss, fingerprint mismatch, or
    /// expired failure cooldown, returns a stale `Ready` fallback (if any) or
    /// `Unknown`, and optionally schedules a single-flight background probe.
    pub(crate) fn resolve_cached_or_schedule(
        self: &Arc<Self>,
        explicit: &str,
        env_var: Option<&str>,
        default_bin: &str,
        schedule_background: bool,
    ) -> WireAgentProbe {
        let path = match resolve_probe_executable(explicit, env_var, default_bin) {
            Ok(path) => path,
            Err(error) => {
                return WireAgentProbe {
                    status: WireAgentProbeStatus::Unavailable,
                    version: None,
                    resolved_path: None,
                    error: Some(error),
                };
            }
        };
        let fingerprint = match BinaryFingerprint::from_path(&path) {
            Ok(fp) => fp,
            Err(error) => {
                return WireAgentProbe {
                    status: WireAgentProbeStatus::Unavailable,
                    version: None,
                    resolved_path: Some(path.to_string_lossy().into_owned()),
                    error: Some(error),
                };
            }
        };

        let should_spawn = {
            let mut state = self.state.lock_or_recover();
            let now = Instant::now();
            if let Some(entry) = state.entries.get(&path) {
                if entry.fingerprint == fingerprint {
                    if entry.probe.status == WireAgentProbeStatus::Ready {
                        return entry.probe.clone();
                    }
                    if entry.probe.status == WireAgentProbeStatus::Unavailable
                        && entry.retry_after.is_some_and(|until| now < until)
                    {
                        return entry.probe.clone();
                    }
                }
            }
            let stale = state
                .entries
                .get(&path)
                .filter(|entry| entry.probe.status == WireAgentProbeStatus::Ready)
                .map(|entry| entry.probe.clone());
            let spawned = if schedule_background {
                state.in_flight.insert(path.clone())
            } else {
                false
            };
            (stale, spawned)
        };

        if should_spawn.1 {
            self.spawn_background_probe(path, fingerprint);
        }
        should_spawn.0.unwrap_or_default()
    }

    /// Force a synchronous probe bypassing failure cooldown, updating the cache
    /// and persisting `Ready` entries to disk.
    pub(crate) fn probe_now(
        self: &Arc<Self>,
        explicit: &str,
        env_var: Option<&str>,
        default_bin: &str,
    ) -> WireAgentProbe {
        let path = match resolve_probe_executable(explicit, env_var, default_bin) {
            Ok(path) => path,
            Err(error) => {
                return WireAgentProbe {
                    status: WireAgentProbeStatus::Unavailable,
                    version: None,
                    resolved_path: None,
                    error: Some(error),
                };
            }
        };
        let fingerprint = match BinaryFingerprint::from_path(&path) {
            Ok(fp) => fp,
            Err(error) => {
                return WireAgentProbe {
                    status: WireAgentProbeStatus::Unavailable,
                    version: None,
                    resolved_path: Some(path.to_string_lossy().into_owned()),
                    error: Some(error),
                };
            }
        };
        let probe = execute_version_probe(&path);
        self.store_result(&path, fingerprint, probe.clone(), false);
        probe
    }

    /// Schedule bounded background warm-up probes for a batch of agent specs.
    pub(crate) fn warm_targets(self: &Arc<Self>, targets: Vec<(String, Option<String>, String)>) {
        for (explicit, env_var, default_bin) in targets {
            let _ =
                self.resolve_cached_or_schedule(&explicit, env_var.as_deref(), &default_bin, true);
        }
    }

    fn spawn_background_probe(self: &Arc<Self>, path: PathBuf, fingerprint: BinaryFingerprint) {
        let cache = Arc::clone(self);
        let target = path.clone();
        let spawn_result = thread::Builder::new()
            .name("morino-agent-probe".into())
            .spawn(move || {
                let _slot = ConcurrencySlot::acquire(&cache.concurrency);
                let fresh_fp = BinaryFingerprint::from_path(&target).unwrap_or(fingerprint);
                let probe = execute_version_probe(&target);
                cache.store_result(&target, fresh_fp, probe, true);
            });
        if spawn_result.is_err() {
            let mut state = self.state.lock_or_recover();
            state.in_flight.remove(&path);
        }
    }

    fn store_result(
        &self,
        path: &Path,
        fingerprint: BinaryFingerprint,
        probe: WireAgentProbe,
        clear_in_flight: bool,
    ) {
        let is_ready = probe.status == WireAgentProbeStatus::Ready;
        let retry_after = if is_ready {
            None
        } else {
            Some(Instant::now() + FAILURE_RETRY_COOLDOWN)
        };
        let (changed, persisted) = {
            let mut state = self.state.lock_or_recover();
            if clear_in_flight {
                state.in_flight.remove(path);
            }
            let changed = state
                .entries
                .get(path)
                .is_none_or(|existing| existing.probe != probe);
            state.entries.insert(
                path.to_path_buf(),
                CachedEntry {
                    fingerprint,
                    probe,
                    retry_after,
                },
            );
            let persisted = if is_ready && self.cache_path.is_some() {
                Some(build_persisted_cache(&state.entries))
            } else {
                None
            };
            (changed, persisted)
        };
        if let (Some(cache_path), Some(payload)) = (self.cache_path.as_deref(), persisted) {
            persist_cache(cache_path, &payload);
        }
        if changed && let Some(cb) = &self.on_change {
            cb();
        }
    }
}

fn build_persisted_cache(entries: &HashMap<PathBuf, CachedEntry>) -> PersistedProbeCache {
    let mut out = BTreeMap::new();
    for (path, entry) in entries {
        if entry.probe.status != WireAgentProbeStatus::Ready {
            continue;
        }
        out.insert(
            path.to_string_lossy().into_owned(),
            PersistedProbeEntry {
                modified_nanos: entry.fingerprint.modified_nanos,
                len: entry.fingerprint.len,
                version: entry.probe.version.clone(),
            },
        );
    }
    PersistedProbeCache {
        schema: CACHE_SCHEMA_VERSION,
        entries: out,
    }
}

fn load_persisted_entries(path: &Path) -> HashMap<PathBuf, CachedEntry> {
    let Ok(body) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(persisted) = serde_json::from_str::<PersistedProbeCache>(&body) else {
        return HashMap::new();
    };
    if persisted.schema != CACHE_SCHEMA_VERSION {
        return HashMap::new();
    }
    let mut out = HashMap::with_capacity(persisted.entries.len());
    for (raw_path, entry) in persisted.entries {
        let path_buf = PathBuf::from(&raw_path);
        out.insert(
            path_buf,
            CachedEntry {
                fingerprint: BinaryFingerprint {
                    modified_nanos: entry.modified_nanos,
                    len: entry.len,
                },
                probe: WireAgentProbe {
                    status: WireAgentProbeStatus::Ready,
                    version: entry.version,
                    resolved_path: Some(raw_path),
                    error: None,
                },
                retry_after: None,
            },
        );
    }
    out
}

fn persist_cache(path: &Path, cache: &PersistedProbeCache) {
    let Some(directory) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return;
    };
    if fs::create_dir_all(directory).is_err() {
        return;
    }
    let Ok(body) = serde_json::to_vec_pretty(cache) else {
        return;
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp_path = directory.join(format!(
        ".agents-probe-cache.json.{}.{}.tmp",
        std::process::id(),
        stamp
    ));
    let written = (|| {
        let mut file = File::create(&temp_path)?;
        file.write_all(&body)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
}

fn execute_version_probe(path: &Path) -> WireAgentProbe {
    let resolved_path = Some(path.to_string_lossy().into_owned());
    match run_version_probe(path) {
        Ok(version) => WireAgentProbe {
            status: WireAgentProbeStatus::Ready,
            version,
            resolved_path,
            error: None,
        },
        Err(error) => WireAgentProbe {
            status: WireAgentProbeStatus::Unavailable,
            version: None,
            resolved_path,
            error: Some(error),
        },
    }
}

pub(crate) fn resolve_probe_executable(
    explicit: &str,
    env_var: Option<&str>,
    default_bin: &str,
) -> Result<PathBuf, String> {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return resolve_executable_candidate(explicit, "configured executable");
    }
    if let Some(variable) = env_var.map(str::trim).filter(|value| !value.is_empty())
        && let Some(value) = std::env::var_os(variable).filter(|value| !value.is_empty())
    {
        let value = value
            .to_str()
            .ok_or_else(|| format!("{variable} is not valid UTF-8"))?;
        return resolve_executable_candidate(value.trim(), variable);
    }
    let default_bin = default_bin.trim();
    if default_bin.is_empty() {
        return Err("no executable configured for this agent".into());
    }
    resolve_executable_candidate(default_bin, default_bin)
}

fn resolve_executable_candidate(candidate: &str, label: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(candidate);
    if path.is_absolute() {
        return if executable_file(&path) {
            Ok(path)
        } else {
            Err(format!(
                "{label} is not an executable file: {}",
                path.display()
            ))
        };
    }
    if candidate.contains('/') {
        return Err(format!(
            "{label} must be an absolute executable path: {candidate}"
        ));
    }
    find_on_path(candidate)
        .ok_or_else(|| format!("{label} executable not found on PATH: {candidate}"))
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(program))
        .find(|candidate| executable_file(candidate))
}

fn executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn run_version_probe(executable: &Path) -> Result<Option<String>, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let sequence = PROBE_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir();
    let prefix = format!(
        ".morino-agent-probe-{}-{stamp}-{sequence}",
        std::process::id()
    );
    let stdout_path = directory.join(format!("{prefix}.out"));
    let stderr_path = directory.join(format!("{prefix}.err"));
    let stdout_file = File::create(&stdout_path)
        .map_err(|error| format!("failed to create probe output: {error}"));
    let stdout_file = match stdout_file {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&stdout_path);
            return Err(error);
        }
    };
    let stderr_file = match File::create(&stderr_path) {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&stdout_path);
            let _ = fs::remove_file(&stderr_path);
            return Err(format!("failed to create probe output: {error}"));
        }
    };
    let mut child = match Command::new(executable)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&stdout_path);
            let _ = fs::remove_file(&stderr_path);
            return Err(format!("failed to start {}: {error}", executable.display()));
        }
    };
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&stdout_path);
                let _ = fs::remove_file(&stderr_path);
                return Err(format!(
                    "failed to wait for {}: {error}",
                    executable.display()
                ));
            }
        }
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let stdout = fs::read(&stdout_path).unwrap_or_default();
    let stderr = fs::read(&stderr_path).unwrap_or_default();
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
    let line = first_version_line(&stdout).or_else(|| first_version_line(&stderr));
    let Some(status) = status else {
        return Err(match line {
            Some(detail) => format!("timed out after {}s: {detail}", PROBE_TIMEOUT.as_secs()),
            None => format!("timed out after {}s", PROBE_TIMEOUT.as_secs()),
        });
    };
    if status.success() {
        Ok(line)
    } else {
        Err(match line {
            Some(line) => format!("exited with {status}: {line}"),
            None => format!("exited with {status}"),
        })
    }
}

fn first_version_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(PROBE_VERSION_MAX_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_exec_script(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn wait_for_ready(cache: &Arc<AgentProbeCache>, exe: &str) -> WireAgentProbe {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let probe = cache.resolve_cached_or_schedule(exe, None, "", true);
            if probe.status == WireAgentProbeStatus::Ready {
                return probe;
            }
            assert!(Instant::now() < deadline, "probe did not complete in time");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn missing_executable_resolves_immediately_unavailable() {
        let cache = AgentProbeCache::new(None);
        let probe =
            cache.resolve_cached_or_schedule("/definitely/missing/morino-agent", None, "", true);
        assert_eq!(probe.status, WireAgentProbeStatus::Unavailable);
        assert!(probe.resolved_path.is_none());
        assert!(probe.error.is_some());
    }

    #[test]
    fn fingerprint_caches_ready_probe_and_invalidates_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("agents-probe-cache.json");
        let counter_path = dir.path().join("count.txt");
        let script = dir.path().join("fake-cli");
        write_exec_script(
            &script,
            &format!(
                "#!/bin/sh\necho x >> '{}'\necho 'fake-cli 1.0.0'\n",
                counter_path.display()
            ),
        );
        let exe = script.to_string_lossy().into_owned();

        let cache = AgentProbeCache::new(Some(cache_path.clone()));
        let first = cache.resolve_cached_or_schedule(&exe, None, "", true);
        assert_eq!(first.status, WireAgentProbeStatus::Unknown);
        let ready = wait_for_ready(&cache, &exe);
        assert_eq!(ready.version.as_deref(), Some("fake-cli 1.0.0"));

        // Second cached lookup must hit without re-running the script.
        let cached = cache.resolve_cached_or_schedule(&exe, None, "", true);
        assert_eq!(cached.status, WireAgentProbeStatus::Ready);
        assert_eq!(cached.version.as_deref(), Some("fake-cli 1.0.0"));
        let count_after_hit = fs::read_to_string(&counter_path).unwrap().lines().count();
        assert_eq!(count_after_hit, 1);

        // Fresh cache instance loads persisted Ready entry without re-running script.
        let reloaded = AgentProbeCache::new(Some(cache_path));
        let warm = reloaded.resolve_cached_or_schedule(&exe, None, "", true);
        assert_eq!(warm.status, WireAgentProbeStatus::Ready);
        assert_eq!(warm.version.as_deref(), Some("fake-cli 1.0.0"));
        let count_after_reload = fs::read_to_string(&counter_path).unwrap().lines().count();
        assert_eq!(count_after_reload, 1);

        // Replace binary with different length (fingerprint changes) -> refreshes to 2.0.0.
        write_exec_script(
            &script,
            &format!(
                "#!/bin/sh\necho x >> '{}'\necho 'fake-cli 2.0.0-upgraded'\n",
                counter_path.display()
            ),
        );
        let stale = reloaded.resolve_cached_or_schedule(&exe, None, "", true);
        assert_eq!(stale.status, WireAgentProbeStatus::Ready);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let next = reloaded.resolve_cached_or_schedule(&exe, None, "", false);
            if next.version.as_deref() == Some("fake-cli 2.0.0-upgraded") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "invalidated probe did not refresh to new version"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn failed_probes_are_not_persisted_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("agents-probe-cache.json");
        let script = dir.path().join("broken-cli");
        write_exec_script(&script, "#!/bin/sh\necho 'boom' >&2\nexit 1\n");
        let exe = script.to_string_lossy().into_owned();

        let cache = AgentProbeCache::new(Some(cache_path.clone()));
        let probe = cache.probe_now(&exe, None, "");
        assert_eq!(probe.status, WireAgentProbeStatus::Unavailable);
        assert!(!cache_path.exists());

        // Within cooldown, cached lookup returns the failure immediately.
        let cached = cache.resolve_cached_or_schedule(&exe, None, "", false);
        assert_eq!(cached.status, WireAgentProbeStatus::Unavailable);
    }
}
