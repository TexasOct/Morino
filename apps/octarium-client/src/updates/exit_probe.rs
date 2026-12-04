//! Native preview handoff for exchanging and restarting disposable bundles.
use std::{
    fs, io,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use super::{
    handoff::{Handoff, SwapPermit},
    journal::{BUNDLE, WORKSPACE},
    startup::StoppedDesktop,
    swap::Swap,
};

const PREFIX: &str = "ota-exit-preview-";
const ARG: &str = "--ota-preview-exchange";
const CHECK: &str = "--ota-preview-check-daemon";
const CLIENT: &str = "Contents/MacOS/octarium";
const SERVICES: [&str; 2] = ["octarium-daemon", "octarium-supervisor"];
const MARKER: &str = "octarium-preview-bundle";

/// Replace the stopped client process with the helper entry. The private
/// fixture remains available to inspect under the explicit client data root.
pub(crate) fn exec_after_save(socket: &Path) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let directory = tempfile::Builder::new()
        .prefix(PREFIX)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&client_root()?)?;
    let parent = directory.path();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(parent.join(WORKSPACE))?;
    for (bundle, version) in [
        (parent.join(BUNDLE), b"old"),
        (parent.join(WORKSPACE).join(BUNDLE), b"new"),
    ] {
        let bin = bundle.join("Contents/MacOS");
        fs::create_dir_all(&bin)?;
        fs::copy(&executable, bundle.join(CLIENT))?;
        fs::write(bundle.join(MARKER), version)?;
        for name in SERVICES {
            let executable = bin.join(name);
            fs::write(&executable, name)?;
            fs::set_permissions(executable, fs::Permissions::from_mode(0o700))?;
        }
    }
    Handoff::prepare(parent)?.after_shutdown(
        true,
        Command::new(executable).arg(ARG).arg(parent).arg(socket),
    )
}

pub(crate) fn run_helper() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    let result = if mode == ARG {
        match (args.next(), args.next(), args.next()) {
            (Some(path), Some(socket), None) => {
                restart(&PathBuf::from(path), &PathBuf::from(socket))
            }
            _ => Err(io::Error::other("invalid OTA preview helper arguments")),
        }
    } else if mode == CHECK {
        match (args.next(), args.next()) {
            (Some(socket), None) => check_daemon(Path::new(&socket)),
            _ => Err(io::Error::other(
                "invalid OTA preview daemon check arguments",
            )),
        }
    } else {
        return None;
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("OTA preview helper: {error}");
            ExitCode::FAILURE
        }
    })
}

fn client_root() -> io::Result<PathBuf> {
    let root = std::env::var_os("OCTARIUM_CLIENT_DATA_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("an explicit client data root is required"))?;
    root.canonicalize()
}

pub(super) fn preview_lock_root() -> io::Result<Option<PathBuf>> {
    if std::env::var_os("OCTARIUM_OTA_PREVIEW_EXIT").is_some_and(|value| value == "1") {
        return client_root().map(Some);
    }
    // A relaunched preview keeps the same fence as the helper. A normal dev
    // build never reaches this branch unless it is inside a preview fixture.
    let executable = std::env::current_exe()?.canonicalize()?;
    let Some(parent) = executable.ancestors().nth(4) else {
        return Ok(None);
    };
    if executable.ends_with(Path::new(BUNDLE).join(CLIENT)) && is_fixture_parent(parent) {
        return checked_fixture_root(parent).map(Some);
    }
    Ok(None)
}

fn is_fixture_parent(parent: &Path) -> bool {
    parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(PREFIX))
}

fn checked_fixture_root(parent: &Path) -> io::Result<PathBuf> {
    let root = client_root()?;
    if !is_fixture_parent(parent) || parent.parent() != Some(root.as_path()) {
        return Err(io::Error::other("not an OTA exit preview directory"));
    }
    Ok(root)
}

/// A launch after the helper was interrupted may find the unaccepted bundle at
/// the installed path. Restore the predecessor before either client opens state.
pub(super) fn recover_on_startup(executable: &Path, root: &Path) -> io::Result<()> {
    let parent = executable
        .ancestors()
        .nth(4)
        .filter(|_| executable.ends_with(Path::new(BUNDLE).join(CLIENT)))
        .ok_or_else(|| io::Error::other("not an installed preview executable"))?;
    if checked_fixture_root(parent)? != root {
        return Err(io::Error::other("preview recovery root changed"));
    }
    let desktop = StoppedDesktop::reserve(root)?;
    let swap = Swap::open(parent, &desktop)?;
    check_fixture(&parent.join(BUNDLE), b"new")?;
    check_fixture(&parent.join(WORKSPACE).join(BUNDLE), b"old")?;
    swap.recover()?;
    check_fixture(&parent.join(BUNDLE), b"old")?;
    eprintln!("OTA preview helper: restored the predecessor after an interrupted update");
    drop(swap);
    drop(desktop);
    Err(Command::new(executable)
        .args(std::env::args_os().skip(1))
        .env_remove("OCTARIUM_OTA_PREVIEW_EXIT")
        .exec())
}

fn restart(parent: &Path, socket: &Path) -> io::Result<()> {
    let root = checked_fixture_root(parent)?;
    let metadata = parent.symlink_metadata()?;
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid takes no arguments.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::other(
            "OTA exit preview directory must be private",
        ));
    }
    let desktop = StoppedDesktop::reserve(&root)?;
    let permit = SwapPermit::receive(io::stdin().lock(), &desktop)?;
    check_fixture(&parent.join(BUNDLE), b"old")?;
    check_fixture(&parent.join(WORKSPACE).join(BUNDLE), b"new")?;
    let swap = Swap::open(parent, &desktop)?;
    let installed = parent.join(BUNDLE);
    let executable = installed.join(CLIENT);
    let result = probe(&executable, socket).and_then(|expected_daemon| {
        swap.begin(&permit)?;
        swap.exchange_and_check(|| {
            check_fixture(&installed, b"new")?;
            if probe(&executable, socket)? != expected_daemon {
                return Err(io::Error::other("candidate reached a different daemon"));
            }
            Ok(())
        })
    });
    if let Err(error) = result {
        check_fixture(&installed, b"old")?;
        eprintln!("OTA preview helper: recovered the predecessor after {error}");
    } else {
        eprintln!("OTA preview helper: verified the candidate against the original daemon");
    }
    // The relaunched client takes the shared lock before it opens client state.
    drop(swap);
    drop(desktop);
    Err(Command::new(executable)
        .arg("--socket")
        .arg(socket)
        .env_remove("OCTARIUM_OTA_PREVIEW_EXIT")
        .stdin(Stdio::null())
        .exec())
}

fn check_daemon(socket: &Path) -> io::Result<()> {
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
        .arg(CHECK)
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "candidate daemon check timed out")
                }));
            }
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(io::Error::other(
            "client could not reach the existing daemon",
        ));
    }
    Ok(output.stdout)
}

fn check_fixture(bundle: &Path, version: &[u8]) -> io::Result<()> {
    for (dir, count) in [
        (bundle.to_path_buf(), 2),
        (bundle.join("Contents"), 1),
        (bundle.join("Contents/MacOS"), 3),
    ] {
        if !dir.symlink_metadata()?.is_dir() || fs::read_dir(dir)?.count() != count {
            return Err(io::Error::other("unexpected preview bundle layout"));
        }
    }
    let executable = bundle.join(CLIENT).symlink_metadata()?;
    if !executable.is_file() || executable.permissions().mode() & 0o100 == 0 {
        return Err(io::Error::other("invalid preview client executable"));
    }
    check_file(&bundle.join(MARKER), version)?;
    for name in SERVICES {
        check_file(&bundle.join("Contents/MacOS").join(name), name.as_bytes())?;
    }
    Ok(())
}

fn check_file(path: &Path, expected: &[u8]) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() != expected.len() as u64 || fs::read(path)? != expected
    {
        return Err(io::Error::other("unexpected preview bundle content"));
    }
    Ok(())
}
