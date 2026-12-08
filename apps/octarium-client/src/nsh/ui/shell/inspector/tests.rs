use std::{cell::RefCell, rc::Rc};

use nsh_core::element::Root;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;

use super::*;
use octarium_ui_window::menu::tests::MenuHarness;

use crate::nsh::window::pane::projection::Pane;

#[component]
fn InspectorFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    inspector(state, layout, copy.read_only()).h(px(400.0))
}

#[test]
fn inspector_git_is_a_segment_rather_than_a_hidden_overflow_entry() {
    let mut app = MenuHarness::without_motion(&Root::new::<InspectorFixture>(|| ()), 1440.0, 600.0);
    // Every page is a segment; nothing waits behind an overflow menu.
    assert!(!app.has_menu());
    let mut i18n = I18n::new(SupportedLocale::EnUs);
    let caption = i18n.tr(MessageId::ShellInspectorGit, &[]);
    let git = app.labels[&caption];
    // A segment carries the page icon only; the menu row carried its own too.
    assert_eq!(app.image_count(git), 1);
    let widths = [
        FILES_DRAWER.title,
        SUBAGENTS_DRAWER.title,
        MessageId::ShellInspectorGit,
    ]
    .map(|id| app.frames[&app.labels[&i18n.tr(id, &[])]].size.width.0);
    assert!(
        widths[0] > 0.0
            && widths
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() <= 1.0),
        "uneven inspector tabs: {widths:?}"
    );
    app.press(&caption);
    // Activation itself is covered by the layout tests; what this pins is that
    // the Git page is mounted as a segment instead of a hidden overflow row.
    assert!(app.labels.contains_key(&caption));
}

#[component]
fn SlidingInspectorFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let open = layout.inspector_open();
    let slide = Slide::new(layout.inspector_page(), open);
    inspector_frame(
        state,
        layout,
        open,
        computed(|| false),
        slide,
        copy.read_only(),
    )
    .h(px(400.0))
    .child(
        view()
            .relative()
            .overflow_hidden()
            .flex_1()
            .test_id("test-slider-viewport")
            .children(
                ["files-page", "subagents-page", "git-page"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, id)| slide.page(index, text(id)).test_id(id)),
            ),
    )
}

#[test]
fn inspector_pages_and_tab_indicator_share_a_relative_slide() {
    use std::time::{Duration, SystemTime};

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = MenuHarness::new(&Root::new::<SlidingInspectorFixture>(|| ()), 1440.0, 600.0);
    let mut i18n = I18n::new(SupportedLocale::EnUs);
    let files = i18n.tr(FILES_DRAWER.title, &[]);
    let subagents = i18n.tr(SUBAGENTS_DRAWER.title, &[]);
    let git = i18n.tr(MessageId::ShellInspectorGit, &[]);
    let step = |app: &mut MenuHarness, ms| {
        clock.advance_to(clock.now() + Duration::from_millis(ms));
        app.settle();
    };
    let geometry = |app: &MenuHarness, id: &str| {
        let measured = app.core.measure(app.test_ids[id]).unwrap();
        (measured.page.x.0, measured.frame.size.width.0)
    };
    let viewport = geometry(&app, "test-slider-viewport");
    let indicator = geometry(&app, "drawer-tab-indicator");
    let retained = app.test_ids["files-page"];
    assert!(viewport.1 > 0.0 && indicator.1 > 0.0);

    app.press(&subagents);
    step(&mut app, 72);
    let offset = (geometry(&app, "drawer-tab-indicator").0 - indicator.0) / indicator.1;
    assert!((0.0..1.0).contains(&offset) && offset > 0.0, "{offset}");
    let outgoing = geometry(&app, "files-page");
    let incoming = geometry(&app, "subagents-page");
    assert!(
        (outgoing.0 - viewport.0 + offset * viewport.1).abs() < 4.0,
        "outgoing={outgoing:?}, incoming={incoming:?}, viewport={viewport:?}, offset={offset}"
    );
    assert!((incoming.0 - outgoing.0 - viewport.1).abs() < 1.5);
    assert!(app.accessibility[&retained].hidden);

    // Retarget while sliding, including a reversal back to the initial tab.
    app.press(&git);
    step(&mut app, 48);
    app.press(&files);
    step(&mut app, 240);
    assert_eq!(app.test_ids["files-page"], retained);
    assert_eq!(geometry(&app, "files-page"), viewport);
    assert_eq!(geometry(&app, "drawer-tab-indicator"), indicator);
    let git_page = app.test_ids["git-page"];
    assert!(app.accessibility[&git_page].hidden);
    assert!(
        app.core
            .measure(git_page)
            .is_none_or(|m| m.frame.size.width.0 == 0.0)
    );
    assert_eq!(app.focused, Some(app.labels[&files]));
}

#[test]
fn inspector_with_reduced_motion_switches_without_a_clock_tick() {
    let mut app =
        MenuHarness::without_motion(&Root::new::<SlidingInspectorFixture>(|| ()), 1440.0, 600.0);
    let mut i18n = I18n::new(SupportedLocale::EnUs);
    let files = app.test_ids["files-page"];
    app.press(&i18n.tr(MessageId::ShellInspectorGit, &[]));
    let frame = |id: &str| app.core.measure(app.test_ids[id]).unwrap().page;
    assert_eq!(frame("git-page"), frame("test-slider-viewport"));
    assert!(app.accessibility[&files].hidden);
    assert!(
        app.core
            .measure(files)
            .is_none_or(|m| m.frame.size.width.0 == 0.0)
    );
}

#[test]
fn inspector_overlay_exposes_close_button_that_dismisses_drawer() {
    thread_local! {
        static OPEN: RefCell<Option<bool>> = const { RefCell::new(None) };
    }
    #[component]
    fn OverlayFixture() -> impl IntoElement {
        let state = ViewState::fixture_unavailable();
        let pane = Pane::new(&state);
        let layout = Layout::new(&state, &pane);
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        );
        let open = layout.inspector_open();
        effect(move || {
            OPEN.with(|slot| *slot.borrow_mut() = Some(open.get()));
        });
        let open_state = state.clone();
        let open_layout = layout.clone();
        let trigger = layout.inspector_trigger;
        view()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .element_ref(&trigger)
                    .accessibility_label("Open overlay")
                    .on_press(move || {
                        open_layout.show_auxiliary(&open_state, AuxiliaryPage::Files)
                    }),
            )
            .child(inspector(state, layout, copy.read_only()).h(px(400.0)))
    }
    let mut app = MenuHarness::without_motion(&Root::new::<OverlayFixture>(|| ()), 800.0, 600.0);
    app.press("Open overlay");
    assert_eq!(OPEN.with(|slot| *slot.borrow()), Some(true));
    app.press("Hide tools panel");
    assert_eq!(OPEN.with(|slot| *slot.borrow()), Some(false));
    assert_eq!(app.focused, Some(app.labels["Open overlay"]));
    // The compact overlay's Back is in the titlebar; the sheet header does
    // not repeat the same close action.
    let mut compact =
        MenuHarness::without_motion(&Root::new::<OverlayFixture>(|| ()), 420.0, 600.0);
    compact.press("Open overlay");
    assert_eq!(OPEN.with(|slot| *slot.borrow()), Some(true));
    assert!(
        !compact.labels.contains_key("Hide tools panel"),
        "compact detail keeps one Back, in the titlebar"
    );
}
