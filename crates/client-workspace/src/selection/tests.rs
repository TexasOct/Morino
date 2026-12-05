use super::*;

#[test]
fn startup_selection_waits_for_registry_and_settles_once() {
    let key = WorkspaceKey {
        backend: octarium_api::BackendId::parse("backend").unwrap(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("saved").unwrap(),
    };
    let mut startup = StartupSelection::default();
    assert_eq!(startup.observe(false, None, |_| unreachable!()), None);
    assert_eq!(startup.observe(false, Some(Some(&key)), |_| None), None);
    assert_eq!(
        startup.observe(false, Some(Some(&key)), |_| Some(true)),
        Some(key.clone())
    );
    assert_eq!(
        startup.observe(false, Some(Some(&key)), |_| unreachable!()),
        None
    );
    let mut startup = StartupSelection::default();
    assert_eq!(
        startup.observe(true, Some(Some(&key)), |_| unreachable!()),
        None
    );
    assert_eq!(
        startup.observe(false, Some(Some(&key)), |_| unreachable!()),
        None
    );
}
