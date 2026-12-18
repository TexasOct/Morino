//! Immutable commit inspection. No worktree/index contents or external diff
//! helpers are used. Private temporary copies are removed when the job returns.
use std::{fs, path::Path};

use octarium_api::{
    BackendError, ErrorCode,
    git::{
        GitChange, GitCommitChanges, GitCommitDiff, GitCommitFile, GitCommitTarget, GitDiffContent,
        GitDiffSide, GitObservation, GitPath, GitWorktreeDiff, GitWorktreeDiffRequest,
    },
};

use super::{
    GitController,
    process::{self, Operation},
};

const FILE_LIMIT: usize = 10_000;
const BLOB_LIMIT: u64 = 2 * 1024 * 1024;

impl GitController {
    pub fn commit_changes(
        &self,
        target: &GitCommitTarget,
        cancel: &super::GitCancellation,
    ) -> Result<GitObservation<GitCommitChanges>, BackendError> {
        self.observe_with(cancel, |op| self.read_changes(op, target, true))
    }
    pub fn commit_diff(
        &self,
        target: &GitCommitTarget,
        file: &GitCommitFile,
        cancel: &super::GitCancellation,
    ) -> Result<GitObservation<GitCommitDiff>, BackendError> {
        self.commit_diff_with_options(target, file, false, cancel)
    }

    pub fn commit_diff_with_options(
        &self,
        target: &GitCommitTarget,
        file: &GitCommitFile,
        ignore_whitespace: bool,
        cancel: &super::GitCancellation,
    ) -> Result<GitObservation<GitCommitDiff>, BackendError> {
        self.observe_with(cancel, |op| {
            let changes = self.read_changes(op, target, false)?;
            if !changes.files.contains(file) {
                return Err(process::invalid(
                    "file is not an exact member of the captured commit comparison",
                ));
            }
            let content = self.read_patch(op, file, ignore_whitespace)?;
            Ok(GitCommitDiff {
                oid: changes.commit.oid,
                base: changes.base,
                file: file.clone(),
                content,
            })
        })
    }
    /// Read one working-tree comparison after confirming the requested status
    /// version and that the exact path still belongs to the requested side.
    pub fn worktree_diff(
        &self,
        request: &GitWorktreeDiffRequest,
        cancel: &super::GitCancellation,
    ) -> Result<GitObservation<GitWorktreeDiff>, BackendError> {
        if request.workspace != self.workspace || request.repository != self.repository {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "worktree comparison belongs to another Git controller",
            ));
        }
        let root = &self.repository.worktree_root;
        let root_rel = self
            .repository
            .workspace_root
            .strip_prefix(root)
            .map_err(|_| process::invalid("invalid Git workspace scope"))?;
        let native = process::native_path(request.path.as_bytes())?;
        if !root_rel.as_os_str().is_empty() && !native.starts_with(root_rel) {
            return Err(process::invalid(
                "worktree comparison path is outside the workspace scope",
            ));
        }
        self.observe_with(cancel, |op| {
            let status = super::read_status(op, &self.repository)?;
            if status.version() != request.status_version {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "working tree status changed; refresh before reading this diff",
                ));
            }
            let entry = status.paths.iter().find(|entry| {
                entry.path == request.path || entry.original_path.as_ref() == Some(&request.path)
            });
            let conflicted = entry.is_some_and(|entry| {
                entry.conflicted
                    || entry.index == GitChange::Unmerged
                    || entry.worktree == GitChange::Unmerged
            });
            let content = if conflicted {
                GitDiffContent::Conflict
            } else {
                let Some(entry) = entry else {
                    return Err(process::invalid(
                        "path is not listed in the current worktree status",
                    ));
                };
                if entry.submodule.is_some() {
                    GitDiffContent::Submodule
                } else {
                    match request.side {
                        GitDiffSide::Staged if entry.index != GitChange::Unchanged => {
                            self.staged_diff(op, entry, request)?
                        }
                        GitDiffSide::Unstaged if entry.worktree != GitChange::Unchanged => {
                            self.unstaged_diff(op, entry, request)?
                        }
                        GitDiffSide::Untracked
                            if entry.worktree == GitChange::Untracked
                                && entry.index == GitChange::Unchanged =>
                        {
                            self.untracked_diff(op, entry, request)?
                        }
                        _ => {
                            return Err(process::invalid(
                                "path is not changed on the requested worktree side",
                            ));
                        }
                    }
                }
            };
            // The filesystem can change while the patch is assembled. Confirm
            // the status fingerprint again before returning a result tied to it.
            let after = super::read_status(op, &self.repository)?;
            if after.version() != request.status_version {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "working tree status changed while reading the diff",
                ));
            }
            Ok(GitWorktreeDiff {
                workspace: self.workspace.clone(),
                repository: self.repository.clone(),
                path: request.path.clone(),
                side: request.side,
                status_version: request.status_version,
                ignore_whitespace: request.ignore_whitespace,
                content,
            })
        })
    }

    fn staged_diff(
        &self,
        op: &Operation<'_>,
        entry: &octarium_api::git::GitPathStatus,
        request: &GitWorktreeDiffRequest,
    ) -> Result<GitDiffContent, BackendError> {
        let root = &self.repository.worktree_root;
        let mut args = process::arguments(&[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "-M",
            "-l1000",
            "--",
        ]);
        args.push(process::native_path(entry.path.as_bytes())?.into_os_string());
        if let Some(original) = &entry.original_path {
            args.push(process::native_path(original.as_bytes())?.into_os_string());
        }
        let bytes = op.run(root, &args, &[])?.success()?;
        let files = parse_files(&bytes)?;
        let file = files
            .iter()
            .find(|file| {
                file.path == entry.path || file.original_path.as_ref() == Some(&entry.path)
            })
            .or_else(|| files.first())
            .ok_or_else(|| process::invalid("staged path has no diff entry"))?;
        let old_present = !zero(&file.old_oid);
        let new_present = !zero(&file.new_oid);
        for (present, mode) in [
            (&old_present, &file.old_mode),
            (&new_present, &file.new_mode),
        ] {
            if *present && mode == "160000" {
                return Ok(GitDiffContent::Submodule);
            }
            if *present && mode == "120000" {
                return Ok(GitDiffContent::Unsupported);
            }
            if *present && !matches!(mode.as_str(), "100644" | "100755") {
                return Ok(GitDiffContent::Unsupported);
            }
        }
        let before_size = size(op, root, &file.old_oid)?;
        let after_size = size(op, root, &file.new_oid)?;
        if before_size > BLOB_LIMIT || after_size > BLOB_LIMIT {
            return Ok(GitDiffContent::TooLarge {
                actual_bytes: before_size.max(after_size),
                limit: BLOB_LIMIT,
            });
        }
        let before = if zero(&file.old_oid) {
            None
        } else {
            Some(blob(op, root, &file.old_oid)?)
        };
        let after = if zero(&file.new_oid) {
            None
        } else {
            Some(blob(op, root, &file.new_oid)?)
        };
        build_diff_content(
            op,
            &entry.path,
            entry.original_path.as_ref().or(file.original_path.as_ref()),
            before
                .as_deref()
                .map(|bytes| (bytes, file.old_mode.as_str())),
            after
                .as_deref()
                .map(|bytes| (bytes, file.new_mode.as_str())),
            request.ignore_whitespace,
        )
    }

    fn unstaged_diff(
        &self,
        op: &Operation<'_>,
        entry: &octarium_api::git::GitPathStatus,
        request: &GitWorktreeDiffRequest,
    ) -> Result<GitDiffContent, BackendError> {
        let root = &self.repository.worktree_root;
        let before = index_entry(op, root, &entry.path)?;
        let after = match worktree_file(op, root, &entry.path)? {
            WorktreeFile::File(bytes, mode) => Some((bytes, mode)),
            WorktreeFile::Unsupported => return Ok(GitDiffContent::Unsupported),
            WorktreeFile::TooLarge(bytes) => {
                return Ok(GitDiffContent::TooLarge {
                    actual_bytes: bytes,
                    limit: BLOB_LIMIT,
                });
            }
            WorktreeFile::Missing => None,
        };
        if entry.worktree == GitChange::Deleted && after.is_some() {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "working tree file no longer matches its observed deletion",
            ));
        }
        let before_ref = before
            .as_ref()
            .map(|(bytes, mode)| (bytes.as_slice(), mode.as_str()));
        let after_ref = after
            .as_ref()
            .map(|(bytes, mode)| (bytes.as_slice(), mode.as_str()));
        build_diff_content(
            op,
            &entry.path,
            entry.original_path.as_ref(),
            before_ref,
            after_ref,
            request.ignore_whitespace,
        )
    }

    fn untracked_diff(
        &self,
        op: &Operation<'_>,
        entry: &octarium_api::git::GitPathStatus,
        request: &GitWorktreeDiffRequest,
    ) -> Result<GitDiffContent, BackendError> {
        let root = &self.repository.worktree_root;
        let after = match worktree_file(op, root, &entry.path)? {
            WorktreeFile::File(bytes, mode) => (bytes, mode),
            WorktreeFile::Unsupported => return Ok(GitDiffContent::Unsupported),
            WorktreeFile::TooLarge(bytes) => {
                return Ok(GitDiffContent::TooLarge {
                    actual_bytes: bytes,
                    limit: BLOB_LIMIT,
                });
            }
            WorktreeFile::Missing => {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "untracked file disappeared before it could be read",
                ));
            }
        };
        build_diff_content(
            op,
            &entry.path,
            None,
            None,
            Some((after.0.as_slice(), after.1.as_str())),
            request.ignore_whitespace,
        )
    }

    fn read_changes(
        &self,
        op: &Operation<'_>,
        target: &GitCommitTarget,
        enrich: bool,
    ) -> Result<GitCommitChanges, BackendError> {
        if target.service != self.service
            || target.workspace != self.workspace
            || target.repository != self.repository
        {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "commit belongs to another Git controller",
            ));
        }
        oid(&target.commit.oid)?;
        let actual = super::parse::log(&op.read(
            &self.repository.worktree_root,
            &[
                "show",
                "-s",
                "-z",
                "--no-show-signature",
                "--no-notes",
                "--no-color",
                "--no-decorate",
                "--encoding=UTF-8",
                "--format=%H%x00%P%x00%ct%x00%an%x00%s",
                &target.commit.oid,
                "--",
            ],
        )?)?;
        if actual.as_slice() != [target.commit.clone()] {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "captured commit metadata does not match the repository",
            ));
        }
        let base = target.comparison_base();
        if let Some(base) = &target.range_base {
            oid(base)?;
            if !self.is_ancestor(op, base, &target.commit.oid)? {
                return Err(process::invalid(
                    "cumulative comparison requires an ancestor",
                ));
            }
        }
        let mut args = process::arguments(&[
            "diff-tree",
            "--no-commit-id",
            "-r",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
        ]);
        // Bounded rename detection is explicit, independent of user config.
        args.extend(process::arguments(&["-M", "-l1000"]));
        if let Some(base) = &base {
            oid(base)?;
            args.push(base.into());
        } else {
            args.push("--root".into());
        }
        args.push(target.commit.oid.clone().into());
        args.push("--".into());
        let bytes = op
            .run(&self.repository.worktree_root, &args, &[])?
            .success()?;
        let files = parse_files(&bytes)?;
        let mut changes = GitCommitChanges {
            commit: target.commit.clone(),
            base,
            files,
            parent_commits: Vec::new(),
            author_email: String::new(),
            body: String::new(),
            refs: Vec::new(),
            lines: Vec::new(),
        };
        if !enrich {
            return Ok(changes);
        }
        let root = &self.repository.worktree_root;
        changes.parent_commits = target
            .commit
            .parents
            .iter()
            .take(16)
            .filter_map(|parent| super::topology::read_commit(op, root, parent).ok())
            .collect();
        if let Ok(metadata) = op.read(
            root,
            &[
                "show",
                "-s",
                "--no-show-signature",
                "--no-notes",
                "--no-color",
                "--no-decorate",
                "--encoding=UTF-8",
                "--format=%ae%x00%b",
                &target.commit.oid,
                "--",
            ],
        ) && let Some((email, body)) = String::from_utf8_lossy(&metadata).split_once('\0')
        {
            changes.author_email = email.chars().take(320).collect();
            changes.body = body.trim_end().chars().take(8192).collect();
        }
        if let Ok(refs) = op.read(
            root,
            &[
                "for-each-ref",
                "--count=32",
                "--format=%(refname)",
                &format!("--points-at={}", target.commit.oid),
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
        ) {
            changes.refs = String::from_utf8_lossy(&refs)
                .lines()
                .map(str::to_owned)
                .collect();
        }
        if let Some(flag) = args.iter_mut().find(|arg| *arg == "--raw") {
            *flag = "--numstat".into();
            if let Ok(stats) = op
                .run(root, &args, &[])
                .and_then(|out| out.success())
                .and_then(|bytes| super::parse::numstat(&bytes))
            {
                changes.lines = changes
                    .files
                    .iter()
                    .map(|file| stats.get(file.path.as_bytes()).copied())
                    .collect();
            }
        }
        Ok(changes)
    }
    fn read_patch(
        &self,
        op: &Operation<'_>,
        file: &GitCommitFile,
        ignore_whitespace: bool,
    ) -> Result<GitDiffContent, BackendError> {
        if file.old_mode == "160000" || file.new_mode == "160000" {
            return Ok(GitDiffContent::Submodule);
        }
        let root = &self.repository.worktree_root;
        let before = size(op, root, &file.old_oid)?;
        let after = size(op, root, &file.new_oid)?;
        if before > BLOB_LIMIT || after > BLOB_LIMIT {
            return Ok(GitDiffContent::TooLarge {
                actual_bytes: before.max(after),
                limit: BLOB_LIMIT,
            });
        }
        let old = blob(op, root, &file.old_oid)?;
        let new = blob(op, root, &file.new_oid)?;
        if old.contains(&0) || new.contains(&0) {
            return Ok(GitDiffContent::Binary {
                before_bytes: before,
                after_bytes: after,
            });
        }
        if std::str::from_utf8(&old).is_err() || std::str::from_utf8(&new).is_err() {
            return Ok(GitDiffContent::UnsupportedEncoding);
        }
        if old == new && file.old_mode == file.new_mode {
            return Ok(GitDiffContent::Sides {
                before: String::from_utf8(old.clone()).expect("validated UTF-8"),
                after: String::from_utf8(new).expect("validated UTF-8"),
                patch: String::new(),
            });
        }
        let temp = tempfile::tempdir().map_err(io_error)?;
        let old_relative = Path::new("a").join(process::native_path(
            file.original_path.as_ref().unwrap_or(&file.path).as_bytes(),
        )?);
        let new_relative = Path::new("b").join(process::native_path(file.path.as_bytes())?);
        for (relative, bytes, mode) in [
            (&old_relative, &old, &file.old_mode),
            (&new_relative, &new, &file.new_mode),
        ] {
            let path = temp.path().join(relative);
            fs::create_dir_all(path.parent().expect("a/b prefix")).map_err(io_error)?;
            write_snapshot(&path, bytes, mode)?;
        }
        let mut args = process::arguments(&[
            "-c",
            "core.quotePath=true",
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-prefix",
            "--no-renames",
            "--diff-algorithm=myers",
            "--no-indent-heuristic",
            "--unified=3",
        ]);
        if ignore_whitespace {
            args.push("--ignore-all-space".into());
        }
        args.push("--".into());
        args.extend([
            if zero(&file.old_oid) {
                std::ffi::OsString::from("/dev/null")
            } else {
                old_relative.into_os_string()
            },
            if zero(&file.new_oid) {
                std::ffi::OsString::from("/dev/null")
            } else {
                new_relative.into_os_string()
            },
        ]);
        let output = op.run(temp.path(), &args, &[])?;
        if !matches!(output.code, Some(0 | 1)) {
            return output.success().map(|_| GitDiffContent::MetadataOnly);
        }
        let text = String::from_utf8(output.stdout).map_err(|_| {
            BackendError::new(ErrorCode::UnsupportedEncoding, "patch output is not UTF-8")
        })?;
        Ok(GitDiffContent::Sides {
            before: String::from_utf8(old).expect("validated UTF-8"),
            after: String::from_utf8(new).expect("validated UTF-8"),
            patch: text,
        })
    }
}
enum WorktreeFile {
    File(Vec<u8>, String),
    Missing,
    Unsupported,
    TooLarge(u64),
}

fn worktree_mode(meta: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            "100755".into()
        } else {
            "100644".into()
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        "100644".into()
    }
}

fn worktree_file(
    _op: &Operation<'_>,
    root: &Path,
    path: &GitPath,
) -> Result<WorktreeFile, BackendError> {
    let relative = process::native_path(path.as_bytes())?;
    let full = root.join(&relative);
    let meta = match fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WorktreeFile::Missing);
        }
        Err(error) => return Err(io_error(error)),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(WorktreeFile::Unsupported);
    }
    if meta.len() > BLOB_LIMIT {
        return Ok(WorktreeFile::TooLarge(meta.len()));
    }
    let bytes = match fs::read(&full) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WorktreeFile::Missing);
        }
        Err(error) => return Err(io_error(error)),
    };
    if bytes.len() as u64 > BLOB_LIMIT {
        return Ok(WorktreeFile::TooLarge(bytes.len() as u64));
    }
    Ok(WorktreeFile::File(bytes, worktree_mode(&meta)))
}

fn index_entry(
    op: &Operation<'_>,
    root: &Path,
    path: &GitPath,
) -> Result<Option<(Vec<u8>, String)>, BackendError> {
    let args = process::arguments(&["ls-files", "--stage", "-z", "--"]);
    let mut args = args;
    args.push(process::native_path(path.as_bytes())?.into_os_string());
    let bytes = op.run(root, &args, &[])?.success()?;
    let Some(record) = bytes
        .split(|byte| *byte == 0)
        .find(|record| !record.is_empty())
    else {
        return Ok(None);
    };
    let text = process::text(record)?;
    let (meta, record_path) = text.split_once('\t').ok_or_else(super::parse::malformed)?;
    let fields = meta.split(' ').collect::<Vec<_>>();
    if fields.len() != 3 || fields[2] != "0" {
        return Ok(None);
    }
    let mode = fields[0];
    let object = fields[1];
    if !matches!(mode, "100644" | "100755" | "120000" | "160000") {
        return Err(super::parse::malformed());
    }
    oid(object)?;
    let expected = process::native_path(path.as_bytes())?;
    if Path::new(record_path) != expected {
        return Ok(None);
    }
    if mode == "160000" {
        return Ok(None);
    }
    let size = size(op, root, object)?;
    if size > BLOB_LIMIT {
        return Err(BackendError::new(
            ErrorCode::Oversized,
            "index blob exceeds the worktree diff preview limit",
        ));
    }
    let content = blob(op, root, object)?;
    Ok(Some((content, mode.to_owned())))
}

fn build_diff_content(
    op: &Operation<'_>,
    path: &GitPath,
    original_path: Option<&GitPath>,
    before: Option<(&[u8], &str)>,
    after: Option<(&[u8], &str)>,
    ignore_whitespace: bool,
) -> Result<GitDiffContent, BackendError> {
    let before_bytes = before.map_or(0, |(bytes, _)| bytes.len() as u64);
    let after_bytes = after.map_or(0, |(bytes, _)| bytes.len() as u64);
    if before_bytes > BLOB_LIMIT || after_bytes > BLOB_LIMIT {
        return Ok(GitDiffContent::TooLarge {
            actual_bytes: before_bytes.max(after_bytes),
            limit: BLOB_LIMIT,
        });
    }
    let old_bytes = before.map_or(&[][..], |(bytes, _)| bytes);
    let new_bytes = after.map_or(&[][..], |(bytes, _)| bytes);
    let old_mode = before.map_or("100644", |(_, mode)| mode);
    let new_mode = after.map_or("100644", |(_, mode)| mode);
    if old_mode == "120000" || new_mode == "120000" {
        return Ok(GitDiffContent::Unsupported);
    }
    if old_bytes.contains(&0) || new_bytes.contains(&0) {
        return Ok(GitDiffContent::Binary {
            before_bytes,
            after_bytes,
        });
    }
    if std::str::from_utf8(old_bytes).is_err() || std::str::from_utf8(new_bytes).is_err() {
        return Ok(GitDiffContent::UnsupportedEncoding);
    }
    if before.is_some() && after.is_some() && old_bytes == new_bytes && old_mode == new_mode {
        return Ok(GitDiffContent::Sides {
            before: String::from_utf8(old_bytes.to_vec()).expect("validated UTF-8"),
            after: String::from_utf8(new_bytes.to_vec()).expect("validated UTF-8"),
            patch: String::new(),
        });
    }
    let temp = tempfile::tempdir().map_err(io_error)?;
    let old_relative = Path::new("a").join(process::native_path(
        original_path.unwrap_or(path).as_bytes(),
    )?);
    let new_relative = Path::new("b").join(process::native_path(path.as_bytes())?);
    if let Some((bytes, mode)) = before {
        let full = temp.path().join(&old_relative);
        fs::create_dir_all(full.parent().expect("a/ prefix")).map_err(io_error)?;
        write_snapshot(&full, bytes, mode)?;
    }
    if let Some((bytes, mode)) = after {
        let full = temp.path().join(&new_relative);
        fs::create_dir_all(full.parent().expect("b/ prefix")).map_err(io_error)?;
        write_snapshot(&full, bytes, mode)?;
    }
    let mut args = process::arguments(&[
        "-c",
        "core.quotePath=true",
        "diff",
        "--no-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-prefix",
        "--no-renames",
        "--diff-algorithm=myers",
        "--no-indent-heuristic",
        "--unified=3",
    ]);
    if ignore_whitespace {
        args.push("--ignore-all-space".into());
    }
    args.push("--".into());
    args.extend([
        if before.is_some() {
            old_relative.into_os_string()
        } else {
            std::ffi::OsString::from("/dev/null")
        },
        if after.is_some() {
            new_relative.into_os_string()
        } else {
            std::ffi::OsString::from("/dev/null")
        },
    ]);
    let output = op.run(temp.path(), &args, &[])?;
    if !matches!(output.code, Some(0 | 1)) {
        return Ok(GitDiffContent::MetadataOnly);
    }
    let patch = String::from_utf8(output.stdout).map_err(|_| {
        BackendError::new(ErrorCode::UnsupportedEncoding, "patch output is not UTF-8")
    })?;
    Ok(GitDiffContent::Sides {
        before: String::from_utf8(old_bytes.to_vec()).expect("validated UTF-8"),
        after: String::from_utf8(new_bytes.to_vec()).expect("validated UTF-8"),
        patch,
    })
}

fn write_snapshot(path: &Path, bytes: &[u8], mode: &str) -> Result<(), BackendError> {
    #[cfg(unix)]
    {
        use std::os::unix::{
            ffi::OsStrExt,
            fs::{PermissionsExt, symlink},
        };
        if mode == "120000" {
            // Create only this leaf; never follow it or write through it. Git's
            // no-index diff reads link text, including dangling link targets.
            symlink(std::ffi::OsStr::from_bytes(bytes), path).map_err(io_error)?;
        } else {
            fs::write(path, bytes).map_err(io_error)?;
            fs::set_permissions(
                path,
                fs::Permissions::from_mode(if mode == "100755" { 0o700 } else { 0o600 }),
            )
            .map_err(io_error)?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, bytes, mode);
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "commit patch snapshots require Unix",
        ))
    }
}

fn io_error(error: std::io::Error) -> BackendError {
    BackendError::new(ErrorCode::ReadFailed, error.to_string())
}
fn oid(value: &str) -> Result<(), BackendError> {
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(process::invalid("expected full commit/object OID"));
    }
    Ok(())
}
fn zero(value: &str) -> bool {
    value.bytes().all(|b| b == b'0')
}
fn size(op: &Operation<'_>, root: &Path, value: &str) -> Result<u64, BackendError> {
    oid(value)?;
    if zero(value) {
        return Ok(0);
    }
    let bytes = op.read(root, &["cat-file", "-s", value])?;
    super::process::text(&bytes)?
        .trim()
        .parse()
        .map_err(|_| super::parse::malformed())
}
fn blob(op: &Operation<'_>, root: &Path, value: &str) -> Result<Vec<u8>, BackendError> {
    if zero(value) {
        Ok(Vec::new())
    } else {
        op.read(root, &["cat-file", "blob", value])
    }
}

fn parse_files(bytes: &[u8]) -> Result<Vec<GitCommitFile>, BackendError> {
    if !bytes.is_empty() && bytes.last() != Some(&0) {
        return Err(super::parse::malformed());
    }
    let mut parts = bytes.split(|b| *b == 0);
    let mut files = Vec::new();
    while let Some(header) = parts.next().filter(|p| !p.is_empty()) {
        if files.len() >= FILE_LIMIT {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "commit has too many changed files",
            ));
        }
        let header = process::text(header)?
            .strip_prefix(':')
            .ok_or_else(super::parse::malformed)?;
        let fields = header.split(' ').collect::<Vec<_>>();
        if fields.len() != 5 {
            return Err(super::parse::malformed());
        }
        for mode in [&fields[0], &fields[1]] {
            if mode.len() != 6 || !mode.bytes().all(|b| matches!(b, b'0'..=b'7')) {
                return Err(super::parse::malformed());
            }
        }
        oid(fields[2])?;
        oid(fields[3])?;
        let change = match fields[4].as_bytes().first() {
            Some(b'A') => GitChange::Added,
            Some(b'D') => GitChange::Deleted,
            Some(b'M') => GitChange::Modified,
            Some(b'T') => GitChange::TypeChanged,
            Some(b'R') => GitChange::Renamed,
            Some(b'C') => GitChange::Copied,
            _ => return Err(super::parse::malformed()),
        };
        let first = GitPath::new(parts.next().ok_or_else(super::parse::malformed)?.to_vec())
            .map_err(|_| super::parse::malformed())?;
        if first.as_bytes().len() > 4096 || first.as_bytes().split(|b| *b == b'/').count() > 64 {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "commit path exceeds tree preview limits",
            ));
        }
        let (path, original_path) = if matches!(change, GitChange::Renamed | GitChange::Copied) {
            (
                GitPath::new(parts.next().ok_or_else(super::parse::malformed)?.to_vec())
                    .map_err(|_| super::parse::malformed())?,
                Some(first),
            )
        } else {
            (first, None)
        };
        if path.as_bytes().len() > 4096 || path.as_bytes().split(|b| *b == b'/').count() > 64 {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "commit path exceeds tree preview limits",
            ));
        }
        files.push(GitCommitFile {
            path,
            original_path,
            change,
            old_mode: fields[0].into(),
            new_mode: fields[1].into(),
            old_oid: fields[2].into(),
            new_oid: fields[3].into(),
        });
    }
    if files
        .iter()
        .map(|file| file.path.as_bytes().split(|b| *b == b'/').count())
        .sum::<usize>()
        > 50_000
    {
        return Err(BackendError::new(
            ErrorCode::Oversized,
            "commit file tree exceeds node limit",
        ));
    }
    Ok(files)
}
