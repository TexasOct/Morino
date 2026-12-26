//! Change paths folded into the same disclosure tree the Files pane teaches:
//! directories fold, files open their diff, and depth is the only indentation.

use std::collections::{BTreeMap, BTreeSet};

use morino_api::git::{GitChange, GitCommitFile, GitLineStats};

/// One visible line of the change tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeRow {
    /// Full path; the row's identity across refreshes and folds.
    pub key: String,
    /// Last path segment, the only label the row shows.
    pub name: String,
    pub depth: usize,
    /// Directories fold; files open a diff.
    pub directory: bool,
    pub expanded: bool,
    /// A file's status; a directory carries the dominant status of everything
    /// below it, so a folded folder still shows that it holds changes.
    pub change: Option<GitChange>,
    /// Index into the observed file list, so a press never re-scans by path.
    pub file: Option<usize>,
    /// Lines a working-tree file adds and removes; commit rows carry none. A
    /// directory sums its whole subtree, which is what a folded folder shows.
    pub lines: Option<GitLineStats>,
}

/// The path a row keys on: the repository-relative path, lossy but stable.
pub fn path(file: &GitCommitFile) -> String {
    String::from_utf8_lossy(file.path.as_bytes()).into_owned()
}

type Entry = (
    String,
    String,
    GitChange,
    Option<usize>,
    Option<GitLineStats>,
);

#[derive(Default)]
struct Node {
    directories: BTreeMap<String, Node>,
    files: Vec<Entry>,
}

/// Fold plain `(path, change, lines)` entries into rows.
#[cfg(test)]
pub fn rows_of(
    entries: impl IntoIterator<Item = (String, GitChange, Option<GitLineStats>)>,
    folded: &BTreeSet<String>,
) -> Vec<ChangeRow> {
    rows_inner(
        entries
            .into_iter()
            .map(|(path, change, lines)| (path, change, None, lines))
            .collect(),
        folded,
    )
}

/// Fold plain `(path, change, lines)` entries into rows with optional flat mode.
pub fn rows_of_with_mode(
    entries: impl IntoIterator<Item = (String, GitChange, Option<GitLineStats>)>,
    folded: &BTreeSet<String>,
    flat: bool,
) -> Vec<ChangeRow> {
    let items: Vec<_> = entries
        .into_iter()
        .enumerate()
        .map(|(index, (path, change, lines))| (path, change, Some(index), lines))
        .collect();
    if flat {
        return items
            .into_iter()
            .map(|(path, change, index, lines)| ChangeRow {
                key: path.clone(),
                name: path,
                depth: 0,
                directory: false,
                expanded: false,
                change: Some(change),
                file: index,
                lines,
            })
            .collect();
    }
    rows_inner(items, folded)
}

/// Fold `files` into rows with optional flat mode.
pub fn rows_with_mode(
    files: &[GitCommitFile],
    lines: &[Option<GitLineStats>],
    folded: &BTreeSet<String>,
    flat: bool,
) -> Vec<ChangeRow> {
    if flat {
        return files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let name = path(file);
                ChangeRow {
                    key: name.clone(),
                    name,
                    directory: false,
                    expanded: false,
                    depth: 0,
                    file: Some(index),
                    change: Some(file.change),
                    lines: lines.get(index).copied().flatten(),
                }
            })
            .collect();
    }
    rows_inner(
        files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                (
                    path(file),
                    file.change,
                    Some(index),
                    lines.get(index).copied().flatten(),
                )
            })
            .collect(),
        folded,
    )
}

fn rows_inner(
    entries: Vec<(String, GitChange, Option<usize>, Option<GitLineStats>)>,
    folded: &BTreeSet<String>,
) -> Vec<ChangeRow> {
    let mut root = Node::default();
    for (path, change, index, lines) in entries {
        let mut node = &mut root;
        let mut prefix = String::new();
        let segments = path.split('/').map(str::to_owned).collect::<Vec<_>>();
        let last = segments.len().saturating_sub(1);
        for (position, segment) in segments.into_iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&segment);
            if position == last {
                node.files
                    .push((segment, prefix.clone(), change, index, lines));
            } else {
                node = node.directories.entry(segment).or_default();
            }
        }
    }
    let mut out = Vec::new();
    append(&root, "", 0, folded, &mut out);
    out
}

fn append(
    node: &Node,
    prefix: &str,
    depth: usize,
    folded: &BTreeSet<String>,
    out: &mut Vec<ChangeRow>,
) {
    for (name, child) in &node.directories {
        let mut display = name.clone();
        let mut child = child;
        let mut key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        while !folded.contains(&key) && child.files.is_empty() && child.directories.len() == 1 {
            let Some((name, next)) = child.directories.first_key_value() else {
                break;
            };
            key.push('/');
            key.push_str(name);
            display.push('/');
            display.push_str(name);
            child = next;
        }
        let expanded = !folded.contains(&key);
        let (change, lines) = totals(child);
        out.push(ChangeRow {
            key: key.clone(),
            name: display,
            depth,
            directory: true,
            expanded,
            change,
            file: None,
            lines,
        });
        if expanded {
            append(child, &key, depth + 1, folded, out);
        }
    }
    for (name, key, change, index, lines) in &node.files {
        out.push(ChangeRow {
            key: key.clone(),
            name: name.clone(),
            depth,
            directory: false,
            expanded: false,
            change: Some(*change),
            file: *index,
            lines: *lines,
        });
    }
}

fn totals(node: &Node) -> (Option<GitChange>, Option<GitLineStats>) {
    let mut changes = Vec::new();
    let mut added = 0;
    let mut removed = 0;
    let mut measured = false;
    let mut walk = |node: &Node| {
        for (_, _, change, _, lines) in &node.files {
            changes.push(*change);
            if let Some(lines) = lines {
                measured = true;
                added += lines.added;
                removed += lines.removed;
            }
        }
    };
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        walk(node);
        stack.extend(node.directories.values());
    }
    let lines = measured.then_some(GitLineStats { added, removed });
    (dominant(&changes), lines)
}

fn dominant(changes: &[GitChange]) -> Option<GitChange> {
    let rank = |change: GitChange| match change {
        GitChange::Unmerged => 6,
        GitChange::Deleted => 5,
        GitChange::Renamed | GitChange::Copied | GitChange::TypeChanged => 4,
        GitChange::Added | GitChange::Untracked => 3,
        GitChange::Modified => 2,
        GitChange::Unchanged => 1,
    };
    changes.iter().copied().max_by_key(|change| rank(*change))
}

#[cfg(test)]
mod tests {
    use morino_api::git::GitPath;

    use super::*;

    fn file(path: &str) -> GitCommitFile {
        GitCommitFile {
            path: GitPath::new(path).expect("path"),
            original_path: None,
            change: GitChange::Modified,
            old_mode: String::new(),
            new_mode: String::new(),
            old_oid: String::new(),
            new_oid: String::new(),
        }
    }

    fn rows(files: &[GitCommitFile], folded: &BTreeSet<String>) -> Vec<ChangeRow> {
        rows_with_mode(files, &[], folded, false)
    }

    #[test]
    fn directories_fold_into_one_row_and_hide_their_children() {
        let files = vec![
            file("src/view/git.rs"),
            file("src/view/files.rs"),
            file("README.md"),
        ];
        let open = rows(&files, &BTreeSet::new());
        let labels = open
            .iter()
            .map(|row| (row.depth, row.name.as_str(), row.directory))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec![
                (0, "src/view", true),
                (1, "git.rs", false),
                (1, "files.rs", false),
                (0, "README.md", false),
            ]
        );

        let folded = rows(&files, &BTreeSet::from(["src/view".to_owned()]));
        assert_eq!(folded.len(), 2);
        assert!(
            folded
                .iter()
                .any(|row| row.key == "src/view" && !row.expanded)
        );
        assert!(!folded.iter().any(|row| row.name.ends_with(".rs")));
    }

    #[test]
    fn a_file_row_keeps_its_index_and_status() {
        let files = vec![file("src/lib.rs"), file("README.md")];
        let rows = rows(&files, &BTreeSet::new());
        let readme = rows
            .iter()
            .find(|row| row.name == "README.md")
            .expect("row");
        assert_eq!(readme.file, Some(1));
        assert_eq!(readme.change, Some(GitChange::Modified));
        assert_eq!(readme.depth, 0);
    }

    #[test]
    fn a_folder_carries_the_dominant_status_and_sums_its_hidden_lines() {
        let entries = vec![
            (
                "src/a.rs".to_owned(),
                GitChange::Modified,
                Some(stats(3, 1)),
            ),
            (
                "src/nested/b.rs".to_owned(),
                GitChange::Deleted,
                Some(stats(0, 8)),
            ),
            ("docs/c.rs".to_owned(), GitChange::Added, Some(stats(5, 0))),
        ];
        let open = rows_of(entries.clone(), &BTreeSet::new());
        let folder = |rows: &[ChangeRow], name: &str| {
            rows.iter()
                .find(|row| row.directory && row.name == name)
                .cloned()
                .unwrap_or_else(|| panic!("missing folder {name}"))
        };
        assert_eq!(folder(&open, "src").change, Some(GitChange::Deleted));
        assert_eq!(
            folder(&open, "src").lines,
            Some(GitLineStats {
                added: 3,
                removed: 9
            })
        );
        assert_eq!(folder(&open, "docs").change, Some(GitChange::Added));

        let folded = rows_of(
            entries,
            &BTreeSet::from(["src".to_owned(), "src/nested".to_owned()]),
        );
        let src = folder(&folded, "src");
        assert!(!src.expanded);
        assert_eq!(
            src.lines,
            Some(GitLineStats {
                added: 3,
                removed: 9
            })
        );
        assert!(!folded.iter().any(|row| row.key.starts_with("src/")));
    }

    fn stats(added: u64, removed: u64) -> GitLineStats {
        GitLineStats { added, removed }
    }
}
