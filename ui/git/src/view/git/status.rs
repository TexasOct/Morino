//! Pure presentation projection of independent index and worktree states.
use octarium_api::git::{GitChange, GitLineStats, GitPath, GitPathStatus};
use octarium_i18n::message::MessageId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Conflicts,
    Unstaged,
    Staged,
}
impl Group {
    pub(super) const ALL: [Self; 3] = [Self::Conflicts, Self::Unstaged, Self::Staged];

    pub(super) fn title(self) -> MessageId {
        match self {
            Self::Conflicts => MessageId::GitConflicts,
            Self::Unstaged => MessageId::GitUnstaged,
            Self::Staged => MessageId::GitStaged,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Row {
    pub path: GitPath,
    pub original_path: Option<GitPath>,
    pub change: GitChange,
    /// Lines the group's own side of the change adds and removes.
    pub lines: Option<GitLineStats>,
}

pub(super) fn rows(paths: &[GitPathStatus], group: Group) -> Vec<Row> {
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

pub(super) fn change_label(change: GitChange) -> MessageId {
    match change {
        GitChange::Added => MessageId::GitAdded,
        GitChange::Deleted => MessageId::GitDeleted,
        GitChange::Renamed => MessageId::GitRenamed,
        GitChange::Copied => MessageId::GitCopied,
        GitChange::TypeChanged => MessageId::GitTypeChanged,
        GitChange::Unmerged => MessageId::GitConflict,
        GitChange::Untracked => MessageId::GitUntracked,
        GitChange::Unchanged | GitChange::Modified => MessageId::GitModified,
    }
}

pub(super) fn code(change: GitChange) -> &'static str {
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

/// Role that tints a changed file's name. Colour carries the status on the row
/// itself; the accessible label still states it in words. Git keeps its own
/// tints so a tree of changes never reads as a wall of status warnings.
pub(super) fn tone(change: GitChange) -> octarium_ui_kit::style::ColorRole {
    use octarium_ui_kit::style::ColorRole;
    match change {
        GitChange::Added | GitChange::Untracked => ColorRole::GitAdded,
        GitChange::Deleted => ColorRole::GitDeleted,
        GitChange::Unmerged => ColorRole::GitConflict,
        GitChange::Renamed | GitChange::Copied => ColorRole::GitRenamed,
        GitChange::Modified | GitChange::TypeChanged => ColorRole::GitModified,
        GitChange::Unchanged => ColorRole::Body,
    }
}

#[test]
fn file_name_tone_uses_the_git_change_roles() {
    use octarium_ui_kit::style::ColorRole;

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

/// Display only: the original byte path remains the row identity.
#[cfg(test)]
pub(super) fn path_parts(path: &GitPath) -> (String, String) {
    let path = String::from_utf8_lossy(path.as_bytes());
    match path.rsplit_once('/') {
        Some((directory, name)) => (format!("{directory}/"), name.to_owned()),
        None => (String::new(), path.into_owned()),
    }
}
