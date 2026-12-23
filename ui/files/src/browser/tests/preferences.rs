use octarium_domain::settings::file_tree::{
    FileTreePreferenceChange, FileTreePreferences, FileTreeSortDirection as SortDirection,
    FileTreeSortField as SortField,
};

use super::*;

#[test]
fn initial_projection_uses_hydrated_preferences_before_the_first_listing() {
    let s = scope(1, 1);
    let preferences = FileTreePreferences {
        field: SortField::Modified,
        direction: SortDirection::Descending,
        show_hidden: false,
    };
    let (entered, blocked) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let actor = FileBrowser::spawn_with_watch(
        s,
        "root".into(),
        Arc::new(AtomicU64::new(1)),
        move |_| {
            entered.send(()).unwrap();
            gate.recv().unwrap();
            Ok(vec![
                node("visible", false),
                DirectoryEntry {
                    name: ".hidden".into(),
                    ..node(".hidden", false)
                },
            ])
        },
        Ok(None),
        preferences,
    )
    .unwrap();
    blocked.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(actor.take().unwrap().preferences, preferences);
    release.send(()).unwrap();
    let view = await_view(&actor, |v| {
        v.tree.as_ref().is_some_and(|root| {
            root.children.len() == 1
                && root.children[0].path == FilesTreePath::entry("visible").unwrap()
        })
    });
    assert_eq!(view.preferences, preferences);
}
#[test]
fn rapid_deltas_compose_while_listing_is_blocked_without_reloading() {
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
    for change in [
        FileTreePreferenceChange::SortField(SortField::Type),
        FileTreePreferenceChange::ToggleDirection,
        FileTreePreferenceChange::ToggleHidden,
        FileTreePreferenceChange::ToggleHidden,
    ] {
        actor
            .submit(intent(&s, "", FilesAction::SetPreferences(change)))
            .unwrap();
    }
    release.send(()).unwrap();
    let expected = FileTreePreferences {
        field: SortField::Type,
        direction: SortDirection::Descending,
        show_hidden: true,
    };
    await_view(&actor, |v| v.preferences == expected && v.loading.is_none());
    assert!(
        blocked.try_recv().is_err(),
        "presentation changes must not list again"
    );
}
#[test]
fn preference_state_publishes_with_disclosure_while_listing_is_blocked() {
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
    actor.submit(intent(&s, "", FilesAction::Expand)).unwrap();
    let expected = FileTreePreferences {
        field: SortField::Modified,
        direction: SortDirection::Descending,
        show_hidden: false,
    };
    actor.set_preferences(&s, expected).unwrap();
    await_view(&actor, |v| v.preferences == expected && v.loading.is_some());
    release.send(()).unwrap();
    await_view(&actor, |v| v.preferences == expected && v.loading.is_none());
}
#[test]
fn preferences_reject_stale_scope_nonroot_key_and_retired_request() {
    let s = scope(1, 1);
    let request = Arc::new(AtomicU64::new(1));
    let actor =
        FileBrowser::spawn(s.clone(), "root".into(), request.clone(), |_| Ok(vec![])).unwrap();
    await_view(&actor, |v| v.loading.is_none());
    assert!(
        actor
            .submit(intent(
                &s,
                "other",
                FilesAction::SetPreferences(FileTreePreferenceChange::ToggleHidden)
            ))
            .is_err()
    );
    let stale = scope(1, 2);
    assert!(
        actor
            .set_preferences(&stale, FileTreePreferences::default())
            .is_err()
    );
    request.store(2, Ordering::Release);
    assert!(
        actor
            .set_preferences(&s, FileTreePreferences::default())
            .is_err()
    );
    assert!(
        actor
            .submit(intent(
                &s,
                "",
                FilesAction::SetPreferences(FileTreePreferenceChange::ToggleHidden)
            ))
            .is_err()
    );
}
