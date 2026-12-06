//! Signed client-only installation. The helper runs from a private copy.
use std::{
    fs, io,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    ReleaseId, Status, Updates, github,
    handoff::SwapPermit,
    journal::{BUNDLE, JOURNAL, Journal, WORKSPACE, identity},
    package::verify,
    stage::StagedBundle,
    startup::StoppedDesktop,
    swap::Swap,
};

const HELPER: &str = "--ota-install-helper";
const PROBE: &str = "--ota-install-probe";
const EXECUTABLE: &str = "Contents/MacOS/octarium";

pub(crate) struct Installation {
    updates: Updates,
    release: ReleaseId,
    staged: StagedBundle,
    installed: PathBuf,
    socket: PathBuf,
    version: semver::Version,
    expires_at: chrono::DateTime<chrono::Utc>,
}

fn installed_bundle() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|bundle| bundle.ends_with(BUNDLE) && exe == bundle.join(EXECUTABLE))
        .ok_or_else(|| io::Error::other("installation requires a packaged Octarium.app"))?;
    let info = bundle.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments.
    if !info.is_dir() || info.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other(
            "installation must be owned by the current user",
        ));
    }
    Ok(bundle.to_owned())
}

/// The installation policy is fixed for the life of the process: the installed
/// app decides which signer a replacement must match.
fn install_publisher(installed: &Path) -> Option<super::publisher::Publisher> {
    static CACHE: std::sync::OnceLock<Option<super::publisher::Publisher>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| github::install_publisher(installed))
        .clone()
}

impl Updates {
    /// Internal builds may only swap in a release whose packaging kept the
    /// installed service executables byte for byte.
    pub(crate) fn can_install_candidate(&self, candidate: &super::Candidate) -> bool {
        self.install_binding().is_some_and(|publisher| {
            !publisher.requires_retained_services() || candidate.retains_services
        })
    }

    fn install_binding(&self) -> Option<super::publisher::Publisher> {
        self.active_config()?;
        install_publisher(&installed_bundle().ok()?)
    }

    pub(crate) fn can_cancel_install(&self, id: ReleaseId) -> bool {
        let admission = self.0.admission.lock().unwrap();
        admission.transfer.is_some()
            && matches!(&self.0.snapshot.borrow().status, Status::Opening(c) if c.id == id)
    }

    pub(crate) fn cancel_install(&self, id: ReleaseId) {
        let admission = self.0.admission.lock().unwrap();
        if matches!(&self.0.snapshot.borrow().status, Status::Opening(c) if c.id == id)
            && let Some(cancel) = &admission.transfer
        {
            cancel.store(true, Ordering::Release);
        }
    }

    /// Keep the verified package available on errors.
    pub(crate) fn prepare_install(
        &self,
        id: ReleaseId,
        socket: PathBuf,
    ) -> io::Result<Installation> {
        let installed = installed_bundle()?;
        let publisher =
            install_publisher(&installed).ok_or_else(|| io::Error::other("missing publisher"))?;
        let cancel = Arc::new(AtomicBool::new(false));
        let (candidate, prepared) = {
            let mut admission = self.0.admission.lock().unwrap();
            let config = self
                .active_config()
                .ok_or_else(|| io::Error::other("updates unavailable"))?;
            let candidate = match &self.0.snapshot.borrow().status {
                Status::Ready(c) if c.id == id && c.expires_at > (config.now)() => c.clone(),
                _ => return Err(io::Error::other("update is no longer ready")),
            };
            if publisher.requires_retained_services() && !candidate.retains_services {
                return Err(io::Error::other(
                    "release does not retain installed services",
                ));
            }
            let prepared = admission
                .prepared
                .take()
                .ok_or_else(|| io::Error::other("missing update package"))?;
            admission.transfer = Some(cancel.clone());
            self.0
                .snapshot
                .send_modify(|s| s.status = Status::Opening(candidate.clone()));
            (candidate, prepared)
        };
        let result = (|| {
            let fresh = self
                .fetch()
                .map_err(|_| io::Error::other("could not refresh the signed update"))?
                .0;
            if !fresh.is_some_and(|fresh| fresh.id == id) {
                return Err(io::Error::other("update changed before installation"));
            }
            let artifact = candidate
                .artifact
                .as_ref()
                .ok_or_else(|| io::Error::other("missing artifact"))?;
            verify(&prepared.path, artifact, &cancel)
                .map_err(|()| io::Error::other("update package changed"))?;
            retire_previous_transaction(&installed)?;
            let staged = publisher
                .stage_verified_app(&prepared.path, &installed, &candidate.version, &cancel)
                .map_err(|()| io::Error::other("could not verify and stage the candidate"))?;
            Ok(Installation {
                updates: self.clone(),
                release: id,
                staged,
                installed,
                socket,
                version: candidate.version.clone(),
                expires_at: candidate.expires_at,
            })
        })();
        let mut admission = self.0.admission.lock().unwrap();
        admission.transfer = None;
        admission.prepared = Some(prepared);
        self.0
            .snapshot
            .send_modify(|s| s.status = Status::Ready(candidate));
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "installation cancelled",
            ))
        } else {
            result
        }
    }
}

fn retire_previous_transaction(installed: &Path) -> io::Result<()> {
    let workspace = installed.with_file_name(WORKSPACE);
    if !workspace.try_exists()? {
        return Ok(());
    }
    octarium_paths::private::ensure_private_directory(&workspace)?;
    let _lock = octarium_paths::private::DeploymentLock::acquire(&workspace.join("swap.lock"))?;
    let journal = workspace.join(JOURNAL);
    let Some(record) = Journal::read(&journal)? else {
        return Ok(());
    };
    let (current, other) = if record.accepted {
        (record.candidate, record.old)
    } else {
        (record.old, record.candidate)
    };
    if identity(installed)? != current {
        return Err(io::Error::other("an interrupted update requires recovery"));
    }
    let pending = workspace.join(BUNDLE);
    let archived = workspace.join(format!("retained-{}-{}.app", other.device, other.inode));
    match identity(&pending) {
        Ok(found) if found == other && !archived.try_exists()? => fs::rename(pending, &archived)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound && identity(&archived)? == other => {}
        _ => return Err(io::Error::other("the retained bundle changed")),
    }
    fs::File::open(&workspace)?.sync_all()?;
    fs::remove_file(journal)?;
    fs::File::open(workspace)?.sync_all()
}

pub(super) fn recover_on_startup(executable: &Path, user_root: &Path) -> io::Result<()> {
    let installed = installed_bundle()?;
    let parent = installed
        .parent()
        .ok_or_else(|| io::Error::other("missing installation directory"))?;
    let workspace = parent.join(WORKSPACE);
    let desktop = StoppedDesktop::reserve(user_root)?;
    let swap = Swap::open(parent, &desktop)?;
    let record = Journal::read(&workspace.join(JOURNAL))?
        .ok_or_else(|| io::Error::other("missing recovery journal"))?;
    if record.accepted
        || identity(&installed)? != record.candidate
        || identity(&workspace.join(BUNDLE))? != record.old
    {
        return Err(io::Error::other("cannot identify the predecessor"));
    }
    let publisher =
        install_publisher(&installed).ok_or_else(|| io::Error::other("missing publisher"))?;
    let cancel = AtomicBool::new(false);
    for bundle in [&installed, &workspace.join(BUNDLE)] {
        publisher
            .verify_identity(bundle, &cancel)
            .map_err(|()| io::Error::other("recovery bundle signature failed"))?;
    }
    swap.recover()?;
    drop(swap);
    drop(desktop);
    Err(Command::new(executable)
        .args(std::env::args_os().skip(1))
        .exec())
}

impl Installation {
    pub(crate) fn exec_after_save(self) -> io::Result<()> {
        if self.expires_at <= chrono::Utc::now() {
            return Err(io::Error::other("update expired before installation"));
        }
        let (fresh, _) = self
            .updates
            .fetch()
            .map_err(|_| io::Error::other("could not refresh the signed update after saving"))?;
        if !fresh.is_some_and(|candidate| candidate.id == self.release) {
            return Err(io::Error::other("update changed before handoff"));
        }
        let parent = self.installed.parent().expect("installed app has a parent");
        let directory = tempfile::Builder::new()
            .prefix("installer-")
            .tempdir_in(parent.join(WORKSPACE))?;
        let helper = directory.path().join("octarium");
        fs::copy(self.installed.join(EXECUTABLE), &helper)?;
        let handoff = self.staged.publish(&AtomicBool::new(false))?;
        let directory = directory.keep();
        let result = handoff.after_shutdown(
            true,
            Command::new(helper)
                .arg(HELPER)
                .arg(&self.socket)
                .arg(self.version.to_string()),
        );
        let _ = fs::remove_dir_all(directory);
        result
    }
}

pub(crate) fn run_helper() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    if mode != HELPER && mode != PROBE {
        return None;
    }
    let result = match (args.next(), args.next(), args.next()) {
        (Some(socket), Some(version), None) if mode == HELPER => version
            .to_str()
            .and_then(|value| semver::Version::parse(value).ok())
            .ok_or_else(|| io::Error::other("invalid candidate version"))
            .and_then(|version| restart(Path::new(&socket), &version)),
        (Some(socket), None, None) if mode == PROBE => probe_daemon(Path::new(&socket)),
        _ => Err(io::Error::other("invalid installer arguments")),
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Octarium installer: {error}");
            ExitCode::FAILURE
        }
    })
}

fn restart(socket: &Path, version: &semver::Version) -> io::Result<()> {
    let helper = std::env::current_exe()?.canonicalize()?;
    let workspace = helper
        .ancestors()
        .nth(2)
        .filter(|dir| dir.ends_with(WORKSPACE))
        .ok_or_else(|| io::Error::other("installer must run from the update workspace"))?;
    let parent = workspace
        .parent()
        .ok_or_else(|| io::Error::other("missing installation directory"))?;
    let user = octarium_paths::UserPaths::discover();
    let desktop = StoppedDesktop::reserve(user.root())?;
    let permit = SwapPermit::receive(io::stdin().lock(), &desktop)?;
    let swap = Swap::open(parent, &desktop)?;
    let installed = parent.join(BUNDLE);
    let executable = installed.join(EXECUTABLE);
    let publisher =
        install_publisher(&installed).ok_or_else(|| io::Error::other("missing publisher"))?;
    let result = (|| {
        let previous = probe(&executable, socket)?;
        publisher
            .verify_app(&workspace.join(BUNDLE), version, &AtomicBool::new(false))
            .map_err(|()| io::Error::other("staged candidate signature failed"))?;
        swap.begin(&permit)?;
        swap.exchange_and_check(|| {
            if probe(&executable, socket)? != previous {
                return Err(io::Error::other("the candidate reached a different daemon"));
            }
            Ok(())
        })
    })();
    let accepted = result.is_ok();
    if let Err(error) = result {
        super::startup::check_installed_bundle(&executable)?;
        eprintln!("Octarium installer restored the previous release after {error}");
    }
    // On success, exec closes both advisory locks before the new host starts.
    // On failure, they still fence the installed path and presentation state.
    let relaunch = || {
        Command::new(&executable)
            .arg("--socket")
            .arg(socket)
            .stdin(Stdio::null())
            .exec()
    };
    let error = relaunch();
    if accepted {
        swap.recover_failed_exec()?;
        eprintln!("Octarium installer restored the previous release after {error}");
        return Err(relaunch());
    }
    Err(error)
}

fn probe_daemon(socket: &Path) -> io::Result<()> {
    let control = crate::ipc::ClientControl::connect_socket(
        socket,
        "Octarium update check",
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(io::Error::other)?;
    let id = control.daemon_service_id().map_err(io::Error::other)?;
    println!("{id:?}");
    Ok(())
}

fn probe(executable: &Path, socket: &Path) -> io::Result<Vec<u8>> {
    let mut child = Command::new(executable)
        .arg(PROBE)
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "daemon handshake timed out")
                }));
            }
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(io::Error::other(
            "client could not connect to the running daemon",
        ));
    }
    Ok(output.stdout)
}
