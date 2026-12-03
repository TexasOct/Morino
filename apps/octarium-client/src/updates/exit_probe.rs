//! Native preview handoff. Exchange disposable bundles and restore the original.
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use super::{
    handoff::{Handoff, SwapPermit},
    journal::{BUNDLE, WORKSPACE},
    startup::StoppedDesktop,
    swap::Swap,
};

const PREFIX: &str = "ota-exit-preview-";
const ARG: &str = "--ota-preview-exchange";
const SERVICES: [&str; 2] = ["octarium-daemon", "octarium-supervisor"];
const MARKER: &str = "octarium-preview-bundle";

/// Replace the stopped client process with the helper entry. The private
/// fixture remains available to inspect under the explicit client data root.
pub(crate) fn exec_after_save() -> io::Result<()> {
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
        fs::write(bundle.join(MARKER), version)?;
        for name in SERVICES {
            let executable = bin.join(name);
            fs::write(&executable, name)?;
            fs::set_permissions(executable, fs::Permissions::from_mode(0o700))?;
        }
    }
    Handoff::prepare(parent)?.after_shutdown(
        true,
        Command::new(std::env::current_exe()?).arg(ARG).arg(parent),
    )
}

pub(crate) fn run_helper() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != ARG) {
        return None;
    }
    let result = match (args.next(), args.next()) {
        (Some(path), None) => exchange(&PathBuf::from(path)),
        _ => Err(io::Error::other("invalid OTA preview helper arguments")),
    };
    Some(match result {
        Ok(()) => {
            eprintln!("OTA preview helper: exchanged bundles and restored the original");
            ExitCode::SUCCESS
        }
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

fn exchange(parent: &Path) -> io::Result<()> {
    let valid_name = parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(PREFIX));
    if !valid_name || parent.parent() != Some(client_root()?.as_path()) {
        return Err(io::Error::other("not an OTA exit preview directory"));
    }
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
    let user = octarium_paths::UserPaths::discover();
    let desktop = StoppedDesktop::reserve(user.root())?;
    let permit = SwapPermit::receive(io::stdin().lock(), &desktop)?;
    check_fixture(&parent.join(BUNDLE), b"old")?;
    check_fixture(&parent.join(WORKSPACE).join(BUNDLE), b"new")?;
    let swap = Swap::open(parent, &desktop)?;
    swap.begin(&permit)?;
    let result = swap
        .exchange()
        .and_then(|()| check_fixture(&parent.join(BUNDLE), b"new"));
    swap.recover()?;
    result?;
    check_fixture(&parent.join(BUNDLE), b"old")
}

fn check_fixture(bundle: &Path, version: &[u8]) -> io::Result<()> {
    for (dir, count) in [
        (bundle.to_path_buf(), 2),
        (bundle.join("Contents"), 1),
        (bundle.join("Contents/MacOS"), 2),
    ] {
        if !dir.symlink_metadata()?.is_dir() || fs::read_dir(dir)?.count() != count {
            return Err(io::Error::other("unexpected preview bundle layout"));
        }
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
