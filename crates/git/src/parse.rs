use std::{collections::BTreeMap, path::PathBuf};

use octarium_api::{
    error::{BackendError, ErrorCode},
    git::{
        GitBranch, GitChange, GitCommit, GitIdentity, GitLineStats, GitPath, GitPathStatus,
        GitRemote, GitStatus, GitSubmoduleStatus, GitWorktree,
    },
};

use super::process::{native_path, text};

pub(super) fn malformed() -> BackendError {
    BackendError::new(
        ErrorCode::Unsupported,
        "unsupported or malformed Git machine-readable output",
    )
}

fn records(bytes: &[u8]) -> Result<impl Iterator<Item = &[u8]>, BackendError> {
    if !bytes.is_empty() && bytes.last() != Some(&0) {
        return Err(malformed());
    }
    Ok(bytes
        .strip_suffix(&[0])
        .unwrap_or(bytes)
        .split(|byte| *byte == 0)
        .filter(move |_| !bytes.is_empty()))
}

fn path(bytes: &[u8]) -> Result<GitPath, BackendError> {
    GitPath::new(bytes.to_vec()).map_err(|_| malformed())
}

fn change(byte: u8) -> Result<GitChange, BackendError> {
    Ok(match byte {
        b'.' => GitChange::Unchanged,
        b'A' => GitChange::Added,
        b'M' => GitChange::Modified,
        b'D' => GitChange::Deleted,
        b'R' => GitChange::Renamed,
        b'C' => GitChange::Copied,
        b'T' => GitChange::TypeChanged,
        b'U' => GitChange::Unmerged,
        _ => return Err(malformed()),
    })
}

fn optional(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) fn status(bytes: &[u8]) -> Result<GitStatus, BackendError> {
    let mut result = GitStatus::default();
    let mut records = records(bytes)?;
    let (mut oid_seen, mut head_seen) = (false, false);
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix(b"# ") {
            let header = text(header)?;
            if let Some(value) = header.strip_prefix("branch.oid ") {
                oid_seen = true;
                result.head.oid = (value != "(initial)").then(|| value.to_owned());
            } else if let Some(value) = header.strip_prefix("branch.head ") {
                head_seen = true;
                result.head.branch = (value != "(detached)").then(|| value.to_owned());
            } else if let Some(value) = header.strip_prefix("branch.upstream ") {
                result.head.upstream = Some(value.to_owned());
            } else if let Some(value) = header.strip_prefix("branch.ab ") {
                let (ahead, behind) = value.split_once(' ').ok_or_else(malformed)?;
                result.head.ahead = Some(
                    ahead
                        .strip_prefix('+')
                        .ok_or_else(malformed)?
                        .parse()
                        .map_err(|_| malformed())?,
                );
                result.head.behind = Some(
                    behind
                        .strip_prefix('-')
                        .ok_or_else(malformed)?
                        .parse()
                        .map_err(|_| malformed())?,
                );
            }
            continue;
        }
        if let Some(name) = record.strip_prefix(b"? ") {
            result.paths.push(GitPathStatus {
                path: path(name)?,
                original_path: None,
                index: GitChange::Unchanged,
                worktree: GitChange::Untracked,
                conflicted: false,
                submodule: None,
                index_lines: None,
                worktree_lines: None,
            });
            continue;
        }
        let (count, renamed, conflicted) = match record.first() {
            Some(b'1') => (9, false, false),
            Some(b'2') => (10, true, false),
            Some(b'u') => (11, false, true),
            _ => return Err(malformed()),
        };
        let fields: Vec<_> = record.splitn(count, |byte| *byte == b' ').collect();
        if fields.len() != count || fields[1].len() != 2 || fields[2].len() != 4 {
            return Err(malformed());
        }
        let sub = fields[2];
        let submodule = if sub == b"N..." {
            None
        } else if sub[0] == b'S'
            && matches!(sub[1], b'.' | b'C')
            && matches!(sub[2], b'.' | b'M')
            && matches!(sub[3], b'.' | b'U')
        {
            Some(GitSubmoduleStatus {
                commit_changed: sub[1] == b'C',
                tracked_changes: sub[2] == b'M',
                untracked_changes: sub[3] == b'U',
            })
        } else {
            return Err(malformed());
        };
        let original_path = if renamed {
            Some(path(records.next().ok_or_else(malformed)?)?)
        } else {
            None
        };
        result.paths.push(GitPathStatus {
            path: path(fields[count - 1])?,
            original_path,
            index: change(fields[1][0])?,
            worktree: change(fields[1][1])?,
            conflicted,
            submodule,
            index_lines: None,
            worktree_lines: None,
        });
    }
    if !oid_seen || !head_seen {
        return Err(malformed());
    }
    Ok(result)
}

pub(super) fn branches(bytes: &[u8]) -> Result<Vec<GitBranch>, BackendError> {
    let mut result = Vec::new();
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let fields: Vec<_> = line.split(|byte| *byte == 0).collect();
        if fields.len() != 5 {
            return Err(malformed());
        }
        let reference = text(fields[0])?.to_owned();
        result.push(GitBranch {
            remote: reference.starts_with("refs/remotes/"),
            reference,
            oid: text(fields[1])?.to_owned(),
            current: fields[2] == b"*",
            upstream: optional(text(fields[3])?),
            symbolic_target: optional(text(fields[4])?),
        });
    }
    Ok(result)
}

pub(super) fn worktrees(bytes: &[u8]) -> Result<Vec<GitWorktree>, BackendError> {
    let mut result = Vec::new();
    let mut current: Option<GitWorktree> = None;
    for record in records(bytes)? {
        if record.is_empty() {
            result.push(current.take().ok_or_else(malformed)?);
            continue;
        }
        if let Some(value) = record.strip_prefix(b"worktree ") {
            if current.is_some() {
                return Err(malformed());
            }
            let path = native_path(value)?;
            if !path.is_absolute() {
                return Err(malformed());
            }
            current = Some(GitWorktree {
                exists: path.is_dir(),
                path,
                head: None,
                branch: None,
                main: result.is_empty(),
                bare: false,
                detached: false,
                locked: None,
                prunable: None,
            });
            continue;
        }
        let tree = current.as_mut().ok_or_else(malformed)?;
        if let Some(value) = record.strip_prefix(b"HEAD ") {
            let value = text(value)?;
            tree.head = (!value.bytes().all(|byte| byte == b'0')).then(|| value.to_owned());
        } else if let Some(value) = record.strip_prefix(b"branch ") {
            tree.branch = Some(text(value)?.to_owned());
        } else if record == b"bare" {
            tree.bare = true;
        } else if record == b"detached" {
            tree.detached = true;
        } else if record == b"locked" {
            tree.locked = Some(String::new());
        } else if let Some(value) = record.strip_prefix(b"locked ") {
            tree.locked = Some(text(value)?.to_owned());
        } else if record == b"prunable" {
            tree.prunable = Some(String::new());
        } else if let Some(value) = record.strip_prefix(b"prunable ") {
            tree.prunable = Some(text(value)?.to_owned());
        }
    }
    if current.is_some() || result.is_empty() {
        return Err(malformed());
    }
    Ok(result)
}

pub(super) fn remotes(bytes: &[u8]) -> Result<Vec<GitRemote>, BackendError> {
    let mut result = BTreeMap::<String, GitRemote>::new();
    for record in records(bytes)? {
        let mut fields = record.splitn(2, |byte| *byte == b'\n');
        let key = text(fields.next().ok_or_else(malformed)?)?;
        let value = text(fields.next().unwrap_or_default())?;
        let (name, field) = key
            .strip_prefix("remote.")
            .and_then(|key| key.rsplit_once('.'))
            .ok_or_else(malformed)?;
        let remote = result.entry(name.to_owned()).or_insert_with(|| GitRemote {
            name: name.to_owned(),
            fetch_urls: Vec::new(),
            push_urls: Vec::new(),
        });
        match field {
            "url" => remote.fetch_urls.push(value.to_owned()),
            "pushurl" => remote.push_urls.push(value.to_owned()),
            _ => {}
        }
    }
    Ok(result
        .into_values()
        .map(|mut remote| {
            if remote.push_urls.is_empty() {
                remote.push_urls.clone_from(&remote.fetch_urls);
            }
            remote
        })
        .collect())
}

pub(super) fn log(bytes: &[u8]) -> Result<Vec<GitCommit>, BackendError> {
    Ok(graph_log(bytes, None, None)?
        .into_iter()
        .flatten()
        .collect())
}

pub(super) fn graph_log(
    bytes: &[u8],
    search: Option<&str>,
    author: Option<&GitIdentity>,
) -> Result<Vec<Option<GitCommit>>, BackendError> {
    let fields = records(bytes)?.collect::<Vec<_>>();
    let width = if search.is_some() || author.is_some() {
        7
    } else {
        5
    };
    if !fields.len().is_multiple_of(width) {
        return Err(malformed());
    }
    let oid = |bytes: &[u8]| -> Result<String, BackendError> {
        if !matches!(bytes.len(), 40 | 64) || !bytes.iter().all(u8::is_ascii_hexdigit) {
            return Err(malformed());
        }
        Ok(text(bytes)?.to_owned())
    };
    fields
        .chunks_exact(width)
        .map(|record| {
            if let Some(expected) = author
                && (record[3] != expected.name.as_bytes() || record[5] != expected.email.as_bytes())
            {
                return Ok(None);
            }
            if let Some(needle) = search
                && ![record[0], record[3], record[4], record[5], record[6]]
                    .iter()
                    .any(|field| {
                        String::from_utf8_lossy(field)
                            .to_lowercase()
                            .contains(needle)
                    })
            {
                return Ok(None);
            }
            Ok(Some(GitCommit {
                oid: oid(record[0])?,
                parents: record[1]
                    .split(|b| *b == b' ')
                    .filter(|p| !p.is_empty())
                    .map(oid)
                    .collect::<Result<_, _>>()?,
                committed_at: text(record[2])?.parse().map_err(|_| malformed())?,
                author: text(record[3])?.to_owned(),
                subject: text(record[4])?.to_owned(),
            }))
        })
        .collect()
}

pub(super) fn line_path(bytes: &[u8]) -> Result<PathBuf, BackendError> {
    let value = bytes.strip_suffix(b"\n").ok_or_else(malformed)?;
    let path = native_path(value)?;
    if !path.is_absolute() || value.is_empty() {
        return Err(malformed());
    }
    Ok(path)
}

/// `git diff --numstat -z` into per-path line counts. Binary entries (`-`) are
/// omitted so they stay unmeasured rather than reading as zero. A rename record
/// (`added\tremoved\t\0old\0new\0`) is keyed on its new path.
pub(super) fn numstat(
    bytes: &[u8],
) -> Result<std::collections::HashMap<Vec<u8>, GitLineStats>, BackendError> {
    let mut result = std::collections::HashMap::new();
    let mut records = bytes.split(|byte| *byte == 0).filter(|r| !r.is_empty());
    // A trailing empty record is the terminator; rename paths follow as records.
    let mut pending = Vec::new();
    while let Some(record) = records.next() {
        let mut parts = record.splitn(3, |byte| *byte == b'\t');
        let (Some(added), Some(removed), Some(name)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed());
        };
        let name = if name.is_empty() {
            let _old = records.next().ok_or_else(malformed)?;
            records.next().ok_or_else(malformed)?.to_vec()
        } else {
            name.to_vec()
        };
        pending.push((added.to_vec(), removed.to_vec(), name));
    }
    for (added, removed, name) in pending {
        let number = |v: &[u8]| text(v).ok().and_then(|v| v.parse::<u64>().ok());
        if let (Some(added), Some(removed)) = (number(&added), number(&removed)) {
            result.insert(name, GitLineStats { added, removed });
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use octarium_api::error::ErrorCode;

    #[test]
    fn log_preserves_delimiters_subject_and_empty_history() {
        assert!(super::log(b"").unwrap().is_empty());
        let oid = "a".repeat(40);
        let parent = "b".repeat(40);
        let bytes = format!("{oid}\0{parent}\x001700000000\0Author 雪\0subject with\\ttab\0");
        let log = super::log(bytes.as_bytes()).unwrap();
        assert_eq!(log[0].oid, oid);
        assert_eq!(log[0].parents, vec![parent]);
        assert_eq!(log[0].committed_at, 1700000000);
        assert_eq!(log[0].author, "Author 雪");
        assert_eq!(log[0].subject, "subject with\\ttab");
        assert!(super::log(b"short\0").is_err());
    }

    #[test]
    fn malformed_output_and_raw_paths_are_handled_explicitly() {
        for bytes in [
            b"# branch.head main\0".as_slice(),
            b"# branch.oid (initial)\0# branch.head main",
            b"? ../outside\0",
        ] {
            assert_eq!(
                super::status(bytes).unwrap_err().code,
                ErrorCode::Unsupported
            );
        }
        assert!(super::worktrees(b"worktree /tmp/x\0HEAD abc\0").is_err());
        let parsed =
            super::status(b"# branch.oid (initial)\0# branch.head main\0? bad-\xff\0").unwrap();
        assert_eq!(parsed.paths[0].path.as_bytes(), b"bad-\xff");
        let parsed = super::status(b"# branch.oid (initial)\0# branch.head main\x001 .M SCMU 160000 160000 160000 a b module\0").unwrap();
        let sub = parsed.paths[0].submodule.as_ref().unwrap();
        assert!(sub.commit_changed && sub.tracked_changes && sub.untracked_changes);
    }
}
