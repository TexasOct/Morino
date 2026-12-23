//! Shared lazy identity for the user-managed Node and Pi installation.
use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fmt::{Display, Formatter},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

use octarium_paths::UserPaths;
use serde::Deserialize;

use crate::assets::OFFLINE_SETTINGS;

#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub executable: PathBuf,
    pub prefix: Vec<OsString>,
}
impl LaunchSpec {
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.args(&self.prefix);
        command
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ResolvedRuntime {
    pub node: PathBuf,
    pub package: PathBuf,
    pub entrypoint: PathBuf,
    pub node_version: String,
    pub pi_version: String,
    pub pi_ai_version: String,
}
impl ResolvedRuntime {
    pub fn launch(&self) -> LaunchSpec {
        LaunchSpec {
            executable: self.node.clone(),
            prefix: vec![self.entrypoint.as_os_str().to_owned()],
        }
    }
    pub fn helper_command(&self) -> Command {
        let mut command = Command::new(&self.node);
        command.env("MORINO_PI_SDK_PATH", &self.package);
        command
    }
}
/// Captured policy: tests pass values without mutating process environment.
#[derive(Clone, Debug)]
pub struct RuntimeOptions {
    pub executable: PathBuf,
    pub node: Option<OsString>,
    pub pi: Option<OsString>,
    pub sdk: Option<OsString>,
    pub path: OsString,
    /// Extra directories to search for a bare command name.
    ///
    /// A packaged app inherits a minimal `PATH`, so the caller supplies the
    /// home-relative install directories derived by `octarium-paths`.
    pub search: Vec<PathBuf>,
}
impl RuntimeOptions {
    pub fn capture() -> Result<Self, String> {
        Ok(Self {
            executable: std::env::current_exe().map_err(|e| e.to_string())?,
            node: std::env::var_os("MORINO_NODE_PATH"),
            pi: std::env::var_os("MORINO_PI_PATH"),
            sdk: std::env::var_os("MORINO_PI_SDK_PATH")
                .or_else(|| std::env::var_os("PI_PACKAGE_DIR")),
            path: std::env::var_os("PATH").unwrap_or_default(),
            search: UserPaths::discover().bin_directories(),
        })
    }
}
fn find_executable(value: &OsStr, path: &OsStr, search: &[PathBuf]) -> Result<PathBuf, String> {
    let input = Path::new(value);
    let candidates = if input.components().count() > 1 || input.is_absolute() {
        vec![input.to_path_buf()]
    } else {
        let mut candidates: Vec<PathBuf> = std::env::split_paths(path)
            .map(|dir| dir.join(input))
            .collect();
        candidates.extend(search.iter().map(|dir| dir.join(input)));
        candidates
    };
    for candidate in candidates {
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if candidate
                    .metadata()
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode()
                    & 0o111
                    == 0
                {
                    continue;
                }
            }
            return candidate.canonicalize().map_err(|e| e.to_string());
        }
    }
    Err(format!(
        "Runtime executable {value:?} is missing or not executable; install it so that it is on PATH"
    ))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolutionError {
    NotInstalled(String),
    Incompatible(String),
    Other(String),
}
impl Display for ResolutionError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInstalled(detail) | Self::Incompatible(detail) | Self::Other(detail) => {
                f.write_str(detail)
            }
        }
    }
}
impl Error for ResolutionError {}

pub fn resolve(options: &RuntimeOptions) -> Result<ResolvedRuntime, String> {
    resolve_checked(options).map_err(|error| error.to_string())
}
fn resolve_checked(options: &RuntimeOptions) -> Result<ResolvedRuntime, ResolutionError> {
    let node = find_executable(
        options.node.as_deref().unwrap_or(OsStr::new("node")),
        &options.path,
        &options.search,
    )
    .map_err(ResolutionError::NotInstalled)?;
    let mut command = Command::new(&node);
    command
        .args([
            "--input-type=module",
            "--eval",
            OFFLINE_SETTINGS,
            "--",
            "--runtime",
        ])
        .env("PATH", &options.path)
        .env_remove("MORINO_PI_PATH")
        .env_remove("MORINO_PI_SDK_PATH")
        .env_remove("PI_PACKAGE_DIR");
    if let Some(sdk) = &options.sdk {
        command.env("MORINO_PI_SDK_PATH", sdk);
    }
    if let Some(pi) = &options.pi {
        command.env(
            "MORINO_PI_PATH",
            find_executable(pi, &options.path, &options.search)
                .map_err(ResolutionError::NotInstalled)?,
        );
    }
    let output = crate::offline::run_command(command).map_err(|e| {
        ResolutionError::Incompatible(format!("Invalid Pi runtime (Node {}): {e}", node.display()))
    })?;
    let mut runtime: ResolvedRuntime = serde_json::from_slice(&output)
        .map_err(|e| ResolutionError::Incompatible(format!("Invalid runtime probe: {e}")))?;
    runtime.node = node;
    Ok(runtime)
}
struct RuntimeCache {
    ok: OnceLock<ResolvedRuntime>,
    last_error: Mutex<Option<ResolutionError>>,
    probe_lock: Mutex<()>,
}

impl RuntimeCache {
    const fn new() -> Self {
        Self {
            ok: OnceLock::new(),
            last_error: Mutex::new(None),
            probe_lock: Mutex::new(()),
        }
    }

    fn resolution_known(&self) -> bool {
        self.ok.get().is_some()
            || self
                .last_error
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some()
    }

    fn cached(&self) -> Option<Result<&ResolvedRuntime, ResolutionError>> {
        if let Some(runtime) = self.ok.get() {
            return Some(Ok(runtime));
        }
        self.last_error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .map(Err)
    }

    fn get_or_resolve(
        &self,
        resolver: impl FnOnce() -> Result<ResolvedRuntime, ResolutionError>,
    ) -> Result<&ResolvedRuntime, String> {
        if let Some(runtime) = self.ok.get() {
            return Ok(runtime);
        }
        let _guard = self
            .probe_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(runtime) = self.ok.get() {
            return Ok(runtime);
        }
        match resolver() {
            Ok(resolved) => {
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = None;
                Ok(self.ok.get_or_init(|| resolved))
            }
            Err(error) => {
                let message = error.to_string();
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(error);
                Err(message)
            }
        }
    }
}

/// First successful resolution stays cached; transient failures remain
/// observable via `cached()` while retrying on later `shared()` calls so
/// installing Node/Pi later recovers without restarting the daemon.
static RUNTIME: RuntimeCache = RuntimeCache::new();
pub fn resolution_known() -> bool {
    RUNTIME.resolution_known()
}
/// Read cached facts only. Identity/UI callers must never initialize discovery.
pub fn cached() -> Option<Result<&'static ResolvedRuntime, ResolutionError>> {
    RUNTIME.cached()
}
pub fn shared() -> Result<&'static ResolvedRuntime, String> {
    RUNTIME.get_or_resolve(|| {
        RuntimeOptions::capture()
            .map_err(ResolutionError::Other)
            .and_then(|options| resolve_checked(&options))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};

    use super::*;

    fn fixture(mac: bool) -> (tempfile::TempDir, RuntimeOptions, PathBuf) {
        let temp = tempfile::Builder::new()
            .prefix("runtime spaces é ")
            .tempdir()
            .unwrap();
        let executable = temp.path().join(if mac {
            "Morino.app/Contents/MacOS/morino-ui"
        } else {
            "usr/bin/morino-ui"
        });
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        let root = temp.path().join("user installation");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = root.canonicalize().unwrap();
        let package = root.join("node_modules/@earendil-works/pi-coding-agent");
        std::fs::create_dir_all(package.join("dist/bundle")).unwrap();
        let entrypoint = package.join("dist/bundle/cli.js");
        std::fs::write(&entrypoint, "").unwrap();
        let probe = serde_json::json!({"node":root.join("bin/node"), "package": package, "entrypoint":entrypoint, "node_version":"24.18.0", "pi_version":"1.4.0", "pi_ai_version":"1.4.0"});
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --input-type=module ]; then\nprintf '%s' '{}'\nelse\nprintf '%s\\n' \"$@\"\nfi\n",
            probe.to_string().replace('\'', "'\\''")
        );
        std::fs::write(root.join("bin/node"), script).unwrap();
        std::fs::set_permissions(root.join("bin/node"), Permissions::from_mode(0o755)).unwrap();
        (
            temp,
            RuntimeOptions {
                executable,
                node: None,
                pi: None,
                sdk: None,
                path: root.join("bin").into_os_string(),
                search: Vec::new(),
            },
            root,
        )
    }

    #[test]
    fn relocated_mac_and_linux_launch_absolute_argv_with_spaces() {
        for mac in [true, false] {
            let (_temp, options, root) = fixture(mac);
            let runtime = resolve(&options).unwrap();
            assert_eq!(runtime.node, root.join("bin/node"));
            let output = runtime
                .launch()
                .command()
                .args(["--mode", "rpc", "--session-dir", "/a directory/é"])
                .output()
                .unwrap();
            let args = String::from_utf8(output.stdout).unwrap();
            assert_eq!(
                args.lines().collect::<Vec<_>>(),
                vec![
                    runtime.entrypoint.to_str().unwrap(),
                    "--mode",
                    "rpc",
                    "--session-dir",
                    "/a directory/é"
                ]
            );
            assert!(
                runtime
                    .helper_command()
                    .get_envs()
                    .any(|(key, value)| key == "MORINO_PI_SDK_PATH"
                        && value == Some(runtime.package.as_os_str()))
            );
        }
    }
    #[test]
    fn installed_layout_does_not_require_or_select_a_payload() {
        for mac in [true, false] {
            let (_temp, options, root) = fixture(mac);
            // Morino-only packaging creates no runtime payload. Even a stale
            // payload from an older install must not supersede user discovery.
            assert!(resolve(&options).is_ok());
            let stale = options
                .executable
                .parent()
                .unwrap()
                .join("../Resources/runtime");
            std::fs::create_dir_all(&stale).unwrap();
            std::fs::write(stale.join("manifest.json"), "invalid historical payload").unwrap();
            assert!(resolve(&options).is_ok());
            assert_eq!(resolve(&options).unwrap().node, root.join("bin/node"));
            let mut missing = options.clone();
            missing.path = OsString::new();
            assert!(resolve(&missing).unwrap_err().contains("node"));
        }
    }
    #[test]
    fn invalid_partial_overrides_never_fall_back() {
        let (_temp, mut options, root) = fixture(false);
        options.node = Some("/missing/explicit-node".into());
        assert!(resolve(&options).unwrap_err().contains("explicit-node"));
        options.node = Some(root.join("bin/node").into_os_string());
        options.pi = Some("/missing/explicit-pi".into());
        assert!(resolve(&options).unwrap_err().contains("explicit-pi"));
    }

    #[test]
    fn runtime_cache_retries_transient_failure_and_pins_first_success() {
        let (_temp, options, _root) = fixture(false);
        let expected = resolve(&options).unwrap();
        let cache = RuntimeCache::new();
        assert!(!cache.resolution_known());
        assert!(cache.cached().is_none());

        let first = cache.get_or_resolve(|| Err(ResolutionError::NotInstalled("missing".into())));
        assert_eq!(first.unwrap_err(), "missing");
        assert!(cache.resolution_known());
        assert_eq!(
            cache.cached(),
            Some(Err(ResolutionError::NotInstalled("missing".into())))
        );

        let mut calls = 0usize;
        let recovered = cache
            .get_or_resolve(|| {
                calls += 1;
                Ok(expected.clone())
            })
            .expect("retry after transient failure must succeed");
        assert_eq!(recovered, &expected);
        assert_eq!(calls, 1);
        assert_eq!(cache.cached(), Some(Ok(recovered)));

        let pinned = cache
            .get_or_resolve(|| {
                calls += 1;
                Err(ResolutionError::Other(
                    "must not re-probe after success".into(),
                ))
            })
            .expect("first success stays cached");
        assert_eq!(pinned, &expected);
        assert_eq!(calls, 1);
    }
}
