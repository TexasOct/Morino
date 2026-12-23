use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use octarium_api::BackendId;
use octarium_domain::workspace::WorkspaceId;

use super::*;
use crate::TreeProjectionKind;

mod preferences;
mod replica;

fn scope(request: u64, incarnation: u64) -> FilesScope {
    FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("files-test").unwrap(),
            workspace: WorkspaceId::parse("files-a").unwrap(),
        },
        request,
        incarnation,
    }
}
fn node(path: &str, directory: bool) -> DirectoryEntry {
    DirectoryEntry {
        name: "equal caption".into(),
        relative_path: path.into(),
        is_directory: directory,
        is_symlink: false,
        size: Some(4),
        modified: None,
    }
}
fn intent(scope: &FilesScope, path: &str, action: FilesAction) -> FilesIntent {
    FilesIntent {
        scope: scope.clone(),
        key: TreeProjectionKey::Node(if path.is_empty() {
            FilesTreePath::Root
        } else {
            FilesTreePath::entry(path).unwrap()
        }),
        action,
    }
}
fn await_view(actor: &FileBrowser, predicate: impl Fn(&FilesView) -> bool) -> FilesView {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(view) = actor.take()
            && predicate(&view)
        {
            return view;
        }
        assert!(Instant::now() < deadline, "actor projection deadline");
        thread::yield_now();
    }
}
#[test]
fn production_actor_uses_shared_order_paths_disclosure_and_manual_directory_refresh() {
    let s = scope(1, 1);
    let fence = Arc::new(AtomicU64::new(1));
    let (calls, reads) = mpsc::channel();
    let actor = FileBrowser::spawn(s.clone(), "root".into(), fence, move |path| {
        calls.send(path.clone()).unwrap();
        Ok(if *path == FilesTreePath::Root {
            vec![node("z", false), node("b", true), node("a", true)]
        } else {
            vec![node(
                &format!("{}/child", path.as_relative_path().display()),
                false,
            )]
        })
    })
    .unwrap();
    let view = await_view(&actor, |v| {
        v.tree.as_ref().is_some_and(|r| r.children.len() == 3)
    });
    assert_eq!(
        reads.recv_timeout(Duration::from_secs(1)).unwrap(),
        FilesTreePath::Root
    );
    // Same display caption is deliberately not the path. Shared model is the ordering oracle.
    let mut shared = FilesTreeModel::new(s.workspace.workspace.clone(), "root", []);
    let load = shared.begin_root_load().unwrap();
    shared
        .apply_loaded(
            &load,
            vec![node("z", false), node("b", true), node("a", true)],
        )
        .unwrap();
    assert_eq!(view.tree, shared.projection());
    actor.submit(intent(&s, "b", FilesAction::Expand)).unwrap();
    let view = await_view(&actor, |v| {
        v.tree.as_ref().unwrap().children.iter().any(|r| {
            r.path == FilesTreePath::entry("b").unwrap()
                && r.children
                    .iter()
                    .any(|c| c.path == FilesTreePath::entry("b/child").unwrap())
        })
    });
    assert_eq!(
        reads.recv_timeout(Duration::from_secs(1)).unwrap(),
        FilesTreePath::entry("b").unwrap()
    );
    assert!(
        view.tree
            .unwrap()
            .children
            .iter()
            .any(|r| r.path == FilesTreePath::entry("a").unwrap() && !r.expanded)
    );
    actor.submit(intent(&s, "b", FilesAction::Refresh)).unwrap();
    assert_eq!(
        reads.recv_timeout(Duration::from_secs(1)).unwrap(),
        FilesTreePath::entry("b").unwrap()
    );
}
#[test]
fn collapse_while_reading_and_queued_refresh_fence_old_result_without_stalling_owner() {
    let s = scope(1, 1);
    let (entered, blocked) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    // Atomic counter keeps the injected production list closure Fn, like RemoteFiles.
    let count = AtomicU64::new(0);
    let actor = FileBrowser::spawn(
        s.clone(),
        "root".into(),
        Arc::new(AtomicU64::new(1)),
        move |path| {
            if *path == FilesTreePath::Root {
                return Ok(vec![node("dir", true)]);
            }
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                entered.send(()).unwrap();
                gate.recv().unwrap();
                return Ok(vec![node("dir/stale", false)]);
            }
            Ok(vec![node("dir/fresh", false)])
        },
    )
    .unwrap();
    await_view(&actor, |v| {
        v.tree.as_ref().is_some_and(|r| {
            r.children
                .first()
                .is_some_and(|r| r.path == FilesTreePath::entry("dir").unwrap())
        })
    });
    actor
        .submit(intent(&s, "dir", FilesAction::Expand))
        .unwrap();
    blocked.recv_timeout(Duration::from_secs(1)).unwrap();
    // Disclosure must publish before the blocked listing can return.
    actor
        .submit(intent(&s, "dir", FilesAction::Collapse))
        .unwrap();
    await_view(&actor, |v| {
        !v.tree.as_ref().unwrap().children[0].expanded && v.loading.is_none()
    });
    actor
        .submit(intent(&s, "dir", FilesAction::Expand))
        .unwrap();
    actor
        .submit(intent(&s, "dir", FilesAction::Refresh))
        .unwrap();
    release.send(()).unwrap();
    let view = await_view(&actor, |v| {
        v.tree.as_ref().unwrap().children[0]
            .children
            .iter()
            .any(|r| r.path == FilesTreePath::entry("dir/fresh").unwrap())
    });
    assert!(!format!("{:?}", view.tree).contains("dir/stale"));
}
#[test]
fn a_b_a_current_intent_and_incarnation_never_adopt_old_pending_read() {
    let s = scope(1, 1);
    let request = Arc::new(AtomicU64::new(1));
    let (entered, blocked) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    let old = FileBrowser::spawn(s.clone(), "old".into(), request.clone(), move |_| {
        entered.send(()).unwrap();
        gate.recv().unwrap();
        finished.send(()).unwrap();
        Ok(vec![node("old", false)])
    })
    .unwrap();
    blocked.recv_timeout(Duration::from_secs(1)).unwrap();
    request.store(2, Ordering::Release);
    request.store(3, Ordering::Release);
    assert!(old.submit(intent(&s, "", FilesAction::Refresh)).is_err());
    let fresh_scope = scope(3, 3);
    let fresh = FileBrowser::spawn(fresh_scope.clone(), "new".into(), request, |_| {
        Ok(vec![node("new", false)])
    })
    .unwrap();
    assert!(
        fresh
            .submit(intent(
                &FilesScope {
                    incarnation: 1,
                    ..fresh_scope.clone()
                },
                "",
                FilesAction::Refresh
            ))
            .is_err()
    );
    release.send(()).unwrap();
    done.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(old.take().is_none());
    let view = await_view(&fresh, |v| {
        v.tree
            .as_ref()
            .unwrap()
            .children
            .first()
            .is_some_and(|r| r.path == FilesTreePath::entry("new").unwrap())
    });
    assert_eq!(view.scope, Some(fresh_scope));
}
#[test]
fn disposing_actor_does_not_wait_for_an_in_flight_listing() {
    let s = scope(1, 1);
    let (entered, blocked) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let actor = FileBrowser::spawn(
        s.clone(),
        "root".into(),
        Arc::new(AtomicU64::new(1)),
        move |_| {
            entered.send(()).unwrap();
            gate.recv().unwrap();
            Ok(vec![])
        },
    )
    .unwrap();
    blocked.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(actor.latest().unwrap().loading, Some(FilesTreePath::Root));
    let stopping = actor.stop.clone();
    let latest = actor.latest.clone();
    drop(actor);
    assert!(stopping.load(Ordering::Acquire));
    release.send(()).unwrap();
    assert!(
        latest
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tree
            .as_ref()
            .unwrap()
            .children
            .iter()
            .all(|r| r.kind == TreeProjectionKind::Loading)
    );
}
#[test]
fn denied_missing_unreadable_and_invalid_child_paths_are_not_empty_success() {
    for error in [
        DirectoryFailure::Denied,
        DirectoryFailure::Missing,
        DirectoryFailure::Unreadable("whole listing ReadFailed; unsupported filename".into()),
        DirectoryFailure::Unreadable("wrong workspace/schema or unknown transport".into()),
    ] {
        let expected = error.clone();
        let actor = FileBrowser::spawn(
            scope(1, 1),
            "root".into(),
            Arc::new(AtomicU64::new(1)),
            move |_| Err(error.clone()),
        )
        .unwrap();
        let view = await_view(&actor, |v| {
            v.tree.as_ref().is_some_and(|r| {
                r.children
                    .first()
                    .is_some_and(|r| matches!(r.kind, TreeProjectionKind::Error { .. }))
            })
        });
        assert_eq!(
            view.tree.unwrap().children[0].kind,
            TreeProjectionKind::Error { error: expected }
        );
    }
    for path in ["../escape", "/absolute", "dir/not-direct-root-child"] {
        let actor = FileBrowser::spawn(
            scope(1, 1),
            "root".into(),
            Arc::new(AtomicU64::new(1)),
            move |_| Ok(vec![node(path, false)]),
        )
        .unwrap();
        let view = await_view(&actor, |v| {
            v.tree.as_ref().is_some_and(|r| {
                r.children
                    .first()
                    .is_some_and(|r| matches!(r.kind, TreeProjectionKind::Error { .. }))
            })
        });
        assert!(matches!(
            view.tree.unwrap().children[0].kind,
            TreeProjectionKind::Error { .. }
        ));
    }
}

#[test]
fn root_refresh_follows_shared_expanded_directory_requests_without_read_loop() {
    let s = scope(1, 1);
    let (calls, reads) = mpsc::channel();
    let actor = FileBrowser::spawn(
        s.clone(),
        "root".into(),
        Arc::new(AtomicU64::new(1)),
        move |path| {
            calls.send(path.clone()).unwrap();
            Ok(if *path == FilesTreePath::Root {
                vec![node("dir", true)]
            } else {
                vec![node("dir/leaf", false)]
            })
        },
    )
    .unwrap();
    await_view(&actor, |v| {
        v.tree.as_ref().is_some_and(|r| {
            r.children
                .first()
                .is_some_and(|r| r.path == FilesTreePath::entry("dir").unwrap())
        })
    });
    actor
        .submit(intent(&s, "dir", FilesAction::Expand))
        .unwrap();
    await_view(&actor, |v| {
        v.tree.as_ref().unwrap().children[0]
            .children
            .first()
            .is_some_and(|r| r.path == FilesTreePath::entry("dir/leaf").unwrap())
    });
    actor.submit(intent(&s, "", FilesAction::Refresh)).unwrap();
    let sequence = (0..4)
        .map(|_| reads.recv_timeout(Duration::from_secs(1)).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        sequence,
        [
            FilesTreePath::Root,
            FilesTreePath::entry("dir").unwrap(),
            FilesTreePath::Root,
            FilesTreePath::entry("dir").unwrap()
        ]
    );
    await_view(&actor, |v| {
        v.tree.as_ref().unwrap().children[0]
            .children
            .first()
            .is_some_and(|r| r.path == FilesTreePath::entry("dir/leaf").unwrap())
    });
    assert!(
        reads.try_recv().is_err(),
        "manual scope has no polling or auto retry"
    );
}

#[test]
fn root_collapse_then_queued_refresh_fences_read_and_defers_reload_until_expansion() {
    let s = scope(1, 1);
    let (entered, reading) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let count = AtomicU64::new(0);
    let actor = FileBrowser::spawn(
        s.clone(),
        "root".into(),
        Arc::new(AtomicU64::new(1)),
        move |path| {
            assert_eq!(*path, FilesTreePath::Root);
            let read = count.fetch_add(1, Ordering::Relaxed);
            entered.send(read).unwrap();
            if read == 0 {
                gate.recv().unwrap();
            }
            Ok(vec![node(if read == 0 { "stale" } else { "fresh" }, false)])
        },
    )
    .unwrap();
    assert_eq!(reading.recv_timeout(Duration::from_secs(1)).unwrap(), 0);
    actor.submit(intent(&s, "", FilesAction::Collapse)).unwrap();
    actor.submit(intent(&s, "", FilesAction::Refresh)).unwrap();
    release.send(()).unwrap();
    let collapsed = await_view(&actor, |view| {
        view.tree.as_ref().is_some_and(|root| !root.expanded) && view.loading.is_none()
    });
    assert!(collapsed.error.is_none());
    assert!(
        reading.try_recv().is_err(),
        "collapsed refresh must not start another List"
    );
    assert!(!format!("{:?}", collapsed.tree).contains("stale"));
    actor.submit(intent(&s, "", FilesAction::Expand)).unwrap();
    assert_eq!(
        reading.recv_timeout(Duration::from_secs(1)).unwrap(),
        1,
        "Expand must really List again, not remain Loading"
    );
    let loaded = await_view(&actor, |view| {
        view.tree.as_ref().is_some_and(|root| {
            root.expanded
                && root
                    .children
                    .first()
                    .is_some_and(|row| row.path == FilesTreePath::entry("fresh").unwrap())
        }) && view.loading.is_none()
    });
    assert!(!format!("{:?}", loaded.tree).contains("stale"));
}
