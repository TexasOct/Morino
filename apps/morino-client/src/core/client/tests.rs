use super::*;

#[test]
fn activity_tags_match_runtime_modes() {
    assert_eq!(
        activity_tag(ClientActivityMode::ForegroundActive),
        "foregroundActive"
    );
    assert_eq!(
        activity_tag(ClientActivityMode::VisibleUnfocused),
        "visibleUnfocused"
    );
    assert_eq!(activity_tag(ClientActivityMode::Background), "background");
    assert_eq!(
        activity_tag(ClientActivityMode::SystemSuspended),
        "systemSuspended"
    );
}

#[test]
fn install_startup_effects_is_idempotent_on_headless_core() {
    #[component]
    fn Probe() -> impl IntoElement {
        let core = ClientCore::ensure_surface();
        assert!(core.headless);
        core.install_startup_effects();
        assert!(core.startup_effects_installed.get());
        core.install_startup_effects();
        assert!(core.startup_effects_installed.get());
        view()
    }
    let _app =
        crate::harness::Harness::new(&nsh_core::element::Root::new::<Probe>(|| ()), 400.0, 300.0);
}

#[test]
fn with_live_core_owner_provides_live_owner_when_unowned() {
    let runtime = nsh_core::element::Runtime::default();
    let _entered = runtime.enter();
    assert!(!Owner::current().is_live());

    let captured = with_live_core_owner(Owner::current);
    assert!(captured.is_live());
    TSX_CORE_OWNER.with(|slot| {
        let stored = slot.borrow();
        assert!(stored.is_some_and(|owner| owner.is_live()));
    });
    assert!(!Owner::current().is_live());

    let (outer, inner_captured) = nsh_core::element::create_root(|| {
        let expected = Owner::current();
        let got = with_live_core_owner(Owner::current);
        assert_eq!(got, expected);
        got
    });
    assert!(inner_captured.is_live());
    outer.dispose();
    TSX_CORE_OWNER.with(|slot| {
        if let Some(owner) = slot.borrow_mut().take() {
            owner.dispose();
        }
    });
}
