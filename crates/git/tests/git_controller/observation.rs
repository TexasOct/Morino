use octarium_api::{
    error::ErrorCode,
    git::{GitChange, GitCommitTarget, GitGraphFilter, GitGraphQuery, GitMutation},
};
use octarium_git::GitCancellation;

use super::support::{Repository, controller, git, path};

#[test]
fn observes_overlapping_layers_and_reads_leave_index_and_refs_unchanged() {
    let repo = Repository::committed();
    repo.write("tracked.txt", "staged\n");
    git(&repo.root, &["add", "tracked.txt"]);
    repo.write("tracked.txt", "unstaged\n");
    repo.write("untracked \n\t雪.txt", "new\n");
    repo.write(".gitignore", "ignored\n");
    repo.write("ignored", "not a change\n");
    let index = std::fs::read(repo.root.join(".git/index")).unwrap();
    let refs = git(&repo.root, &["show-ref"]);
    let controller = repo.controller();
    let snapshot = controller.observe(&GitCancellation::default()).unwrap();
    assert_eq!(snapshot.workspace, *controller.workspace());
    assert_eq!(snapshot.repository.worktree_root, repo.root);
    assert_eq!(snapshot.value.status.head.branch.as_deref(), Some("main"));
    let entry = snapshot
        .value
        .status
        .paths
        .iter()
        .find(|entry| entry.path == path("tracked.txt"))
        .unwrap();
    assert_eq!(entry.index, GitChange::Modified);
    assert_eq!(entry.worktree, GitChange::Modified);
    assert!(
        snapshot
            .value
            .status
            .paths
            .iter()
            .any(|entry| entry.path == path("untracked \n\t雪.txt"))
    );
    assert!(
        !snapshot
            .value
            .status
            .paths
            .iter()
            .any(|entry| entry.path == path("ignored"))
    );
    assert_eq!(snapshot.value.log.len(), 1);
    assert_eq!(
        snapshot.value.log[0].oid,
        snapshot.value.status.head.oid.clone().unwrap()
    );
    assert_eq!(snapshot.value.log[0].subject, "initial");
    assert!(snapshot.value.log[0].parents.is_empty());
    assert_eq!(snapshot.value.branches.len(), 1);
    assert_eq!(snapshot.value.worktrees.len(), 1);
    assert!(snapshot.value.remotes.is_empty());
    assert_eq!(std::fs::read(repo.root.join(".git/index")).unwrap(), index);
    assert_eq!(git(&repo.root, &["show-ref"]), refs);
    assert!(
        controller
            .status(&GitCancellation::default())
            .unwrap()
            .revision
            > snapshot.revision
    );
}

#[test]
fn graph_pages_and_searches_beyond_the_sidebar_head() {
    let repo = Repository::committed();
    git(&repo.root, &["switch", "-c", "feature"]);
    git(
        &repo.root,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "leaf",
            "-m",
            "Body [Literal]",
        ],
    );
    git(&repo.root, &["switch", "main"]);
    git(&repo.root, &["commit", "--allow-empty", "-m", "main-only"]);
    let controller = repo.controller();
    let read = |filter, cursor| {
        controller.graph(
            &GitGraphQuery {
                filter,
                limit: 1,
                cursor,
                topology: false,
            },
            &GitCancellation::default(),
        )
    };
    let filter = GitGraphFilter::default();
    let mut cursor = None;
    let mut subjects = Vec::new();
    loop {
        let page = read(filter.clone(), cursor).unwrap().value;
        subjects.extend(page.commits.into_iter().map(|c| c.subject));
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
        assert!(subjects.len() < 4, "cursor must make progress");
    }
    subjects.sort();
    assert_eq!(subjects, ["initial", "leaf", "main-only"]);
    assert!(
        !controller
            .observe(&GitCancellation::default())
            .unwrap()
            .value
            .log
            .iter()
            .any(|c| c.subject == "leaf")
    );
    let searched = read(
        GitGraphFilter {
            search: Some("[LITERAL]".into()),
            ..filter.clone()
        },
        None,
    )
    .unwrap();
    let [commit] = searched.value.commits.as_slice() else {
        panic!("expected one literal body match")
    };
    assert_eq!(commit.subject, "leaf");
    let target = GitCommitTarget {
        commit: commit.clone(),
        range_base: None,
        service: searched.service,
        workspace: searched.workspace,
        repository: searched.repository,
    };
    assert_eq!(
        controller
            .commit_changes(&target, &GitCancellation::default())
            .unwrap()
            .value
            .commit,
        target.commit
    );

    let branch = GitGraphFilter {
        branch: Some("refs/heads/main".into()),
        first_parent: true,
        ..filter
    };
    let before = read(branch.clone(), None).unwrap();
    assert_eq!(before.value.commits[0].subject, "main-only");
    git(&repo.root, &["merge", "--no-ff", "feature", "-m", "merge"]);
    assert_eq!(
        read(branch.clone(), before.value.next).unwrap_err().code,
        ErrorCode::Rejected
    );
    let page = read(branch.clone(), None).unwrap().value;
    assert_eq!(page.commits[0].parents.len(), 2);
    assert_eq!(
        read(branch, page.next).unwrap().value.commits[0].subject,
        "main-only"
    );
}

#[test]
fn topology_infers_nested_branch_and_uses_its_merge_base_for_a_range_diff() {
    let repo = Repository::committed();
    git(&repo.root, &["switch", "-c", "feature"]);
    git(
        &repo.root,
        &["commit", "--allow-empty", "-m", "feature base"],
    );
    git(&repo.root, &["switch", "-c", "nested"]);
    repo.write("one", "first\n");
    git(&repo.root, &["add", "one"]);
    git(&repo.root, &["commit", "-m", "first change"]);
    repo.write("two", "second\n");
    git(&repo.root, &["add", "two"]);
    git(&repo.root, &["commit", "-m", "second change"]);
    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let page = controller
        .graph(
            &GitGraphQuery {
                filter: GitGraphFilter::default(),
                limit: 100,
                cursor: None,
                topology: true,
            },
            &cancel,
        )
        .unwrap();
    let topology = page.value.topology.unwrap();
    assert_eq!(topology.baseline.as_deref(), Some("refs/heads/main"));
    let nested = topology
        .nodes
        .into_iter()
        .find(|n| n.branch.reference == "refs/heads/nested")
        .unwrap();
    assert_eq!(nested.parent.as_deref(), Some("refs/heads/feature"));
    assert_eq!((nested.ahead, nested.behind), (Some(2), Some(0)));
    let base = nested.base.unwrap();
    assert_eq!(base.subject, "feature base");
    let target = GitCommitTarget {
        service: page.service,
        workspace: page.workspace,
        repository: page.repository,
        commit: nested.tip,
        range_base: Some(base.oid.clone()),
    };
    let manifest = controller.commit_changes(&target, &cancel).unwrap().value;
    assert_eq!(
        manifest
            .files
            .iter()
            .map(|f| f.path.as_bytes())
            .collect::<Vec<_>>(),
        [b"one", b"two"]
    );
    let diff = controller
        .commit_diff(&target, &manifest.files[0], &cancel)
        .unwrap()
        .value;
    assert_eq!(diff.base, Some(base.oid));
    assert!(
        matches!(diff.content, octarium_api::git::GitDiffContent::Sides { after, .. } if after == "first\n")
    );
}

#[test]
fn topology_uses_remote_default_and_reports_linked_worktree_by_full_ref() {
    let repo = Repository::committed();
    let linked = tempfile::tempdir().unwrap();
    let checkout = linked.path().join("checkout");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "-b",
            "feature",
            checkout.to_str().unwrap(),
        ],
    );
    git(
        &repo.root,
        &["update-ref", "refs/remotes/origin/trunk", "HEAD"],
    );
    git(
        &repo.root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    let controller = repo.controller();
    let graph = controller
        .graph(
            &GitGraphQuery {
                filter: GitGraphFilter::default(),
                limit: 10,
                cursor: None,
                topology: true,
            },
            &GitCancellation::default(),
        )
        .unwrap();
    let topology = graph.value.topology.unwrap();
    assert_eq!(
        topology.baseline.as_deref(),
        Some("refs/remotes/origin/trunk")
    );
    assert!(topology.worktrees.iter().any(|worktree| {
        worktree.branch.as_deref() == Some("refs/heads/feature")
            && worktree.exists
            && !worktree.main
            && worktree.path == checkout.canonicalize().unwrap()
    }));
}

#[test]
fn graph_handles_unborn_and_detached_head() {
    let repo = Repository::new();
    let controller = repo.controller();
    let graph = || {
        controller
            .graph(
                &GitGraphQuery {
                    filter: GitGraphFilter::default(),
                    limit: 10,
                    cursor: None,
                    topology: false,
                },
                &GitCancellation::default(),
            )
            .unwrap()
            .value
    };
    assert!(graph().commits.is_empty());
    git(&repo.root, &["commit", "--allow-empty", "-m", "root"]);
    git(&repo.root, &["switch", "--detach"]);
    git(&repo.root, &["commit", "--allow-empty", "-m", "detached"]);
    let page = graph();
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["detached", "root"]
    );
    assert!(page.next.is_none());
}

#[test]
fn local_log_is_bounded_and_keeps_real_subjects_and_parent_edges() {
    let repo = Repository::committed();
    for n in 0..102 {
        git(
            &repo.root,
            &["commit", "--allow-empty", "-m", &format!("change {n} · 雪")],
        );
    }
    let snapshot = repo
        .controller()
        .observe(&GitCancellation::default())
        .unwrap();
    let log = &snapshot.value.log;
    assert_eq!(log.len(), 100);
    assert_eq!(log[0].subject, "change 101 · 雪");
    assert_eq!(log[99].subject, "change 2 · 雪");
    assert_eq!(log[0].parents, vec![log[1].oid.clone()]);
    assert_eq!(log[0].oid, snapshot.value.status.head.oid.clone().unwrap());
    assert!(!repo.root.join(".git/FETCH_HEAD").exists());

    let page2 = repo
        .controller()
        .observe_log_range(&GitCancellation::default(), 50, 25)
        .unwrap();
    assert_eq!(page2.value.log.len(), 25);
    assert_eq!(page2.value.log[0], log[50]);
    assert_eq!(page2.value.log[24], log[74]);

    let beyond = repo
        .controller()
        .observe_log_range(&GitCancellation::default(), 500, 25)
        .unwrap();
    assert!(beyond.value.log.is_empty());
}

#[test]
fn unborn_stage_and_unstage_preserve_working_bytes_and_handle_literal_paths() {
    let repo = Repository::new();
    let names = ["-option", ":(glob)*.txt", "line\n雪.txt"];
    for name in names {
        repo.write(name, "unsaved on disk\n");
    }
    let controller = repo.controller();
    let initial = controller.status(&GitCancellation::default()).unwrap();
    assert!(initial.value.head.oid.is_none());
    assert_eq!(initial.value.head.branch.as_deref(), Some("main"));
    assert!(
        controller
            .observe(&GitCancellation::default())
            .unwrap()
            .value
            .log
            .is_empty()
    );
    let paths: Vec<_> = names.into_iter().map(path).collect();
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: paths.clone(),
        },
    );
    assert!(
        controller
            .status(&GitCancellation::default())
            .unwrap()
            .value
            .paths
            .iter()
            .all(|entry| entry.index == GitChange::Added)
    );
    repo.mutate(&controller, GitMutation::Unstage { paths });
    assert!(git(&repo.root, &["ls-files", "-z"]).is_empty());
    for name in names {
        assert_eq!(
            std::fs::read_to_string(repo.root.join(name)).unwrap(),
            "unsaved on disk\n"
        );
    }
}

#[test]
fn tracked_stage_unstage_rename_and_delete_are_separate_from_disk_state() {
    let repo = Repository::committed();
    let controller = repo.controller();
    repo.write("tracked.txt", "changed\n");
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("tracked.txt")],
        },
    );
    let staged = controller
        .status(&GitCancellation::default())
        .unwrap()
        .value;
    assert_eq!(staged.paths[0].index, GitChange::Modified);
    assert_eq!(staged.paths[0].worktree, GitChange::Unchanged);
    repo.mutate(
        &controller,
        GitMutation::Unstage {
            paths: vec![path("tracked.txt")],
        },
    );
    assert_eq!(git(&repo.root, &["show", ":tracked.txt"]), b"base\n");
    assert_eq!(
        std::fs::read(repo.root.join("tracked.txt")).unwrap(),
        b"changed\n"
    );
    // Start a fresh rename from the original bytes.
    repo.write("tracked.txt", "base\n");
    git(&repo.root, &["mv", "tracked.txt", "renamed \n.txt"]);
    let status = controller
        .status(&GitCancellation::default())
        .unwrap()
        .value;
    assert_eq!(status.paths[0].path, path("renamed \n.txt"));
    assert_eq!(status.paths[0].original_path, Some(path("tracked.txt")));
    assert_eq!(status.paths[0].index, GitChange::Renamed);
    repo.write("renamed \n.txt", "base\nx\n");
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("renamed \n.txt")],
        },
    );
    assert_eq!(git(&repo.root, &["show", ":renamed \n.txt"]), b"base\nx\n");
    repo.mutate(
        &controller,
        GitMutation::Unstage {
            paths: vec![path("renamed \n.txt")],
        },
    );
    assert!(repo.root.join("renamed \n.txt").exists());
    let status = controller
        .status(&GitCancellation::default())
        .unwrap()
        .value;
    assert!(
        status
            .paths
            .iter()
            .any(|entry| entry.path == path("tracked.txt") && entry.worktree == GitChange::Deleted)
    );
}

#[test]
fn subtree_observation_keeps_repository_metadata_but_rejects_outside_mutations() {
    let repo = Repository::committed();
    repo.write("sub/inside.txt", "inside");
    repo.write("outside.txt", "outside");
    let controller = controller(&repo.root.join("sub"));
    let status = controller.status(&GitCancellation::default()).unwrap();
    assert_eq!(status.value.head.branch.as_deref(), Some("main"));
    assert_eq!(status.value.paths.len(), 1);
    assert_eq!(status.value.paths[0].path, path("sub/inside.txt"));
    assert_eq!(
        controller
            .mutate(
                GitMutation::Stage {
                    paths: vec![path("outside.txt")]
                },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("sub/inside.txt")],
        },
    );
    assert_eq!(git(&repo.root, &["ls-files", "outside.txt"]), b"");
}

#[test]
fn remote_query_preserves_multiple_urls_and_does_not_fetch() {
    let repo = Repository::committed();
    git(
        &repo.root,
        &[
            "config",
            "--add",
            "remote.origin.url",
            "https://example.invalid/one",
        ],
    );
    git(
        &repo.root,
        &[
            "config",
            "--add",
            "remote.origin.url",
            "ssh://example.invalid/two",
        ],
    );
    git(
        &repo.root,
        &[
            "config",
            "--add",
            "remote.origin.pushurl",
            "ssh://example.invalid/push",
        ],
    );
    git(
        &repo.root,
        &["config", "remote.other.url", "../local-other"],
    );
    git(
        &repo.root,
        &[
            "config",
            "remote.empty.fetch",
            "+refs/heads/*:refs/remotes/empty/*",
        ],
    );
    let controller = repo.controller();
    let remotes = controller
        .remotes(&GitCancellation::default())
        .unwrap()
        .value;
    assert_eq!(remotes.len(), 3);
    let origin = remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .unwrap();
    assert_eq!(
        origin.fetch_urls,
        ["https://example.invalid/one", "ssh://example.invalid/two"]
    );
    assert_eq!(origin.push_urls, ["ssh://example.invalid/push"]);
    let other = remotes
        .iter()
        .find(|remote| remote.name == "other")
        .unwrap();
    assert_eq!(other.push_urls, other.fetch_urls);
    assert!(!repo.root.join(".git/FETCH_HEAD").exists());
}

#[test]
fn conflict_dimensions_are_not_flattened() {
    let repo = Repository::committed();
    git(&repo.root, &["switch", "-c", "other"]);
    repo.write("tracked.txt", "other\n");
    git(&repo.root, &["commit", "-am", "other"]);
    git(&repo.root, &["switch", "main"]);
    repo.write("tracked.txt", "main\n");
    git(&repo.root, &["commit", "-am", "main"]);
    let output = std::process::Command::new("git")
        .current_dir(&repo.root)
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let status = repo
        .controller()
        .status(&GitCancellation::default())
        .unwrap()
        .value;
    assert!(status.paths[0].conflicted);
    assert_eq!(status.paths[0].index, GitChange::Unmerged);
}

#[test]
fn escaping_paths_are_rejected_at_the_api_boundary() {
    assert!(octarium_api::git::GitPath::new(Vec::new()).is_err());
    for bytes in [b"../x".as_slice(), b"/absolute", b"a//b", b"a\0b", b"a/./b"] {
        assert!(octarium_api::git::GitPath::new(bytes.to_vec()).is_err());
    }
    assert_eq!(
        octarium_api::git::GitPath::new(b"bad-\xff".to_vec())
            .unwrap()
            .as_bytes(),
        b"bad-\xff"
    );
}

#[test]
fn topology_returns_first_parent_timelines_for_baseline_and_merged_branches() {
    let repo = Repository::committed();
    git(&repo.root, &["commit", "--allow-empty", "-m", "second"]);
    git(&repo.root, &["commit", "--allow-empty", "-m", "third"]);
    git(&repo.root, &["switch", "-c", "merged"]);
    git(
        &repo.root,
        &["commit", "--allow-empty", "-m", "branch work"],
    );
    git(&repo.root, &["switch", "main"]);
    git(
        &repo.root,
        &["merge", "--no-ff", "merged", "-m", "merge branch"],
    );
    let controller = repo.controller();
    let graph = controller
        .graph(
            &GitGraphQuery {
                filter: GitGraphFilter::default(),
                limit: 10,
                cursor: None,
                topology: true,
            },
            &GitCancellation::default(),
        )
        .unwrap();
    let topology = graph.value.topology.unwrap();
    let baseline = topology
        .nodes
        .iter()
        .find(|node| node.branch.reference == "refs/heads/main")
        .unwrap();
    // The baseline is a real linear history, not a single tip row.
    assert_eq!(
        baseline
            .commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        ["merge branch", "third", "second", "initial"]
    );
    assert!(baseline.base.is_none());

    let merged = topology
        .nodes
        .iter()
        .find(|node| node.branch.reference == "refs/heads/merged")
        .unwrap();
    assert_eq!(merged.parent.as_deref(), Some("refs/heads/main"));
    assert_eq!(merged.ahead, Some(0));
    assert!(merged.behind.is_some_and(|behind| behind > 0));
    // The merged branch keeps its own first-parent history; its tip is not a fork.
    assert_eq!(
        merged
            .commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        ["branch work", "third", "second", "initial"]
    );
}

#[test]
fn topology_marks_unrelated_branches_without_a_parent_and_pages_first_parent_history() {
    let repo = Repository::committed();
    for subject in ["second", "third", "fourth"] {
        git(&repo.root, &["commit", "--allow-empty", "-m", subject]);
    }
    git(&repo.root, &["switch", "--orphan", "orphan"]);
    git(
        &repo.root,
        &["commit", "--allow-empty", "-m", "orphan root"],
    );
    let controller = repo.controller();
    let graph = |query: &GitGraphQuery| {
        controller
            .graph(query, &GitCancellation::default())
            .unwrap()
            .value
    };
    let page = graph(&GitGraphQuery {
        filter: GitGraphFilter::default(),
        limit: 10,
        cursor: None,
        topology: true,
    });
    let topology = page.topology.unwrap();
    let orphan = topology
        .nodes
        .iter()
        .find(|node| node.branch.reference == "refs/heads/orphan")
        .unwrap();
    assert!(orphan.parent.is_none());
    assert!(orphan.base.is_none());
    assert_eq!(orphan.ahead, None);
    assert_eq!(orphan.behind, None);
    assert_eq!(
        orphan
            .commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        ["orphan root"]
    );

    // The same first-parent query the timeline uses pages older ancestors.
    let filter = GitGraphFilter {
        branch: Some("refs/heads/main".into()),
        search: None,
        first_parent: true,
        ..Default::default()
    };
    let first = graph(&GitGraphQuery {
        filter: filter.clone(),
        limit: 2,
        cursor: None,
        topology: false,
    });
    assert_eq!(
        first
            .commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        ["fourth", "third"]
    );
    let cursor = first.next.expect("more first-parent ancestors");
    let next = graph(&GitGraphQuery {
        filter,
        limit: 2,
        cursor: Some(cursor),
        topology: false,
    });
    assert_eq!(
        next.commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        ["second", "initial"]
    );
    assert!(next.next.is_none());
}
