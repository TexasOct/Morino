//! Owner-only management files: the deployment lock and private directories.
//!
//! Both the client's registration documents and the desktop daemon manager keep
//! files under paths the user alone may modify. The rules are the same on every
//! platform that has them (macOS, Linux, iOS), so they live here instead of in
//! the process manager a mobile client does not link.
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

/// A stable, owner-only lock inode. Never unlink this file, including on drop.
pub struct DeploymentLock {
    _file: File,
}

impl DeploymentLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
        Self::acquire_with(path, libc::LOCK_EX)
    }

    /// Hold the same inode for a cooperating reader. An exclusive reservation
    /// cannot succeed until all shared holders have closed their handles.
    pub fn acquire_shared(path: &Path) -> io::Result<Self> {
        Self::acquire_with(path, libc::LOCK_SH)
    }

    fn acquire_with(path: &Path, operation: libc::c_int) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        validate_file(&metadata)?;
        // SAFETY: file owns a valid descriptor, with no borrowed pointers.
        if unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let named = fs::symlink_metadata(path)?;
        if named.dev() != metadata.dev() || named.ino() != metadata.ino() {
            return Err(io::Error::other("lock path changed during acquisition"));
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(Self { _file: file })
    }
}

/// A management file is a regular, single-link, user-owned file others cannot write.
pub fn validate_file(metadata: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no arguments or side effects.
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "management file must be a regular, single-link, user-owned, non-writable-by-others file",
        ));
    }
    Ok(())
}

/// Verify each ancestor before creating a child. Only root/user-owned,
/// non-writable ancestors are accepted (root-owned sticky temp roots are safe).
/// Root-owned system aliases such as macOS /var are resolved; user symlinks
/// cannot redirect management files. No caller-supplied directory is deleted.
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    inspect_private_directory(path, true)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Apply the same ancestor safety policy without creating directories or
/// changing permissions. Missing ancestors return `NotFound`, not authority.
pub fn validate_private_directory(path: &Path) -> io::Result<()> {
    inspect_private_directory(path, false)
}

pub fn ios_sandbox_root_for(path: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let home = home.filter(|h| !h.as_os_str().is_empty() && h.parent().is_some())?;
    let app_support = home.join("Library").join("Application Support");
    if path.starts_with(&app_support) {
        Some(app_support)
    } else if path.starts_with(home) {
        Some(home.to_path_buf())
    } else {
        None
    }
}

pub fn android_sandbox_root_for(
    path: &Path,
    morino_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(root) = morino_home.filter(|root| {
        !root.as_os_str().is_empty() && root.parent().is_some() && path.starts_with(root)
    }) {
        return Some(root.to_path_buf());
    }
    ios_sandbox_root_for(path, home)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn ios_sandbox_root(path: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "android")]
    {
        let morino_home = std::env::var_os("MORINO_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        return android_sandbox_root_for(path, morino_home.as_deref(), home.as_deref());
    }
    #[cfg(target_os = "ios")]
    {
        ios_sandbox_root_for(path, home.as_deref())
    }
}

fn inspect_private_directory(path: &Path, create: bool) -> io::Result<()> {
    // On iOS (including iOS Simulator, where CoreSimulator creates the device
    // `data/` root with mode 0775) and Android (where SELinux protects `/data`
    // ancestors above the app's private data directory), the OS sandbox owns
    // every ancestor above the app sandbox root. Enforce strict ownership and
    // mode checks starting below the sandbox root.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let sandbox_root = ios_sandbox_root(path);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let sandbox_root: Option<PathBuf> = None;
    inspect_private_directory_with_sandbox(path, create, sandbox_root.as_deref())
}

fn inspect_private_directory_with_sandbox(
    path: &Path,
    create: bool,
    sandbox_root: Option<&Path>,
) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "private directory must be an absolute path without parent traversal",
        ));
    }
    // SAFETY: geteuid has no arguments or side effects.
    let uid = unsafe { libc::geteuid() };
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component);
        // On physical iOS devices, Seatbelt can deny `lstat` on container
        // ancestors above `HOME`; skip them until we reach the sandbox root,
        // then enforce strict ownership, mode, and symlink checks.
        if sandbox_root.is_some_and(|root| root != prefix.as_path() && root.starts_with(&prefix)) {
            continue;
        }
        let metadata = match fs::symlink_metadata(&prefix) {
            Ok(metadata) => metadata,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match fs::DirBuilder::new().mode(0o700).create(&prefix) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                fs::symlink_metadata(&prefix)?
            }
            Err(error) => return Err(error),
        };
        let metadata = if metadata.file_type().is_symlink() && metadata.uid() == 0 && prefix != path
        {
            fs::metadata(&prefix)?
        } else {
            metadata
        };
        let sticky_root = metadata.uid() == 0 && metadata.mode() & 0o1000 != 0 && prefix != path;
        let os_sandbox_root = sandbox_root == Some(prefix.as_path()) && prefix != path;
        if !metadata.is_dir()
            || (metadata.uid() != uid && metadata.uid() != 0)
            || (metadata.mode() & 0o022 != 0 && !sticky_root && !os_sandbox_root)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("unsafe private-directory ancestor {}", prefix.display()),
            ));
        }
        if prefix == path && metadata.uid() != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "management directory is not user-owned",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs, io,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::{
        android_sandbox_root_for, inspect_private_directory_with_sandbox, ios_sandbox_root_for,
    };
    use crate::UserPaths;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempContainer {
        base: PathBuf,
        home: PathBuf,
    }

    impl TempContainer {
        fn new(label: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let base = std::env::temp_dir()
                .join(format!("morino-paths-{label}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let home = base.join("container");
            fs::create_dir_all(home.join("Library")).unwrap();
            fs::set_permissions(home.join("Library"), fs::Permissions::from_mode(0o755)).unwrap();
            Self { base, home }
        }

        fn lock_home(&self) -> ReadonlyDirGuard {
            ReadonlyDirGuard::lock(&self.home)
        }
    }

    impl Drop for TempContainer {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.home, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    struct ReadonlyDirGuard {
        path: PathBuf,
    }

    impl ReadonlyDirGuard {
        fn lock(path: &Path) -> Self {
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
            Self {
                path: path.to_path_buf(),
            }
        }
    }

    impl Drop for ReadonlyDirGuard {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn ios_sandbox_root_prefers_application_support_and_falls_back_to_home() {
        let home = Path::new("/var/mobile/Containers/Data/Application/UUID");
        let app_support = home.join("Library").join("Application Support");
        assert_eq!(
            ios_sandbox_root_for(&app_support.join("Morino/client"), Some(home)).as_deref(),
            Some(app_support.as_path())
        );
        assert_eq!(
            ios_sandbox_root_for(&home.join("Documents/data"), Some(home)).as_deref(),
            Some(home)
        );
        assert_eq!(
            ios_sandbox_root_for(Path::new("/tmp/other"), Some(home)),
            None
        );
        assert_eq!(
            ios_sandbox_root_for(&app_support.join("Morino"), Some(Path::new(""))),
            None
        );
        assert_eq!(
            ios_sandbox_root_for(&app_support.join("Morino"), None),
            None
        );
    }

    #[test]
    fn android_sandbox_root_prefers_morino_home_and_ignores_root_home_and_group_writable_files() {
        let base = std::env::temp_dir().join(format!(
            "morino-paths-android-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        let files = base.join("files");
        let morino_home = files.join("nsh/app.morino.client/morino");
        fs::create_dir_all(&morino_home).unwrap();
        fs::set_permissions(&files, fs::Permissions::from_mode(0o771)).unwrap();
        fs::set_permissions(files.join("nsh"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            files.join("nsh/app.morino.client"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::set_permissions(&morino_home, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(
            ios_sandbox_root_for(
                Path::new("/data/user/0/app/files/morino/data"),
                Some(Path::new("/")),
            ),
            None
        );
        let creds = morino_home.join("secrets/client/paired-credentials");
        assert_eq!(
            android_sandbox_root_for(&creds, Some(&morino_home), Some(Path::new("/"))).as_deref(),
            Some(morino_home.as_path())
        );

        inspect_private_directory_with_sandbox(&creds, true, Some(&morino_home)).unwrap();
        inspect_private_directory_with_sandbox(&creds, false, Some(&morino_home)).unwrap();

        fs::set_permissions(
            morino_home.join("secrets"),
            fs::Permissions::from_mode(0o775),
        )
        .unwrap();
        let err = inspect_private_directory_with_sandbox(&creds, false, Some(&morino_home))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn readonly_ios_container_blocks_dot_morino_and_allows_application_support() {
        let container = TempContainer::new("readonly");
        let _guard = container.lock_home();

        let legacy = container.home.join(".morino/client/paired-credentials");
        let err = inspect_private_directory_with_sandbox(&legacy, true, Some(&container.home))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let home_os = container.home.as_os_str().to_os_string();
        let client = UserPaths::from_ios_environment(|k| (k == "HOME").then(|| home_os.clone()))
            .client()
            .to_path_buf();
        let creds = client.join("paired-credentials");
        let app_support = container.home.join("Library").join("Application Support");
        let morino = app_support.join("Morino");

        let before =
            inspect_private_directory_with_sandbox(&creds, false, Some(&app_support)).unwrap_err();
        assert_eq!(before.kind(), io::ErrorKind::NotFound);

        inspect_private_directory_with_sandbox(&creds, true, Some(&app_support)).unwrap();
        for dir in [&morino, &client, &creds] {
            let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "expected 0700 on {}", dir.display());
        }
        inspect_private_directory_with_sandbox(&creds, false, Some(&app_support)).unwrap();
        assert!(!container.home.join(".morino").exists());
    }

    #[test]
    fn preexisting_group_writable_application_support_succeeds_while_tampered_child_fails() {
        let container = TempContainer::new("group-writable");
        let app_support = container.home.join("Library").join("Application Support");
        fs::create_dir_all(&app_support).unwrap();
        fs::set_permissions(&app_support, fs::Permissions::from_mode(0o775)).unwrap();
        let _guard = container.lock_home();

        let home_os = container.home.as_os_str().to_os_string();
        let client = UserPaths::from_ios_environment(|k| (k == "HOME").then(|| home_os.clone()))
            .client()
            .to_path_buf();
        let creds = client.join("paired-credentials");
        let morino = app_support.join("Morino");

        inspect_private_directory_with_sandbox(&creds, true, Some(&app_support)).unwrap();
        assert!(creds.is_dir());

        fs::set_permissions(&morino, fs::Permissions::from_mode(0o775)).unwrap();
        let err =
            inspect_private_directory_with_sandbox(&creds, false, Some(&app_support)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[cfg(target_os = "ios")]
    #[test]
    fn ios_simulator_readonly_home_end_to_end() {
        use super::{ensure_private_directory, validate_private_directory};

        let enforced = std::env::var_os("MORINO_IOS_READONLY_HOME_TEST").is_some();
        if enforced {
            let home = std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .expect("SIMCTL_CHILD_HOME must be set");
            let paths = UserPaths::discover();
            let expected_root = home
                .join("Library")
                .join("Application Support")
                .join("Morino");
            assert_eq!(paths.root(), expected_root);
            let creds = paths.client().join("paired-credentials");
            ensure_private_directory(&creds).unwrap();
            validate_private_directory(&creds).unwrap();
            let mode = fs::metadata(&creds).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
            let err = fs::create_dir(home.join(".morino")).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert!(!home.join(".morino").exists());
        } else {
            let container = TempContainer::new("sim-fallback");
            let _guard = container.lock_home();
            let home_os = container.home.as_os_str().to_os_string();
            let creds = UserPaths::from_ios_environment(|k| (k == "HOME").then(|| home_os.clone()))
                .client()
                .join("paired-credentials");
            let app_support = container.home.join("Library").join("Application Support");
            inspect_private_directory_with_sandbox(&creds, true, Some(&app_support)).unwrap();
            inspect_private_directory_with_sandbox(&creds, false, Some(&app_support)).unwrap();
        }
    }
}
