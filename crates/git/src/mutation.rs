use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::{OsStr, OsString},
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use octarium_api::{
    error::{BackendError, ErrorCode},
    git::{GitChange, GitMutation, GitPath, GitWorktree, GitWorktreeCheckout},
};

use super::{
    GitController,
    process::{self, Operation},
    read_status,
};

impl GitController {
    pub(super) fn apply_mutation(
        &self,
        op: &Operation<'_>,
        mutation: GitMutation,
    ) -> Result<(), BackendError> {
        let root = &self.repository.worktree_root;
        match mutation {
            GitMutation::Stage { paths } | GitMutation::Unstage { paths } if paths.is_empty() => {
                return Err(process::invalid(
                    "select at least one explicit changed file",
                ));
            }
            GitMutation::Stage { paths } => {
                let input = self.selected_paths(op, paths, true)?;
                op.run(
                    root,
                    &process::arguments(&[
                        "add",
                        "-A",
                        "--pathspec-from-file=-",
                        "--pathspec-file-nul",
                    ]),
                    &input,
                )?
                .success()?;
            }
            GitMutation::Unstage { paths } => {
                let input = self.selected_paths(op, paths, false)?;
                let head = read_status(op, &self.repository)?.head;
                let args = if head.oid.is_some() {
                    process::arguments(&[
                        "restore",
                        "--staged",
                        "--pathspec-from-file=-",
                        "--pathspec-file-nul",
                    ])
                } else {
                    // HEAD does not exist yet: remove only these exact index
                    // entries. Never delete their working-tree files.
                    process::arguments(&["update-index", "--force-remove", "-z", "--stdin"])
                };
                op.run(root, &args, &input)?.success()?;
            }
            GitMutation::Commit { message } => {
                let message = commit_message(op, &message)?;
                // An empty index is a caller error, not a Git refusal to
                // translate: refuse before Git writes a commit object.
                let staged = op.read(
                    &self.repository.worktree_root,
                    &["diff", "--cached", "--name-only", "-z", "--no-renames"],
                )?;
                if staged.is_empty() {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "no staged changes to commit",
                    ));
                }
                // Hooks are already disabled for every command; --no-verify
                // states that intent. Signing is never required from a host.
                op.run(
                    root,
                    &process::arguments(&[
                        "commit",
                        "--quiet",
                        "--no-verify",
                        "--no-gpg-sign",
                        "--cleanup=whitespace",
                        "-F",
                        "-",
                    ]),
                    message.as_bytes(),
                )?
                .success()?;
            }
            GitMutation::AddRemote { name, url } => {
                super::validate_remote(&name, &url, op.options.output_limit)?;
                // `remote add` refuses a name that already exists; never fall
                // back to `set-url`, which would silently rewrite a destination.
                op.run(
                    root,
                    &process::arguments(&["remote", "add", "--", &name, &url]),
                    &[],
                )?
                .success()?;
            }
            GitMutation::SetIdentity { identity } => {
                super::write_identity(op, root, &identity)?;
            }
            GitMutation::CreateBranch { name, start_point } => {
                validate_branch(op, root, &name)?;
                let start = resolve_commit(op, root, start_point.as_deref())?;
                let mut args = process::arguments(&["branch", "--", &name]);
                args.push(start.into());
                op.run(root, &args, &[])?.success()?;
            }
            GitMutation::SwitchBranch { name } => {
                validate_branch(op, root, &name)?;
                // --no-guess avoids creating a tracking branch from a remote.
                op.run(
                    root,
                    &process::arguments(&["switch", "--no-guess", "--", &name]),
                    &[],
                )?
                .success()?;
            }
            GitMutation::AddManagedWorktree { .. } => {
                return Err(BackendError::new(
                    ErrorCode::Unsupported,
                    "managed worktrees must be resolved by the daemon",
                ));
            }
            GitMutation::AddWorktree { path, checkout } => {
                let path = destination(&path)?;
                let mut args = process::arguments(&["worktree", "add"]);
                let commit = match checkout {
                    GitWorktreeCheckout::ExistingBranch { name } => {
                        validate_branch(op, root, &name)?;
                        // Require a local ref, rather than worktree add's DWIM.
                        resolve_commit(op, root, Some(&format!("refs/heads/{name}")))?;
                        name
                    }
                    GitWorktreeCheckout::NewBranch { name, start_point } => {
                        validate_branch(op, root, &name)?;
                        args.extend([OsString::from("-b"), OsString::from(name)]);
                        resolve_commit(op, root, start_point.as_deref())?
                    }
                    GitWorktreeCheckout::Detached { start_point } => {
                        args.push("--detach".into());
                        resolve_commit(op, root, start_point.as_deref())?
                    }
                };
                args.extend([OsString::from("--"), path.into_os_string(), commit.into()]);
                op.run(root, &args, &[])?.success()?;
            }
            GitMutation::MoveWorktree {
                path,
                destination: target,
            } => {
                let tree = self.mutable_worktree(op, &path, true)?;
                let target = destination(&target)?;
                let mut args = process::arguments(&["worktree", "move", "--"]);
                args.extend([tree.path.into_os_string(), target.into_os_string()]);
                op.run(root, &args, &[])?.success()?;
            }
            GitMutation::RemoveWorktree { path } => {
                let tree = self.mutable_worktree(op, &path, true)?;
                let mut args = process::arguments(&["worktree", "remove", "--"]);
                args.push(tree.path.into_os_string());
                op.run(root, &args, &[])?.success()?;
            }
            GitMutation::LockWorktree { path, reason } => {
                let tree = self.mutable_worktree(op, &path, false)?;
                let mut args = process::arguments(&["worktree", "lock"]);
                if let Some(reason) = reason {
                    if reason.contains('\0') {
                        return Err(process::invalid("worktree reason contains NUL"));
                    }
                    args.extend([OsString::from("--reason"), reason.into()]);
                }
                args.extend([OsString::from("--"), tree.path.into_os_string()]);
                op.run(root, &args, &[])?.success()?;
            }
            GitMutation::UnlockWorktree { path } => {
                let tree = self.mutable_worktree(op, &path, false)?;
                let mut args = process::arguments(&["worktree", "unlock", "--"]);
                args.push(tree.path.into_os_string());
                op.run(root, &args, &[])?.success()?;
            }
        }
        Ok(())
    }

    fn mutable_worktree(
        &self,
        op: &Operation<'_>,
        path: &Path,
        relocating: bool,
    ) -> Result<GitWorktree, BackendError> {
        let tree = self.listed_worktree(op, path)?;
        if tree.main || tree.bare {
            return Err(BackendError::new(
                ErrorCode::Denied,
                "main/bare worktree cannot be managed as a linked worktree",
            ));
        }
        if relocating {
            let canonical = std::fs::canonicalize(&tree.path).unwrap_or_else(|_| tree.path.clone());
            if self.repository.workspace_root.starts_with(&canonical) {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "cannot move/remove this controller's bound workspace; retire it first",
                ));
            }
            if tree.locked.is_some() {
                return Err(BackendError::new(
                    ErrorCode::Denied,
                    "worktree is locked; explicitly unlock it first",
                ));
            }
        }
        Ok(tree)
    }

    fn selected_paths(
        &self,
        op: &Operation<'_>,
        paths: Vec<GitPath>,
        staging: bool,
    ) -> Result<Vec<u8>, BackendError> {
        let status = read_status(op, &self.repository)?;
        let indexed = if staging {
            op.read(
                &self.repository.worktree_root,
                &["ls-files", "--cached", "-z"],
            )?
            .split(|byte| *byte == 0)
            .map(Vec::from)
            .collect::<HashSet<_>>()
        } else {
            HashSet::new()
        };
        let exact: HashMap<_, _> = status
            .paths
            .iter()
            .map(|entry| (&entry.path, entry))
            .collect();
        let originals: HashMap<_, _> = status
            .paths
            .iter()
            .filter_map(|entry| entry.original_path.as_ref().map(|path| (path, entry)))
            .collect();
        let names: BTreeSet<_> = status
            .paths
            .iter()
            .map(|entry| entry.path.as_bytes())
            .collect();
        let mut selected = HashSet::new();
        let mut input = Vec::new();
        for requested in paths {
            op.check()?;
            let entry = exact
                .get(&requested)
                .or_else(|| originals.get(&requested))
                .copied()
                .ok_or_else(|| {
                    process::invalid(
                        "selected file is not a current changed path in this workspace",
                    )
                })?;
            for path in std::iter::once(&entry.path).chain(entry.original_path.iter()) {
                self.validate_selected_path(path)?;
                let native = process::native_path(path.as_bytes())?;
                if std::fs::symlink_metadata(self.repository.worktree_root.join(&native))
                    .is_ok_and(|metadata| metadata.is_dir())
                {
                    // Literal pathspecs still match whole directory prefixes.
                    // Gitlink changes need a dedicated submodule operation;
                    // do not recurse or stage unselected replacement children.
                    return Err(BackendError::new(
                        ErrorCode::Unsupported,
                        "directory/submodule selection requires explicit child-file operations",
                    ));
                }
                let mut prefix = path.as_bytes().to_vec();
                prefix.push(b'/');
                if names
                    .range(prefix.as_slice()..)
                    .next()
                    .is_some_and(|name| name.starts_with(&prefix))
                {
                    return Err(BackendError::new(
                        ErrorCode::Unsupported,
                        "selected path would include other changed paths",
                    ));
                }
                // A copy does not authorize changes to its source. A staged
                // rename has already removed the source from the index; add
                // must not receive that now-unmatched pathspec. Restore still
                // needs both sides to unstage the rename as a pair.
                let original = entry.original_path.as_ref() == Some(path);
                if original
                    && (entry.index == GitChange::Copied
                        || entry.worktree == GitChange::Copied
                        || (staging && !indexed.contains(path.as_bytes())))
                {
                    continue;
                }
                if selected.insert(path.clone()) {
                    if input
                        .len()
                        .saturating_add(path.as_bytes().len())
                        .saturating_add(1)
                        > op.options.output_limit
                    {
                        return Err(BackendError::new(
                            ErrorCode::Oversized,
                            "selected Git paths exceed configured input limit",
                        ));
                    }
                    input.extend_from_slice(path.as_bytes());
                    input.push(0);
                }
            }
        }
        op.check()?;
        Ok(input)
    }

    fn validate_selected_path(&self, path: &GitPath) -> Result<(), BackendError> {
        let relative = process::native_path(path.as_bytes())?;
        if relative.components().any(|part| match part {
            Component::Normal(value) => value.eq_ignore_ascii_case(OsStr::new(".git")),
            _ => true,
        }) {
            return Err(process::invalid(
                "Git administration paths are not editable",
            ));
        }
        let absolute = self.repository.worktree_root.join(relative);
        if !absolute.starts_with(&self.repository.workspace_root) {
            return Err(BackendError::new(
                ErrorCode::Denied,
                "rename crosses workspace boundary",
            ));
        }
        // A symlink leaf is a legitimate Git entry; symlinked parents must not
        // allow a selected path to escape the workspace. Deleted parents may
        // be absent, so validate the nearest existing ancestor.
        let mut parent = absolute.parent();
        while let Some(path) = parent {
            match std::fs::canonicalize(path) {
                Ok(path) if path.starts_with(&self.repository.workspace_root) => return Ok(()),
                Ok(_) => {
                    return Err(BackendError::new(
                        ErrorCode::Denied,
                        "Git path escapes workspace through a symlink",
                    ));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => parent = path.parent(),
                Err(error) => return Err(BackendError::new(ErrorCode::Denied, error.to_string())),
            }
        }
        Err(process::invalid("Git path has no valid parent"))
    }
}

fn destination(path: &Path) -> Result<PathBuf, BackendError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(process::invalid(
            "worktree destination must be a normalized absolute path",
        ));
    }
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(BackendError::new(
            ErrorCode::Conflict,
            "worktree destination already exists",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| process::invalid("worktree destination has no parent"))?;
    let parent = super::canonical_directory(parent)?;
    Ok(parent.join(
        path.file_name()
            .ok_or_else(|| process::invalid("worktree destination has no name"))?,
    ))
}

fn validate_branch(op: &Operation<'_>, root: &Path, name: &str) -> Result<(), BackendError> {
    if name.is_empty() || name.starts_with('-') || name == "HEAD" {
        return Err(process::invalid("invalid local branch name"));
    }
    let output = op.run(
        root,
        &process::arguments(&["check-ref-format", &format!("refs/heads/{name}")]),
        &[],
    )?;
    if output.code != Some(0) {
        return Err(process::invalid("invalid local branch name"));
    }
    Ok(())
}

fn resolve_commit(
    op: &Operation<'_>,
    root: &Path,
    reference: Option<&str>,
) -> Result<String, BackendError> {
    let reference = reference.unwrap_or("HEAD");
    if reference.is_empty() || reference.starts_with('-') || reference.contains('\0') {
        return Err(process::invalid("invalid start point"));
    }
    let bytes = op.read(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )?;
    let oid = process::text(&bytes)?.trim_end_matches('\n');
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(super::parse::malformed());
    }
    Ok(oid.to_owned())
}

/// A commit message is user data, not a path: bound it, never trim it into
/// something the user did not write.
fn commit_message(op: &Operation<'_>, message: &str) -> Result<String, BackendError> {
    if message.trim().is_empty() || message.contains('\0') {
        return Err(process::invalid("commit message must be non-empty text"));
    }
    if message.len() > op.options.output_limit {
        return Err(BackendError::new(
            ErrorCode::Oversized,
            "commit message exceeds the configured input limit",
        ));
    }
    Ok(message.to_owned())
}
