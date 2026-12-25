//! One default home for Morino-owned data, independent of UI and adapters.

pub mod private;
pub mod remote;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Per-user owned paths. Native agent configuration and credentials are not
/// relocated here. Explicit data/session/client overrides retain their old
/// meaning and keep the legacy layout when no layout root is selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPaths {
    home: PathBuf,
    root: PathBuf,
    data: PathBuf,
    sessions: PathBuf,
    client: PathBuf,
    legacy_layout: bool,
}

impl UserPaths {
    pub fn discover() -> Self {
        Self::from_environment(|name| std::env::var_os(name))
    }

    /// Capture a supplied environment without mutating process globals.
    pub fn from_environment(get: impl Fn(&str) -> Option<OsString>) -> Self {
        Self::from_environment_for(get, cfg!(target_os = "ios"))
    }

    /// Capture a supplied environment using the iOS app-sandbox layout
    /// (`<HOME>/Library/Application Support/Morino`).
    pub fn from_ios_environment(get: impl Fn(&str) -> Option<OsString>) -> Self {
        Self::from_environment_for(get, true)
    }

    fn from_environment_for(get: impl Fn(&str) -> Option<OsString>, ios: bool) -> Self {
        let home = get("HOME")
            .filter(|value| !value.is_empty())
            .or_else(|| get("USERPROFILE").filter(|value| !value.is_empty()))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let explicit_root = get("MORINO_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let root = explicit_root
            .clone()
            .unwrap_or_else(|| default_root(&home, ios));
        let data_override = get("MORINO_UI_DATA_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let sessions_override = get("MORINO_SESSION_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let client_override = get("MORINO_CLIENT_DATA_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let legacy_layout = explicit_root.is_none()
            && (data_override.is_some()
                || sessions_override.is_some()
                || client_override.is_some());
        let data = data_override.unwrap_or_else(|| {
            if legacy_layout {
                root.clone()
            } else {
                root.join("data").join("daemon")
            }
        });
        let sessions = sessions_override.unwrap_or_else(|| {
            if legacy_layout {
                data.join("sessions")
            } else {
                root.join("data").join("agents").join("sessions")
            }
        });
        let client = client_override.unwrap_or_else(|| {
            if legacy_layout {
                data.join("client")
            } else {
                root.join("data").join("client")
            }
        });
        Self {
            home,
            root,
            data,
            sessions,
            client,
            legacy_layout,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn data(&self) -> &Path {
        &self.data
    }
    pub fn sessions(&self) -> &Path {
        &self.sessions
    }
    pub fn client(&self) -> &Path {
        &self.client
    }
    pub fn legacy_layout(&self) -> bool {
        self.legacy_layout
    }
    pub fn surface(&self) -> PathBuf {
        self.data.join("surface")
    }
    pub fn runtime(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("run")
        } else {
            self.root.join("runtime").join("daemon")
        }
    }
    pub fn supervisor_runtime(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("manager").join("local")
        } else {
            self.root.join("runtime").join("supervisor")
        }
    }
    pub fn update_coordination(&self) -> PathBuf {
        if self.legacy_layout {
            self.root.join("update-coordination")
        } else {
            self.root
                .join("runtime")
                .join("update-coordination")
        }
    }
    pub fn runtime_history_store(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("runtime-history-store")
        } else {
            self.root
                .join("cache")
                .join("runtime-history")
                .join("store")
        }
    }
    pub fn runtime_history_cache(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("runtime-history-cache")
        } else {
            self.root
                .join("cache")
                .join("runtime-history")
                .join("cache")
        }
    }
    pub fn worktrees(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("worktrees")
        } else {
            self.root.join("worktrees")
        }
    }
    pub fn remote_tls(&self) -> PathBuf {
        if self.legacy_layout {
            self.data.join("remote-tls")
        } else {
            self.root
                .join("secrets")
                .join("daemon")
                .join("remote-tls")
        }
    }
    pub fn paired_credentials(&self) -> PathBuf {
        if self.legacy_layout {
            self.client.join("paired-credentials")
        } else {
            self.root
                .join("secrets")
                .join("client")
                .join("paired-credentials")
        }
    }
    pub fn updater_cache(&self) -> PathBuf {
        if self.legacy_layout {
            self.client.join("updates").join("downloads")
        } else {
            self.root.join("cache").join("updater").join("downloads")
        }
    }
    pub fn updater_channel_file(&self) -> PathBuf {
        if self.legacy_layout {
            self.client.join("updates").join("channel-v1")
        } else {
            self.client.join("updates").join("channel")
        }
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Directories a packaged application must search in addition to `PATH`.
    ///
    /// An application opened from Finder or the Dock inherits the launcher's
    /// minimal `PATH`, so a Node, Pi or package-manager installation that a
    /// login shell resolves is invisible to it. Every entry here is derived
    /// from the home directory; whether a directory exists stays with the
    /// caller that probes the file system.
    pub fn bin_directories(&self) -> Vec<PathBuf> {
        let mut directories = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/opt/homebrew/sbin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/local/sbin"),
        ];
        let home = (!self.home.as_os_str().is_empty()).then_some(self.home.as_path());
        if let Some(home) = home {
            for relative in [
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
                ".asdf/shims",
                ".nodenv/shims",
                ".local/share/mise/shims",
                "Library/pnpm",
                ".nvm/current/bin",
            ] {
                directories.push(home.join(relative));
            }
        }
        directories
    }
}

fn default_root(home: &Path, ios: bool) -> PathBuf {
    if ios {
        home.join("Library")
            .join("Application Support")
            .join("Morino")
    } else {
        home.join(".morino")
    }
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };

    use super::{UserPaths, default_root};

    #[test]
    fn default_root_uses_application_support_on_ios() {
        let home = Path::new("/var/mobile/Containers/Data/Application/UUID");
        assert_eq!(
            default_root(home, true),
            Path::new(
                "/var/mobile/Containers/Data/Application/UUID/Library/Application Support/Morino"
            )
        );
        assert_eq!(
            default_root(home, false),
            Path::new("/var/mobile/Containers/Data/Application/UUID/.morino")
        );
    }

    #[test]
    fn ios_environment_always_uses_application_support_under_home() {
        let paths = UserPaths::from_ios_environment(|name| match name {
            "HOME" => Some("/var/mobile/Containers/Data/Application/UUID".into()),
            _ => None,
        });
        assert_eq!(
            paths.root(),
            Path::new(
                "/var/mobile/Containers/Data/Application/UUID/Library/Application Support/Morino"
            )
        );
        assert_eq!(
            paths.client(),
            Path::new(
                "/var/mobile/Containers/Data/Application/UUID/Library/Application Support/Morino/data/client"
            )
        );
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn ios_discover_resolves_inside_application_support_under_simulator_home() {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .expect("iOS environment must define HOME");
        let paths = UserPaths::discover();
        let expected = home
            .join("Library")
            .join("Application Support")
            .join("Morino");
        assert_eq!(paths.root(), expected);
        assert_eq!(paths.client(), expected.join("data/client"));
        assert!(!paths.root().starts_with(home.join(".morino")));
    }

    #[test]
    fn defaults_share_one_home_not_platform_xdg_or_temporary_roots() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some("/users/example".into()),
            "XDG_DATA_HOME" | "XDG_RUNTIME_DIR" | "XDG_STATE_HOME" => Some("/elsewhere".into()),
            _ => None,
        });
        let expected_root = default_root(Path::new("/users/example"), cfg!(target_os = "ios"));
        assert_eq!(paths.root(), expected_root);
        assert_eq!(paths.data(), expected_root.join("data/daemon"));
        assert_eq!(
            paths.sessions(),
            expected_root.join("data/agents/sessions")
        );
        assert_eq!(paths.client(), expected_root.join("data/client"));
        assert_eq!(paths.runtime(), expected_root.join("runtime/daemon"));
        assert_eq!(
            paths.supervisor_runtime(),
            expected_root.join("runtime/supervisor")
        );
        assert_eq!(
            paths.runtime_history_store(),
            expected_root.join("cache/runtime-history/store")
        );
        assert_eq!(paths.worktrees(), expected_root.join("worktrees"));
        assert_eq!(
            paths.remote_tls(),
            expected_root.join("secrets/daemon/remote-tls")
        );
        assert_eq!(
            paths.paired_credentials(),
            expected_root.join("secrets/client/paired-credentials")
        );
        assert_eq!(
            paths.updater_cache(),
            expected_root.join("cache/updater/downloads")
        );
        assert_eq!(
            paths.update_coordination(),
            expected_root.join("runtime/update-coordination")
        );
        assert_eq!(paths.logs(), expected_root.join("logs"));
        assert!(!paths.legacy_layout());
    }

    #[test]
    fn bin_directories_derive_from_home_not_from_ambient_path() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some("/users/example".into()),
            _ => None,
        });
        let directories = paths.bin_directories();
        assert!(directories.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(directories.contains(&PathBuf::from("/usr/local/bin")));
        assert!(directories.contains(&PathBuf::from("/users/example/.local/bin")));
        assert!(directories.contains(&PathBuf::from("/users/example/.nvm/current/bin")));
        assert!(
            directories.iter().all(|directory| directory.is_absolute()),
            "search directories stay absolute so a launch cannot be redirected"
        );
    }

    #[test]
    fn explicit_client_root_overrides_data_client() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some("/users/example".into()),
            "MORINO_UI_DATA_DIR" => Some("/isolated/data".into()),
            "MORINO_CLIENT_DATA_DIR" => Some("/isolated/client".into()),
            _ => None,
        });
        assert_eq!(paths.data(), Path::new("/isolated/data"));
        assert_eq!(paths.client(), Path::new("/isolated/client"));
        assert!(paths.legacy_layout());
        assert_eq!(paths.runtime(), Path::new("/isolated/data/run"));
        assert_eq!(
            paths.supervisor_runtime(),
            Path::new("/isolated/data/manager/local")
        );
        assert_eq!(
            paths.remote_tls(),
            Path::new("/isolated/data/remote-tls")
        );
        assert_eq!(
            paths.paired_credentials(),
            Path::new("/isolated/client/paired-credentials")
        );
    }

    #[test]
    fn explicit_layout_root_selects_the_clean_layout() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some("/users/example".into()),
            "MORINO_HOME" => Some("/isolated/morino".into()),
            "MORINO_UI_DATA_DIR" => Some("/isolated/daemon".into()),
            _ => None,
        });
        assert!(!paths.legacy_layout());
        assert_eq!(paths.root(), Path::new("/isolated/morino"));
        assert_eq!(paths.data(), Path::new("/isolated/daemon"));
        assert_eq!(
            paths.client(),
            Path::new("/isolated/morino/data/client")
        );
        assert_eq!(
            paths.runtime(),
            Path::new("/isolated/morino/runtime/daemon")
        );
        assert_eq!(
            paths.runtime_history_store(),
            Path::new("/isolated/morino/cache/runtime-history/store")
        );
    }

    #[test]
    fn empty_home_still_uses_a_nonempty_user_profile() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some(OsString::new()),
            "USERPROFILE" => Some("/users/windows".into()),
            _ => None,
        });
        assert_eq!(
            paths.root(),
            default_root(Path::new("/users/windows"), cfg!(target_os = "ios"))
        );
    }

    #[test]
    fn explicit_data_and_session_roots_remain_authoritative() {
        let paths = UserPaths::from_environment(|name| match name {
            "HOME" => Some("/users/example".into()),
            "MORINO_UI_DATA_DIR" => Some("/isolated/data".into()),
            "MORINO_SESSION_DIR" => Some("/isolated/history".into()),
            _ => None,
        });
        assert_eq!(paths.sessions(), Path::new("/isolated/history"));
        assert_eq!(paths.client(), Path::new("/isolated/data/client"));
        assert_eq!(paths.runtime(), Path::new("/isolated/data/run"));
        let paths = UserPaths::from_environment(|name| match name {
            "USERPROFILE" => Some("/users/windows".into()),
            _ => None,
        });
        assert_eq!(
            paths.sessions(),
            default_root(Path::new("/users/windows"), cfg!(target_os = "ios"))
                .join("data/agents/sessions")
        );
    }
}
