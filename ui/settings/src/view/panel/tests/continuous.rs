use super::*;
use crate::view::navigation::document::Section;

#[derive(Clone, PartialEq, Props)]
struct DocumentProps {
    start_at_language: bool,
}

#[component]
fn DocumentFixture(props: DocumentProps) -> impl IntoElement {
    let panel = SettingsPanel::new(Err("offline fixture".into()));
    panel.is_open().set(true);
    panel.set_font_catalog(Ok(vec!["Fixture Mono".into()]));
    panel.set_syntax_preview(Rc::new(|_| view().h(px(200.0)).into_element()));
    if props.start_at_language {
        panel.document.jump(Section::Language);
    }
    PANEL.with(|slot| *slot.borrow_mut() = Some(panel.clone()));
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .w(px(195.0))
                        .flex_none()
                        .min_h(px(0.0))
                        .style_when(|| window().width.0 <= 560.0, |style| style.hidden())
                        .child(panel.sidebar()),
                )
                .child(panel.page()),
        )
        .child(
            button()
                .accessibility_label(Some("Fixture step".into()))
                .on_press(|| {
                    STEP.with(|slot| {
                        if let Some(step) = slot.borrow_mut().take() {
                            step();
                        }
                    })
                }),
        )
}

struct DocumentUi {
    ui: Ui,
    scrolls: HashMap<NodeId, (nsh_core::Point<Points>, u32)>,
}
impl DocumentUi {
    fn new() -> Self {
        Self::with_initial_language(false)
    }
    fn with_initial_language(start_at_language: bool) -> Self {
        let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(1180.0), px(780.0)));
        core.set_environment(nsh_core::element::Environment {
            window: nsh_core::Size::new(px(1180.0), px(780.0)),
            os: nsh_core::element::Os::MacOs,
            idiom: nsh_core::element::Idiom::Desktop,
            ..Default::default()
        });
        // Measure the entire retained document, not just the renderer's
        // viewport/overscan mount projection. Native culling is not unmounting.
        core.set_content_culling(false);
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<DocumentFixture>(move || DocumentProps {
            start_at_language,
        }));
        let mut out = Self {
            ui: Ui {
                core,
                labels: HashMap::new(),
                texts: HashMap::new(),
                inputs: HashMap::new(),
                styles: HashMap::new(),
                props: HashMap::new(),
                parents: HashMap::new(),
                scroll_commands: vec![],
            },
            scrolls: HashMap::new(),
        };
        out.settle();
        out
    }
    fn settle(&mut self) {
        for _ in 0..16 {
            self.ui.settle_slider();
            for (id, requested, relative) in std::mem::take(&mut self.ui.scroll_commands) {
                let before = self
                    .scrolls
                    .get(&id)
                    .map_or_else(Default::default, |state| state.0);
                self.scroll(
                    id,
                    if relative {
                        nsh_core::Point::new(before.x + requested.x, before.y + requested.y)
                    } else {
                        requested
                    },
                );
            }
        }
    }
    fn scroll(&mut self, id: NodeId, requested: nsh_core::Point<Points>) {
        let Some((_, content, viewport, _)) = self.ui.core.scroll_listener(id) else {
            return;
        };
        let offset = nsh_core::Point::new(
            px(requested
                .x
                .0
                .clamp(0.0, (content.width.0 - viewport.width.0).max(0.0))),
            px(requested
                .y
                .0
                .clamp(0.0, (content.height.0 - viewport.height.0).max(0.0))),
        );
        let applied = self.scrolls.get(&id).map_or(1, |state| state.1 + 1);
        self.scrolls.insert(id, (offset, applied));
        self.ui.core.set_scroll_offset(id, offset, applied);
        self.ui
            .core
            .component_event(id, EventKind::Scroll, &EventPayload::Scroll(offset));
    }
    fn marker(&self, marker: &str) -> NodeId {
        self.ui
            .props
            .iter()
            .find_map(|(id, props)| (props.test_id.as_deref() == Some(marker)).then_some(*id))
            .unwrap_or_else(|| panic!("missing {marker}"))
    }
    fn viewport(&self) -> NodeId {
        self.marker("settings-document")
    }
    fn anchor_y(&self, section: Section) -> f32 {
        self.ui
            .core
            .measure(self.marker(section.id()))
            .unwrap()
            .frame
            .origin
            .y
            .0
    }
    fn press(&mut self, label: &str) {
        self.ui.press(label);
        self.settle();
    }
    fn active(&mut self) -> Section {
        self.ui.engine(|panel| panel.document.active.get())
    }
    fn manual_scroll(&mut self, y: f32) {
        self.ui.engine(|panel| panel.document.drag_started());
        self.scroll(self.viewport(), nsh_core::Point::new(px(0.0), px(y)));
        self.settle();
    }
}

#[test]
fn settings_content_is_centered_and_capped_only_on_wide_windows() {
    let mut ui = DocumentUi::new();
    for (width, expected_content_width) in [(1600.0, 784.0), (320.0, 284.0)] {
        ui.ui
            .core
            .set_viewport(nsh_core::Size::new(px(width), px(780.0)));
        ui.settle();
        let viewport = ui.ui.core.measure(ui.viewport()).unwrap();
        let section = ui.ui.core.measure(ui.marker(Section::Theme.id())).unwrap();
        assert!(
            (section.frame.size.width.0 - expected_content_width).abs() <= 1.0,
            "window={width}, section={section:?}"
        );
        let viewport_center = viewport.page.x.0 + viewport.frame.size.width.0 / 2.0;
        let section_center = section.page.x.0 + section.frame.size.width.0 / 2.0;
        assert!(
            (section_center - viewport_center).abs() <= 1.0,
            "window={width}, viewport={viewport:?}, section={section:?}"
        );
    }
}

#[test]
fn all_categories_participate_in_one_continuous_document_before_navigation() {
    let ui = DocumentUi::new();
    let mut previous = -1.0;
    for section in Section::ALL {
        let measured = ui.ui.core.measure(ui.marker(section.id())).unwrap();
        assert!(
            measured.frame.size.height.0 > 0.0,
            "{section:?} must participate without selecting its category: {measured:?}"
        );
        assert!(
            measured.frame.origin.y.0 > previous,
            "document order: {section:?}"
        );
        previous = measured.frame.origin.y.0;
    }
    let (_, content, viewport, _) = ui.ui.core.scroll_listener(ui.viewport()).unwrap();
    assert!(
        content.height.0 > viewport.height.0,
        "content={content:?}, viewport={viewport:?}"
    );
}

#[test]
fn indented_sidebar_entries_keep_the_same_trailing_inset_as_their_category() {
    let ui = DocumentUi::new();
    let bounds = |label| ui.ui.core.measure(ui.ui.target(label)).unwrap();
    let category = bounds("Appearance");
    let entry = bounds("Appearance · Theme");
    assert!(entry.page.x.0 > category.page.x.0);
    let right = |bounds: nsh_core::Measurement| bounds.page.x.0 + bounds.frame.size.width.0;
    assert!((right(entry) - right(category)).abs() <= 1.0);
}

#[test]
fn directory_clicks_scroll_and_manual_scroll_updates_the_selected_anchor() {
    let mut ui = DocumentUi::new();
    let viewport = ui.viewport();
    let ids = Section::ALL.map(|section| ui.marker(section.id()));
    for section in Section::ALL {
        let label = ui.ui.engine(move |panel| {
            if matches!(
                section.page(),
                Page::Language | Page::Shortcuts | Page::About
            ) {
                return panel.copy.text(section.page().caption());
            }
            format!(
                "{} · {}",
                panel.copy.text(section.page().caption()),
                panel.copy.text(section.caption())
            )
        });
        ui.press(&label);
        assert_eq!(ui.active(), section);
        assert!(
            ui.ui.props[&ui.ui.target(&label)]
                .accessibility
                .state
                .selected
        );
        let (_, content, size, _) = ui.ui.core.scroll_listener(viewport).unwrap();
        let expected =
            (ui.anchor_y(section) - 24.0).clamp(0.0, (content.height.0 - size.height.0).max(0.0));
        assert!(
            (ui.scrolls[&viewport].0.y.0 - expected).abs() <= 1.0,
            "{section:?} destination expected={expected}, actual={:?}, anchor={}, content={content:?}, size={size:?}",
            ui.scrolls[&viewport],
            ui.anchor_y(section)
        );
        assert_eq!(Section::ALL.map(|section| ui.marker(section.id())), ids);
    }
    for section in [Section::Theme, Section::UnifiedFont, Section::SyntaxLight] {
        ui.manual_scroll((ui.anchor_y(section) - 24.0).max(0.0));
        assert_eq!(ui.active(), section);
        assert_eq!(
            ui.ui.engine(|panel| panel.title().get()),
            section.page().caption()
        );
    }
    ui.manual_scroll(f32::MAX);
    assert_eq!(ui.active(), Section::Updates);
    assert_eq!(
        ui.ui.engine(|panel| panel.title().get()),
        Page::About.caption()
    );
    ui.press("Appearance · Theme");
    assert_eq!(ui.active(), Section::Theme);
    assert_eq!(
        ui.scrolls[&viewport].0.y.0,
        0.0_f32.max(ui.anchor_y(Section::Theme) - 24.0)
    );
    assert!(
        !ui.ui
            .engine(|panel| panel.feedback.get().appearance.unsaved)
    );
}

#[test]
fn search_and_resize_retain_anchors_drafts_and_preview_lifetime() {
    let mut ui = DocumentUi::new();
    let anchors = Section::ALL.map(|section| ui.marker(section.id()));
    ui.ui
        .engine(|panel| panel.document.jump(Section::UnifiedFont));
    ui.settle();
    let picker = ui
        .ui
        .labels
        .values()
        .find(|s| s.starts_with("Unified font:"))
        .unwrap()
        .clone();
    ui.press(&picker);
    ui.press("Enter a family name");
    let input = ui.ui.target("Unified font");
    ui.ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Retained Draft".into(),
            count: 1,
        },
    );
    ui.settle();
    let search = ui.ui.target("Find a settings category");
    ui.ui.core.component_event(
        search,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "highlight".into(),
            count: 1,
        },
    );
    ui.settle();
    assert_eq!(
        ui.active(),
        Section::UnifiedFont,
        "filter does not select or scroll"
    );
    for width in [560.0, 320.0, 1180.0] {
        ui.ui
            .core
            .set_viewport(nsh_core::Size::new(px(width), px(780.0)));
        ui.settle();
        assert_eq!(Section::ALL.map(|section| ui.marker(section.id())), anchors);
        assert_eq!(ui.ui.target("Unified font"), input);
        assert_eq!(ui.ui.inputs[&input], "Retained Draft");
    }
    assert!(ui.ui.engine(|panel| panel.syntax_preview_active().get()));
    ui.ui.engine(|panel| panel.document.jump(Section::Language));
    ui.settle();
    assert!(ui.ui.engine(|panel| panel.syntax_preview_active().get()));
    assert!(!ui.ui.engine(|panel| panel.feedback.get().fonts.unsaved));
    ui.ui.engine(|panel| panel.is_open().set(false));
    assert!(!ui.ui.engine(|panel| panel.syntax_preview_active().get()));
    ui.ui.engine(|panel| panel.is_open().set(true));
    ui.settle();
    assert_eq!(ui.ui.target("Unified font"), input);
    assert_eq!(ui.ui.inputs[&input], "Retained Draft");
}

#[test]
fn deferred_and_repeated_jumps_work_without_making_scrollspy_a_directory_activation() {
    let mut ui = DocumentUi::with_initial_language(true);
    assert_eq!(ui.active(), Section::Language);
    let viewport = ui.viewport();
    let (_, content, size, _) = ui.ui.core.scroll_listener(viewport).unwrap();
    assert!((ui.scrolls[&viewport].0.y.0 - (content.height.0 - size.height.0)).abs() <= 1.0);
    assert_eq!(ui.ui.engine(|panel| panel.navigation_requests().get()), 1);
    ui.press("Language");
    assert_eq!(
        ui.ui.engine(|panel| panel.navigation_requests().get()),
        2,
        "repeated selection also closes the shell drawer"
    );
    ui.ui.engine(|panel| panel.composing.set(true));
    ui.press("Appearance · Theme");
    assert_eq!(
        ui.ui.engine(|panel| panel.navigation_requests().get()),
        2,
        "marked text blocks directory activation"
    );
    assert_eq!(ui.active(), Section::Language);
    ui.ui.engine(|panel| panel.composing.set(false));
    ui.manual_scroll(0.0);
    assert_eq!(ui.active(), Section::Theme);
    assert_eq!(
        ui.ui.engine(|panel| panel.navigation_requests().get()),
        2,
        "scrolling must not close the drawer"
    );
}

#[test]
fn a_coalesced_notch_wheel_report_cannot_leave_navigation_waiting_for_a_scroll_ack() {
    let mut ui = DocumentUi::new();
    ui.ui.engine(|panel| panel.document.jump(Section::Language));
    // The platform coalesces the commanded offset with a wheel movement before
    // emitting its one final report. Notch wheels do not emit drag-start.
    ui.ui.scroll_commands.clear();
    ui.scroll(ui.viewport(), nsh_core::Point::new(px(0.0), px(0.0)));
    ui.settle();
    assert_eq!(ui.active(), Section::Theme);
    ui.ui
        .core
        .set_viewport(nsh_core::Size::new(px(1024.0), px(780.0)));
    ui.settle();
    assert_eq!(
        ui.active(),
        Section::Theme,
        "later layout must not resurrect the abandoned jump"
    );
}

#[test]
fn layout_reflow_waits_for_the_outstanding_jump_before_retargeting() {
    let mut ui = DocumentUi::new();
    let original_y = ui.anchor_y(Section::UnifiedFont);
    let expected_first = original_y - 24.0;
    ui.ui.engine(move |panel| {
        panel.document.jump(Section::UnifiedFont);
        panel.document.anchor(
            Section::UnifiedFont,
            &nsh_core::Bounds::new(
                nsh_core::Point::new(px(0.0), px(original_y + 80.0)),
                nsh_core::Size::new(px(200.0), px(100.0)),
            ),
        );
        panel.document.scrolled(&nsh_core::element::ScrollEvent {
            offset: nsh_core::Point::new(px(0.0), px(expected_first)),
            ..Default::default()
        });
    });
    // The first report acknowledges the old geometry, not a wheel movement.
    // Reflow must retain the requested section and command its new destination.
    assert_eq!(ui.active(), Section::UnifiedFont);
    let commanded: Vec<_> = ui
        .ui
        .scroll_commands
        .iter()
        .map(|(_, offset, _)| offset.y.0)
        .collect();
    assert!(
        commanded
            .iter()
            .any(|y| (*y - (expected_first + 80.0)).abs() <= 1.0),
        "commands={commanded:?}"
    );
}

#[test]
fn rapid_directory_clicks_finish_at_the_latest_destination() {
    let mut ui = DocumentUi::new();
    ui.ui.engine(|panel| {
        panel.document.jump(Section::UnifiedFont);
        panel.document.jump(Section::SyntaxDark);
    });
    ui.settle();
    assert_eq!(ui.active(), Section::SyntaxDark);
    let (_, content, size, _) = ui.ui.core.scroll_listener(ui.viewport()).unwrap();
    let expected = (ui.anchor_y(Section::SyntaxDark) - 24.0)
        .clamp(0.0, (content.height.0 - size.height.0).max(0.0));
    assert!((ui.scrolls[&ui.viewport()].0.y.0 - expected).abs() <= 1.0);
}

#[test]
fn wheel_after_rapid_clicks_cancels_the_latest_pending_destination_too() {
    let mut ui = DocumentUi::new();
    ui.ui.engine(|panel| {
        panel.document.jump(Section::UnifiedFont);
        panel.document.jump(Section::SyntaxDark);
        panel
            .document
            .scrolled(&nsh_core::element::ScrollEvent::default());
    });
    ui.ui.scroll_commands.clear();
    ui.ui.engine(|panel| {
        panel.document.content_layout(&nsh_core::Bounds::new(
            nsh_core::Point::new(px(0.0), px(0.0)),
            nsh_core::Size::new(px(985.0), px(2400.0)),
        ))
    });
    assert_eq!(ui.active(), Section::Theme);
    assert!(
        ui.ui.scroll_commands.is_empty(),
        "layout must not resurrect a jump cancelled by wheel input"
    );
}

#[test]
fn import_picker_pins_all_retained_selectors_and_custom_font_inputs() {
    let mut ui = DocumentUi::new();
    let font = ui
        .ui
        .labels
        .values()
        .find(|label| label.starts_with("Unified font:"))
        .unwrap()
        .clone();
    ui.press(&font);
    ui.press("Enter a family name");
    let input = ui.ui.target("Unified font");
    ui.ui.engine(|panel| panel.syntax_picker_open.set(true));
    ui.settle();
    for label in [
        &*font,
        "Light highlight theme",
        "Dark highlight theme",
        "Choose the language used in the Octarium interface.",
        "Unified font",
    ] {
        assert!(
            ui.ui.props[&ui.ui.target(label)]
                .accessibility
                .state
                .disabled,
            "import must pin {label}"
        );
    }
    ui.ui.engine(|panel| panel.syntax_picker_open.set(false));
    ui.settle();
    assert_eq!(ui.ui.target("Unified font"), input);
    assert!(!ui.ui.props[&input].accessibility.state.disabled);
}

#[test]
fn category_reset_is_explicit_and_independent_of_the_active_anchor() {
    let mut ui = DocumentUi::new();
    ui.ui.engine(|panel| {
        panel.choose(AppearancePreference::Dark);
        panel.choose_font(FontTarget::Unified, Some("Keep Font".into()));
        panel.document.jump(Section::Language);
    });
    ui.settle();
    ui.press("Reset group · Appearance");
    assert_eq!(
        ui.ui
            .engine(|panel| panel.feedback.get().preferences.appearance),
        AppearancePreference::default()
    );
    assert_eq!(
        ui.ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        Some("Keep Font".into())
    );
    assert_eq!(
        ui.active(),
        Section::Language,
        "reset scope is not selected by scrollspy"
    );
}
