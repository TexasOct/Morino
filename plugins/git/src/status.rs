//! Pure presentation projection of independent index and worktree states.
use morino_api::git::{GitChange, GitLineStats, GitPath, GitPathStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Group {
    Conflicts,
    Unstaged,
    Staged,
}

impl Group {
    pub(crate) const ALL: [Self; 3] = [Self::Conflicts, Self::Unstaged, Self::Staged];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Conflicts => "conflicts",
            Self::Unstaged => "unstaged",
            Self::Staged => "staged",
        }
    }

    pub(crate) fn title_key(self) -> &'static str {
        match self {
            Self::Conflicts => "git-conflicts",
            Self::Unstaged => "git-unstaged",
            Self::Staged => "git-staged",
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Row {
    pub path: GitPath,
    pub original_path: Option<GitPath>,
    pub change: GitChange,
    /// Lines the group's own side of the change adds and removes.
    pub lines: Option<GitLineStats>,
}

pub(crate) fn rows(paths: &[GitPathStatus], group: Group) -> Vec<Row> {
    let mut rows = paths
        .iter()
        .filter_map(|path| {
            let conflict = path.conflicted
                || path.index == GitChange::Unmerged
                || path.worktree == GitChange::Unmerged;
            let change = match group {
                Group::Conflicts if conflict => GitChange::Unmerged,
                Group::Staged if !conflict => path.index,
                Group::Unstaged if !conflict => path.worktree,
                _ => return None,
            };
            (change != GitChange::Unchanged).then(|| Row {
                path: path.path.clone(),
                original_path: path.original_path.clone(),
                change,
                lines: match group {
                    Group::Staged => path.index_lines,
                    _ => path.worktree_lines,
                },
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    rows
}

pub(crate) fn change_key(change: GitChange) -> &'static str {
    match change {
        GitChange::Added => "added",
        GitChange::Deleted => "deleted",
        GitChange::Renamed => "renamed",
        GitChange::Copied => "copied",
        GitChange::TypeChanged => "typeChanged",
        GitChange::Unmerged => "unmerged",
        GitChange::Untracked => "untracked",
        GitChange::Modified => "modified",
        GitChange::Unchanged => "unchanged",
    }
}

pub(crate) fn code(change: GitChange) -> &'static str {
    match change {
        GitChange::Added => "A",
        GitChange::Deleted => "D",
        GitChange::Renamed => "R",
        GitChange::Copied => "C",
        GitChange::TypeChanged => "T",
        GitChange::Unmerged => "U",
        GitChange::Untracked => "?",
        GitChange::Unchanged | GitChange::Modified => "M",
    }
}

#[cfg(test)]
pub(crate) fn tone(change: GitChange) -> morino_ui_kit::style::ColorRole {
    use morino_ui_kit::style::ColorRole;
    match change {
        GitChange::Added | GitChange::Untracked => ColorRole::GitAdded,
        GitChange::Deleted => ColorRole::GitDeleted,
        GitChange::Unmerged => ColorRole::GitConflict,
        GitChange::Renamed | GitChange::Copied => ColorRole::GitRenamed,
        GitChange::Modified | GitChange::TypeChanged => ColorRole::GitModified,
        GitChange::Unchanged => ColorRole::Body,
    }
}

#[cfg(test)]
mod tests {
    use morino_ui_kit::style::ColorRole;
    use super::*;

    #[test]
    fn file_name_tone_uses_the_git_change_roles() {
        for (change, role, letter) in [
            (GitChange::Added, ColorRole::GitAdded, "A"),
            (GitChange::Untracked, ColorRole::GitAdded, "?"),
            (GitChange::Modified, ColorRole::GitModified, "M"),
            (GitChange::Renamed, ColorRole::GitRenamed, "R"),
            (GitChange::Copied, ColorRole::GitRenamed, "C"),
            (GitChange::TypeChanged, ColorRole::GitModified, "T"),
            (GitChange::Deleted, ColorRole::GitDeleted, "D"),
            (GitChange::Unmerged, ColorRole::GitConflict, "U"),
            (GitChange::Unchanged, ColorRole::Body, "M"),
        ] {
            assert_eq!(tone(change), role, "{change:?}");
            assert_eq!(code(change), letter, "{change:?}");
        }
    }

    #[test]
    fn byte_paths_remain_distinct_even_when_display_is_lossy() {
        let make = |byte| GitPathStatus {
            path: GitPath::new(vec![b's', b'/', byte]).unwrap(),
            original_path: None,
            index: GitChange::Unchanged,
            worktree: GitChange::Untracked,
            conflicted: false,
            submodule: None,
            index_lines: None,
            worktree_lines: None,
        };
        let rows = rows(&[make(0xff), make(0xfe)], Group::Unstaged);
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].path.as_bytes(), rows[1].path.as_bytes());
    }
}
