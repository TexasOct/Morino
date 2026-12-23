//! Resolve managed checkouts on the host that owns the Git repository.
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use octarium_api::git::{GitMutation, GitWorktreeCheckout};
use octarium_git::GitController;

use super::{super::state::DaemonState, WireBackendError};

pub(in crate::backend) fn resolve(
    daemon: &DaemonState,
    controller: &GitController,
    mutation: GitMutation,
) -> Result<(GitMutation, Option<PathBuf>), WireBackendError> {
    let GitMutation::AddManagedWorktree { base } = mutation else {
        return Ok((mutation, None));
    };
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(WireBackendError::invalid("A full base commit is required"));
    }
    let path = allocate(&daemon.data_root(), &controller.repository().worktree_root)
        .map_err(|error| WireBackendError::invalid(format!("Cannot allocate worktree: {error}")))?;
    let name = path
        .file_name()
        .expect("generated worktree name")
        .to_string_lossy();
    Ok((
        GitMutation::AddWorktree {
            path: path.clone(),
            checkout: GitWorktreeCheckout::NewBranch {
                name: format!("octarium/{name}"),
                start_point: Some(base),
            },
        },
        Some(path),
    ))
}

fn allocate(data: &Path, source: &Path) -> io::Result<PathBuf> {
    let data = fs::canonicalize(data)?;
    if data.starts_with(fs::canonicalize(source)?) {
        return Err(io::Error::other(
            "the daemon data directory is inside the source checkout",
        ));
    }
    let directory = data.join("worktrees");
    // The directory may exist from an older release or a manual setup with
    // broader permissions. Validate its authority and tighten it to owner-only
    // instead of making every managed worktree allocation fail.
    octarium_paths::private::ensure_private_directory(&directory)?;
    let metadata = fs::symlink_metadata(&directory)?;
    // SAFETY: geteuid reads the process identity and accepts no arguments.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "worktrees directory is not private",
        ));
    }
    for _ in 0..16 {
        let mut random = [0; 4];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let name = random
            .map(|byte| WORDS[usize::from(byte) % WORDS.len()])
            .join("-");
        let path = directory.join(name);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(path),
            Ok(_) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "no unused worktree name found",
    ))
}

const WORDS: [&str; 32] = [
    "acorn", "alder", "amber", "aspen", "aster", "azure", "birch", "brook", "cedar", "clover",
    "cobalt", "comet", "fern", "finch", "flint", "frost", "harbor", "hazel", "iris", "jade",
    "lake", "larch", "lilac", "maple", "marsh", "moss", "oak", "pebble", "reed", "sage", "spruce",
    "willow",
];

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn allocates_in_an_existing_broad_worktrees_directory_after_tightening_it() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let source = temp.path().join("source");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&source).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let directory = data.join("worktrees");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();

        let path = allocate(&data, &source).unwrap();

        assert_eq!(
            path.parent(),
            Some(fs::canonicalize(&directory).unwrap().as_path())
        );
        let mode = fs::metadata(&directory).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn refuses_a_symlinked_worktrees_directory() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let source = temp.path().join("source");
        let elsewhere = temp.path().join("elsewhere");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&source).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, data.join("worktrees")).unwrap();

        assert!(allocate(&data, &source).is_err());
    }
}
