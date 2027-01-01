//! Resolve managed checkouts on the host that owns the Git repository.
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use morino_api::git::{GitMutation, GitWorktreeCheckout};
use morino_git::GitController;

use super::{super::state::DaemonState, WireBackendError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ManagedWorktreeSpec {
    /// Existing UI flow: full 40/64-char base commit OID, auto `morino/<words>` branch.
    AutoBranch { base_oid: String },
    /// Checkout an existing local branch in a newly allocated managed worktree directory.
    ExistingBranch { branch: String },
    /// Create a new branch (named `branch`, or `morino/<words>` when `None`) from `start_point`
    /// (branch/commit/HEAD) in a newly allocated managed worktree directory.
    NewBranch {
        branch: Option<String>,
        start_point: Option<String>,
    },
}

pub(in crate::backend) fn resolve_spec(
    daemon: &DaemonState,
    controller: &GitController,
    spec: ManagedWorktreeSpec,
) -> Result<(GitMutation, PathBuf, String), WireBackendError> {
    resolve_spec_at(
        daemon.worktrees_root(),
        &controller.repository().worktree_root,
        spec,
    )
}

fn resolve_spec_at(
    worktrees_root: &Path,
    source_root: &Path,
    spec: ManagedWorktreeSpec,
) -> Result<(GitMutation, PathBuf, String), WireBackendError> {
    let checkout_kind = match spec {
        ManagedWorktreeSpec::AutoBranch { base_oid } => {
            if !matches!(base_oid.len(), 40 | 64)
                || !base_oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(WireBackendError::invalid("A full base commit is required"));
            }
            (None, Some(base_oid), false)
        }
        ManagedWorktreeSpec::ExistingBranch { branch } => {
            let trimmed = branch.trim().to_owned();
            if trimmed.is_empty() {
                return Err(WireBackendError::invalid("Branch name cannot be empty"));
            }
            (Some(trimmed), None, true)
        }
        ManagedWorktreeSpec::NewBranch {
            branch,
            start_point,
        } => {
            let explicit_branch = branch
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            let start_point = start_point
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            (explicit_branch, start_point, false)
        }
    };
    let path = allocate(worktrees_root, source_root)
        .map_err(|error| WireBackendError::invalid(format!("Cannot allocate worktree: {error}")))?;
    let name = path
        .file_name()
        .expect("generated worktree name")
        .to_string_lossy();
    let (explicit_branch, start_point, existing) = checkout_kind;
    let branch_name = explicit_branch.unwrap_or_else(|| format!("morino/{name}"));
    let checkout = if existing {
        GitWorktreeCheckout::ExistingBranch {
            name: branch_name.clone(),
        }
    } else {
        GitWorktreeCheckout::NewBranch {
            name: branch_name.clone(),
            start_point,
        }
    };
    Ok((
        GitMutation::AddWorktree {
            path: path.clone(),
            checkout,
        },
        path,
        branch_name,
    ))
}

pub(in crate::backend) fn resolve(
    daemon: &DaemonState,
    controller: &GitController,
    mutation: GitMutation,
) -> Result<(GitMutation, Option<PathBuf>), WireBackendError> {
    let GitMutation::AddManagedWorktree { base } = mutation else {
        return Ok((mutation, None));
    };
    let (mutation, path, _) = resolve_spec(
        daemon,
        controller,
        ManagedWorktreeSpec::AutoBranch { base_oid: base },
    )?;
    Ok((mutation, Some(path)))
}

fn allocate(worktrees: &Path, source: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(worktrees) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "worktrees directory must not be a symlink",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            morino_paths::private::ensure_private_directory(worktrees)?;
        }
        Err(error) => return Err(error),
    }
    let directory = fs::canonicalize(worktrees)?;
    if directory.starts_with(fs::canonicalize(source)?) {
        return Err(io::Error::other(
            "the managed worktree directory is inside the source checkout",
        ));
    }
    // The directory may exist from an older release or a manual setup with
    // broader permissions. Validate its authority and tighten it to owner-only
    // instead of making every managed worktree allocation fail.
    morino_paths::private::ensure_private_directory(&directory)?;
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

        let directory = data.join("worktrees");
        let path = allocate(&directory, &source).unwrap();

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

        assert!(allocate(&data.join("worktrees"), &source).is_err());
    }

    #[test]
    fn resolve_spec_supports_explicit_auto_and_existing_branches() {
        let temp = tempfile::tempdir().unwrap();
        let worktrees = temp.path().join("data").join("worktrees");
        let source = temp.path().join("source");
        fs::create_dir_all(worktrees.parent().unwrap()).unwrap();
        fs::create_dir(&source).unwrap();
        fs::set_permissions(
            worktrees.parent().unwrap(),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();

        let (mutation, path, branch) = resolve_spec_at(
            &worktrees,
            &source,
            ManagedWorktreeSpec::NewBranch {
                branch: Some("  feat/agent-test  ".into()),
                start_point: Some("main".into()),
            },
        )
        .unwrap();
        assert_eq!(branch, "feat/agent-test");
        assert_eq!(
            mutation,
            GitMutation::AddWorktree {
                path,
                checkout: GitWorktreeCheckout::NewBranch {
                    name: "feat/agent-test".into(),
                    start_point: Some("main".into()),
                },
            }
        );

        let (mutation, path, branch) = resolve_spec_at(
            &worktrees,
            &source,
            ManagedWorktreeSpec::NewBranch {
                branch: None,
                start_point: Some("   ".into()),
            },
        )
        .unwrap();
        let expected_name = format!("morino/{}", path.file_name().unwrap().to_string_lossy());
        assert_eq!(branch, expected_name);
        assert_eq!(
            mutation,
            GitMutation::AddWorktree {
                path,
                checkout: GitWorktreeCheckout::NewBranch {
                    name: expected_name,
                    start_point: None,
                },
            }
        );

        let (mutation, path, branch) = resolve_spec_at(
            &worktrees,
            &source,
            ManagedWorktreeSpec::ExistingBranch {
                branch: "existing".into(),
            },
        )
        .unwrap();
        assert_eq!(branch, "existing");
        assert_eq!(
            mutation,
            GitMutation::AddWorktree {
                path,
                checkout: GitWorktreeCheckout::ExistingBranch {
                    name: "existing".into(),
                },
            }
        );

        assert!(
            resolve_spec_at(
                &worktrees,
                &source,
                ManagedWorktreeSpec::ExistingBranch {
                    branch: "   ".into(),
                },
            )
            .is_err()
        );
        assert!(
            resolve_spec_at(
                &worktrees,
                &source,
                ManagedWorktreeSpec::AutoBranch {
                    base_oid: "short".into(),
                },
            )
            .is_err()
        );
    }
}
