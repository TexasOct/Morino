//! macOS bundle exchange and recovery exercised against disposable bundles.
//!
//! The caller must fence desktop startup. The exchange does not control any
//! service process, and the service executables must remain unchanged.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

use octarium_paths::private::DeploymentLock;

use super::{
    handoff::SwapPermit,
    journal::{BUNDLE, Identity, JOURNAL, Journal, WORKSPACE, identity},
    startup::StoppedDesktop,
};

#[derive(Debug, Eq, PartialEq)]
enum Layout {
    Original,
    Exchanged,
}

pub(super) struct Swap<'a> {
    _desktop: &'a StoppedDesktop,
    parent: File,
    workspace: File,
    directory: PathBuf,
    _lock: DeploymentLock,
}

impl<'a> Swap<'a> {
    /// The stage directory is private, alongside the installation, with the
    /// verified candidate already copied to it. Never infer recovery from a
    /// release version or from the mere existence of a backup path.
    pub(super) fn open(parent: &Path, desktop: &'a StoppedDesktop) -> io::Result<Self> {
        let stage = parent.join(WORKSPACE);
        let open_dir = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)
        };
        let workspace = open_dir(&stage)?;
        let info = workspace.metadata()?;
        // SAFETY: geteuid takes no arguments and returns the current effective UID.
        if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
            return Err(io::Error::other("update workspace is not private"));
        }
        Ok(Self {
            _desktop: desktop,
            parent: open_dir(parent)?,
            workspace,
            directory: parent.to_path_buf(),
            _lock: DeploymentLock::acquire(&stage.join("swap.lock"))?,
        })
    }

    pub(super) fn begin(&self, handoff: &SwapPermit<'_>) -> io::Result<()> {
        let (old, candidate) = self.identities()?;
        handoff.check(old, candidate)?;
        if old == candidate || old.device != candidate.device {
            return Err(io::Error::other(
                "bundle exchange requires two directories on one volume",
            ));
        }
        self.check_service_payload()?;
        self.parent.sync_all()?;
        self.persist(
            Journal {
                old,
                candidate,
                accepted: false,
            },
            true,
        )
    }

    pub(super) fn exchange(&self) -> io::Result<()> {
        let record = self.read()?;
        if record.accepted || self.layout(record)? != Layout::Original {
            return Err(io::Error::other("bundle exchange is not pending"));
        }
        self.swap_names()
    }

    pub(super) fn exchange_and_check(
        &self,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let result = self
            .exchange()
            .and_then(|()| check())
            .and_then(|()| self.accept());
        if result.is_err() {
            self.recover()?;
        }
        result
    }

    /// A missing acceptance receipt means the old bundle wins. Keep both
    /// directories and the journal; this method is repeatable after interruption.
    pub(super) fn recover(&self) -> io::Result<()> {
        let record = self.read()?;
        match (record.accepted, self.layout(record)?) {
            (false, Layout::Original) | (true, Layout::Exchanged) => Ok(()),
            (false, Layout::Exchanged) => self.swap_names(),
            (true, Layout::Original) => Err(io::Error::other("accepted bundle was moved")),
        }
    }

    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    pub(super) fn recover_failed_exec(&self) -> io::Result<()> {
        let mut record = self.read()?;
        if !record.accepted || self.layout(record)? != Layout::Exchanged {
            return Err(io::Error::other("no accepted candidate to restore"));
        }
        record.accepted = false;
        self.persist(record, false)?;
        self.recover()
    }

    /// Called only after the owner has obtained startup and compatibility proof.
    /// The predecessor deliberately remains in the workspace after acceptance.
    pub(super) fn accept(&self) -> io::Result<()> {
        let mut record = self.read()?;
        if self.layout(record)? != Layout::Exchanged {
            return Err(io::Error::other("candidate is not installed"));
        }
        record.accepted = true;
        self.persist(record, false)
    }

    fn validate_directories(&self) -> io::Result<()> {
        for (path, open) in [
            (self.directory.clone(), &self.parent),
            (self.directory.join(WORKSPACE), &self.workspace),
        ] {
            let metadata = open.metadata()?;
            let named = identity(&path)?;
            if named.device != metadata.dev() || named.inode != metadata.ino() {
                return Err(io::Error::other(
                    "update directories changed during the transaction",
                ));
            }
        }
        Ok(())
    }

    fn identities(&self) -> io::Result<(Identity, Identity)> {
        self.validate_directories()?;
        Ok((
            identity(&self.directory.join(BUNDLE))?,
            identity(&self.directory.join(WORKSPACE).join(BUNDLE))?,
        ))
    }

    fn layout(&self, record: Journal) -> io::Result<Layout> {
        let directories = self.identities()?;
        if directories == (record.old, record.candidate) {
            Ok(Layout::Original)
        } else if directories == (record.candidate, record.old) {
            Ok(Layout::Exchanged)
        } else {
            Err(io::Error::other(
                "bundle identities no longer match the journal",
            ))
        }
    }

    // A managed supervisor can start its daemon from this path after we
    // replace the bundle. Client OTA may not indirectly change that binary.
    fn check_service_payload(&self) -> io::Result<()> {
        self.validate_directories()?;
        check_service_pair(
            &self.directory.join(BUNDLE),
            &self.directory.join(WORKSPACE).join(BUNDLE),
        )
    }

    fn swap_names(&self) -> io::Result<()> {
        self.check_service_payload()?;
        let name = c"Octarium.app";
        // SAFETY: both directory descriptors and the C string stay live for the call.
        let result = unsafe {
            libc::renameatx_np(
                self.workspace.as_raw_fd(),
                name.as_ptr(),
                self.parent.as_raw_fd(),
                name.as_ptr(),
                libc::RENAME_SWAP,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        self.parent.sync_all()?;
        self.workspace.sync_all()
    }

    fn read(&self) -> io::Result<Journal> {
        self.validate_directories()?;
        Journal::read(&self.directory.join(WORKSPACE).join(JOURNAL))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "swap journal is missing"))
    }

    fn persist(&self, record: Journal, new: bool) -> io::Result<()> {
        self.validate_directories()?;
        let dir = self.directory.join(WORKSPACE);
        let document = dir.join(JOURNAL);
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, &record).map_err(io::Error::other)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        if new {
            tmp.persist_noclobber(document)?;
        } else {
            tmp.persist(document)?;
        }
        self.workspace.sync_all()
    }
}

pub(super) fn check_service_pair(left: &Path, right: &Path) -> io::Result<()> {
    let left = service_directory(left)?;
    let right = service_directory(right)?;
    for name in ["octarium-daemon", "octarium-supervisor"] {
        if !same_service_executable(&left.join(name), &right.join(name))? {
            return Err(io::Error::other(format!("client OTA cannot change {name}")));
        }
    }
    Ok(())
}

fn service_directory(bundle: &Path) -> io::Result<PathBuf> {
    let contents = bundle.join("Contents");
    let bin = contents.join("MacOS");
    for entry in [bundle, contents.as_path(), bin.as_path()] {
        identity(entry)?;
    }
    Ok(bin)
}

fn same_service_executable(left: &Path, right: &Path) -> io::Result<bool> {
    let open = |path: &Path| {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
    };
    let (mut left, mut right) = (open(left)?, open(right)?);
    let (a, b) = (left.metadata()?, right.metadata()?);
    if !a.is_file()
        || !b.is_file()
        || a.mode() & 0o111 == 0
        || a.mode() & 0o7777 != b.mode() & 0o7777
        || a.len() != b.len()
    {
        return Ok(false);
    }
    let mut a_buf = [0; 8192];
    let mut b_buf = [0; 8192];
    let mut remaining = a.len();
    while remaining != 0 {
        let chunk = remaining.min(a_buf.len() as u64) as usize;
        left.read_exact(&mut a_buf[..chunk])?;
        right.read_exact(&mut b_buf[..chunk])?;
        if a_buf[..chunk] != b_buf[..chunk] {
            return Ok(false);
        }
        remaining -= chunk as u64;
    }
    let mut extra = [0];
    Ok(left.read(&mut extra)? == 0 && right.read(&mut extra)? == 0)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt},
    };

    use super::*;
    use crate::updates::handoff::Handoff;

    fn begin_fixture(swap: &Swap<'_>) -> io::Result<()> {
        let receipt = Handoff::prepare(&swap.directory)?.fixture_receipt();
        swap.begin(&SwapPermit::receive(receipt.as_slice(), swap._desktop)?)
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join(WORKSPACE);
        fs::DirBuilder::new().mode(0o700).create(&stage).unwrap();
        for (path, bytes) in [
            (root.path().join(BUNDLE), b"old"),
            (stage.join(BUNDLE), b"new"),
        ] {
            fs::create_dir(&path).unwrap();
            fs::write(path.join("release"), bytes).unwrap();
            let bin = path.join("Contents/MacOS");
            fs::create_dir_all(&bin).unwrap();
            for (name, bytes) in [
                ("octarium-daemon", b"original daemon".as_slice()),
                ("octarium-supervisor", b"original supervisor".as_slice()),
            ] {
                let executable = bin.join(name);
                fs::write(&executable, bytes).unwrap();
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        root
    }

    fn versions(root: &Path) -> (Vec<u8>, Vec<u8>) {
        (
            fs::read(root.join(BUNDLE).join("release")).unwrap(),
            fs::read(root.join(WORKSPACE).join(BUNDLE).join("release")).unwrap(),
        )
    }

    #[test]
    fn helper_exchanges_only_after_an_explicit_clean_client_handoff() {
        use std::{
            io::BufRead,
            process::{Command, Stdio},
        };

        for disposition in [
            "ordinary-exit",
            "failed-save",
            "failed-exec",
            "missing-receipt",
            "stale-candidate",
            "other-desktop-running",
            "killed",
            "install",
        ] {
            let root = fixture();
            let path = root.path().canonicalize().unwrap();
            let _other_desktop = (disposition == "other-desktop-running")
                .then(|| super::super::startup::enter_in(&path).unwrap());
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "updates::swap::tests::handoff_process",
                    "--nocapture",
                ])
                .env("OCTARIUM_TEST_HANDOFF_ROOT", &path)
                .env(
                    "OCTARIUM_TEST_HANDOFF_ROLE",
                    if disposition == "missing-receipt" {
                        "helper"
                    } else {
                        disposition
                    },
                )
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            if disposition == "killed" {
                let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
                loop {
                    let mut line = String::new();
                    assert_ne!(output.read_line(&mut line).unwrap(), 0);
                    if line.trim() == "handoff prepared" {
                        break;
                    }
                }
                child.kill().unwrap();
            }
            let status = child.wait().unwrap();
            assert_eq!(
                status.success(),
                !matches!(
                    disposition,
                    "killed" | "missing-receipt" | "stale-candidate" | "other-desktop-running"
                ),
                "{disposition}"
            );
            if disposition == "killed" {
                use std::os::unix::process::ExitStatusExt;
                assert_eq!(status.signal(), Some(libc::SIGKILL));
            }
            let expected = if disposition == "install" {
                b"new"
            } else {
                b"old"
            };
            assert_eq!(versions(&path).0, expected, "{disposition}");
            assert_eq!(
                path.join(WORKSPACE).join(JOURNAL).exists(),
                disposition == "install"
            );
        }
    }

    #[test]
    fn handoff_process() {
        let Some(root) = std::env::var_os("OCTARIUM_TEST_HANDOFF_ROOT").map(PathBuf::from) else {
            return;
        };
        use super::super::startup::enter_in;
        let role = std::env::var("OCTARIUM_TEST_HANDOFF_ROLE").unwrap();
        if role == "helper" {
            let desktop = StoppedDesktop::reserve(&root).unwrap();
            let handoff = SwapPermit::receive(std::io::stdin().lock(), &desktop).unwrap();
            let swap = Swap::open(&root, &desktop).unwrap();
            swap.begin(&handoff).unwrap();
            swap.exchange().unwrap();
            return;
        }
        let _running = enter_in(&root).unwrap();
        // Exercise the copy-and-publish path before handing its exact verified
        // directory identities to the helper. The fixture verifier stands in
        // for the native publisher check, which needs formal signed artifacts.
        let source = root.join(WORKSPACE).join(BUNDLE);
        let incoming = root.join("incoming.app");
        fs::rename(&source, &incoming).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let handoff = crate::updates::stage::StagedBundle::copy(
            &root.join(BUNDLE),
            &incoming,
            &cancel,
            |app| {
                fs::read(app.join("release"))
                    .is_ok_and(|bytes| bytes == b"new")
                    .then_some(())
                    .ok_or(())
            },
        )
        .unwrap()
        .publish(&cancel)
        .unwrap();
        if role == "ordinary-exit" {
            return;
        }
        if role == "killed" {
            println!("handoff prepared");
            std::thread::park_timeout(std::time::Duration::from_secs(10));
            panic!("client should have been killed before handoff");
        }
        if role == "stale-candidate" {
            let candidate = root.join(WORKSPACE).join(BUNDLE);
            let saved = candidate.with_extension("replaced");
            fs::rename(&candidate, &saved).unwrap();
            fs::create_dir(&candidate).unwrap();
            fs::write(candidate.join("release"), b"different candidate").unwrap();
            fs::rename(saved.join("Contents"), candidate.join("Contents")).unwrap();
        }
        let helper_path = if role == "failed-exec" {
            root.join("missing-helper")
        } else {
            std::env::current_exe().unwrap()
        };
        let mut helper = std::process::Command::new(helper_path);
        helper
            .args(["--exact", "updates::swap::tests::handoff_process"])
            .env("OCTARIUM_TEST_HANDOFF_ROLE", "helper");
        let error = handoff.after_shutdown(role != "failed-save", &mut helper);
        match role.as_str() {
            "failed-exec" => assert_eq!(error.unwrap_err().kind(), io::ErrorKind::NotFound),
            "failed-save" => {
                assert_eq!(error.unwrap_err().to_string(), "client state was not saved")
            }
            _ => panic!("exec returned unexpectedly: {error:?}"),
        }
    }

    #[test]
    fn unaccepted_exchange_recovers_old_bundle_after_helper_is_lost() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        assert!(begin_fixture(&swap).is_err());
        assert!(Swap::open(&path, &desktop).is_err());
        swap.recover().unwrap(); // crash before exchange leaves the old bundle installed
        assert_eq!(versions(root.path()), (b"old".to_vec(), b"new".to_vec()));
        let executable = path.join(BUNDLE).join("Contents/MacOS/octarium");
        let staged_executable = path
            .join(WORKSPACE)
            .join(BUNDLE)
            .join("Contents/MacOS/octarium");
        assert!(super::super::startup::check_installed_bundle(&executable).is_ok());
        assert!(super::super::startup::check_installed_bundle(&staged_executable).is_err());
        swap.exchange().unwrap();
        assert_eq!(versions(root.path()), (b"new".to_vec(), b"old".to_vec()));
        assert!(super::super::startup::check_installed_bundle(&executable).is_err());
        drop(swap); // reopen without relying on any in-memory phase
        drop(desktop);
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let recovery = Swap::open(&path, &desktop).unwrap();
        recovery.recover().unwrap();
        recovery.recover().unwrap();
        assert!(super::super::startup::check_installed_bundle(&executable).is_ok());
        assert_eq!(versions(root.path()), (b"old".to_vec(), b"new".to_vec()));
    }

    #[test]
    fn refuses_service_binary_changes_before_and_after_recording_the_exchange() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        let staged = path.join(WORKSPACE).join(BUNDLE).join("Contents/MacOS");
        let daemon = staged.join("octarium-daemon");
        fs::write(&daemon, b"modified daemon").unwrap(); // Same length, different bytes.
        assert!(begin_fixture(&swap).is_err());
        assert!(!path.join(WORKSPACE).join(JOURNAL).exists());
        fs::write(&daemon, b"original daemon").unwrap();
        begin_fixture(&swap).unwrap();
        fs::remove_file(staged.join("octarium-supervisor")).unwrap();
        std::os::unix::fs::symlink(
            path.join(BUNDLE).join("Contents/MacOS/octarium-supervisor"),
            staged.join("octarium-supervisor"),
        )
        .unwrap();
        assert!(swap.exchange().is_err());
        assert_eq!(versions(&path), (b"old".to_vec(), b"new".to_vec()));
    }

    #[test]
    fn accepted_exchange_keeps_new_bundle_and_preserves_predecessor() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        assert!(swap.accept().is_err());
        swap.exchange().unwrap();
        swap.accept().unwrap();
        assert!(
            super::super::startup::check_installed_bundle(
                &path.join(BUNDLE).join("Contents/MacOS/octarium")
            )
            .is_ok()
        );
        drop(swap);
        Swap::open(&path, &desktop).unwrap().recover().unwrap();
        assert_eq!(versions(root.path()), (b"new".to_vec(), b"old".to_vec()));
    }

    #[test]
    fn unsuccessful_candidate_check_restores_the_predecessor_before_startup() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();

        let error = swap.exchange_and_check(|| {
            assert_eq!(versions(&path), (b"new".to_vec(), b"old".to_vec()));
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "daemon check timed out",
            ))
        });

        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(versions(&path), (b"old".to_vec(), b"new".to_vec()));
        assert!(
            super::super::startup::check_installed_bundle(
                &path.join(BUNDLE).join("Contents/MacOS/octarium")
            )
            .is_ok()
        );
    }

    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    #[test]
    fn failed_exec_restores_the_predecessor_under_the_install_lock() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        swap.exchange_and_check(|| Ok(())).unwrap();
        swap.recover_failed_exec().unwrap();
        assert_eq!(versions(&path), (b"old".to_vec(), b"new".to_vec()));
    }

    #[test]
    fn desktop_update_does_not_require_an_inactive_service_endpoint() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let socket = path.join("daemon.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        swap.exchange().unwrap();
        let _client = std::os::unix::net::UnixStream::connect(socket).unwrap();
        listener.accept().unwrap();
        assert_eq!(versions(&path), (b"new".to_vec(), b"old".to_vec()));
    }

    #[test]
    fn refuses_to_exchange_when_the_staging_directory_was_replaced() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        let stage = root.path().join(WORKSPACE);
        let moved = root.path().join("previous-stage");
        fs::rename(&stage, &moved).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&stage).unwrap();
        fs::copy(moved.join(JOURNAL), stage.join(JOURNAL)).unwrap();
        fs::rename(moved.join(BUNDLE), stage.join(BUNDLE)).unwrap();
        assert!(swap.exchange().is_err());
        assert!(swap.recover().is_err());
        assert_eq!(versions(root.path()), (b"old".to_vec(), b"new".to_vec()));
    }

    #[test]
    fn refuses_recovery_when_the_candidate_directory_was_replaced() {
        let root = fixture();
        let path = root.path().canonicalize().unwrap();
        let desktop = StoppedDesktop::reserve(&path).unwrap();
        let swap = Swap::open(&path, &desktop).unwrap();
        begin_fixture(&swap).unwrap();
        let stage = root.path().join(WORKSPACE).join(BUNDLE);
        fs::rename(&stage, stage.with_extension("saved")).unwrap();
        fs::create_dir(&stage).unwrap();
        assert!(swap.recover().is_err());
        assert!(swap.exchange().is_err());
        assert_eq!(
            fs::read(root.path().join(BUNDLE).join("release")).unwrap(),
            b"old"
        );
    }
}
