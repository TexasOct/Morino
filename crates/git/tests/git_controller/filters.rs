use std::process::Command;

use octarium_api::{
    ErrorCode,
    git::{GitGraphFilter, GitGraphQuery, GitIdentity},
};
use octarium_git::GitCancellation;

use super::support::{Repository, path};

fn commit(repo: &Repository, message: &str, name: &str, email: &str, at: i64) {
    let date = format!("@{at} +0000");
    let output = Command::new("git")
        .current_dir(&repo.root)
        .args(["commit", "--allow-empty", "-m", message])
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_text(repo: &Repository, args: &[&str]) -> String {
    let out = super::support::git(&repo.root, args);
    String::from_utf8_lossy(&out).trim().to_owned()
}

fn query(
    filter: GitGraphFilter,
    cursor: Option<octarium_api::git::GitGraphCursor>,
) -> GitGraphQuery {
    GitGraphQuery {
        filter,
        limit: 10,
        cursor,
        topology: false,
    }
}

#[test]
fn structured_graph_filters_separate_authors_paths_dates_and_tags() {
    let repo = Repository::new();
    let t0 = 1_700_000_000_i64;
    repo.write("src/a.txt", "a1\n");
    super::support::git(&repo.root, &["add", "."]);
    commit(&repo, "first", "Same Name", "a@example.invalid", t0);
    repo.write("docs/b.md", "b\n");
    super::support::git(&repo.root, &["add", "."]);
    commit(
        &repo,
        "second",
        "Same Name",
        "b@example.invalid",
        t0 + 86_400,
    );
    super::support::git(&repo.root, &["tag", "light"]);
    super::support::git(&repo.root, &["tag", "-a", "annotated", "-m", "release"]);
    let blob = git_text(&repo, &["rev-parse", "HEAD:docs/b.md"]);
    super::support::git(&repo.root, &["tag", "blobby", &blob]);
    repo.write("src/a.txt", "a2\n");
    super::support::git(&repo.root, &["add", "."]);
    commit(
        &repo,
        "third",
        "Other",
        "other@example.invalid",
        t0 + 3 * 86_400,
    );

    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let graph = |filter: GitGraphFilter| {
        controller
            .graph(&query(filter, None), &cancel)
            .unwrap()
            .value
    };
    let subjects = |filter: GitGraphFilter| {
        graph(filter)
            .commits
            .iter()
            .map(|commit| commit.subject.clone())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        subjects(GitGraphFilter::default()),
        ["third", "second", "first"]
    );
    assert_eq!(
        subjects(GitGraphFilter {
            author: Some(GitIdentity {
                name: "Same Name".into(),
                email: "a@example.invalid".into(),
            }),
            ..Default::default()
        }),
        ["first"]
    );
    assert_eq!(
        subjects(GitGraphFilter {
            author: Some(GitIdentity {
                name: "Same Name".into(),
                email: "b@example.invalid".into(),
            }),
            ..Default::default()
        }),
        ["second"]
    );
    assert!(
        subjects(GitGraphFilter {
            author: Some(GitIdentity {
                name: "Same Name".into(),
                email: "other@example.invalid".into(),
            }),
            ..Default::default()
        })
        .is_empty()
    );
    assert_eq!(
        subjects(GitGraphFilter {
            path: Some(path("src/a.txt")),
            ..Default::default()
        }),
        ["third", "first"]
    );
    assert_eq!(
        subjects(GitGraphFilter {
            path: Some(path("src")),
            path_directory: true,
            ..Default::default()
        }),
        ["third", "first"]
    );
    // Half-open range: the lower boundary is included, the upper excluded.
    assert_eq!(
        subjects(GitGraphFilter {
            since: Some(t0 + 86_400),
            until: Some(t0 + 2 * 86_400),
            ..Default::default()
        }),
        ["second"]
    );
    assert_eq!(
        subjects(GitGraphFilter {
            tag: Some("refs/tags/light".into()),
            ..Default::default()
        }),
        ["second", "first"]
    );
    assert_eq!(
        subjects(GitGraphFilter {
            tag: Some("refs/tags/annotated".into()),
            ..Default::default()
        }),
        ["second", "first"]
    );
    let tags = graph(GitGraphFilter::default()).tags;
    let light = tags
        .iter()
        .find(|tag| tag.reference == "refs/tags/light")
        .unwrap();
    assert!(!light.annotated && light.target.is_some());
    let annotated = tags
        .iter()
        .find(|tag| tag.reference == "refs/tags/annotated")
        .unwrap();
    assert!(annotated.annotated && annotated.target == light.target);
    let blobby = tags
        .iter()
        .find(|tag| tag.reference == "refs/tags/blobby")
        .unwrap();
    assert!(blobby.target.is_none());
    let authors = graph(GitGraphFilter::default()).authors;
    assert!(authors.contains(&GitIdentity {
        name: "Same Name".into(),
        email: "a@example.invalid".into()
    }));
    assert!(authors.contains(&GitIdentity {
        name: "Same Name".into(),
        email: "b@example.invalid".into()
    }));

    for missing in ["refs/tags/nope", "refs/tags/blobby", "refs/heads/main"] {
        let error = controller
            .graph(
                &query(
                    GitGraphFilter {
                        tag: Some(missing.into()),
                        ..Default::default()
                    },
                    None,
                ),
                &cancel,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{missing}");
    }
}

#[test]
fn filter_cursor_binds_the_filter_and_pages_filtered_results() {
    let repo = Repository::new();
    let t0 = 1_700_000_000_i64;
    for (index, (name, email)) in [
        ("Same", "a@example.invalid"),
        ("Other", "c@example.invalid"),
        ("Same", "a@example.invalid"),
        ("Other", "c@example.invalid"),
    ]
    .into_iter()
    .enumerate()
    {
        commit(
            &repo,
            &format!("commit {index}"),
            name,
            email,
            t0 + index as i64,
        );
    }
    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let author = GitIdentity {
        name: "Same".into(),
        email: "a@example.invalid".into(),
    };
    let filter = GitGraphFilter {
        author: Some(author.clone()),
        ..Default::default()
    };
    let mut request = query(filter.clone(), None);
    request.limit = 1;
    let first = controller.graph(&request, &cancel).unwrap().value;
    assert_eq!(
        first
            .commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["commit 2"]
    );
    let cursor = first.next.clone().expect("second filtered commit remains");
    assert_eq!(cursor.tips, first.next.as_ref().unwrap().tips);
    let second = controller
        .graph(
            &GitGraphQuery {
                cursor: Some(cursor.clone()),
                ..request.clone()
            },
            &cancel,
        )
        .unwrap()
        .value;
    assert_eq!(
        second
            .commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["commit 0"]
    );
    assert!(second.next.is_none());
    // Reusing a cursor under a different filter is refused.
    let changed = GitGraphQuery {
        filter: GitGraphFilter {
            author: Some(GitIdentity {
                name: "Other".into(),
                email: "c@example.invalid".into(),
            }),
            ..filter.clone()
        },
        cursor: Some(cursor),
        ..request
    };
    assert_eq!(
        controller.graph(&changed, &cancel).unwrap_err().code,
        ErrorCode::Rejected
    );
}
