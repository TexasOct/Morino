use nsh_core::{
    ApproxTextEngine, Command, Core, EventKind, EventPayload, MountItem, NodeId, Size,
    element::Root, platform::Appearance,
};

use octarium_ui_theme::style::{dimension, shape};

use super::*;

const INITIAL: &str = "Old name 🐙";

#[derive(Clone, PartialEq, Props)]
struct FixtureProps {
    short: Prop<bool>,
}

#[component]
fn Fixture(props: FixtureProps) -> impl IntoElement {
    let short = props.short;
    let value = signal(INITIAL.to_owned());
    let label: Text = Rc::new(|| "Name".into());
    naming_dialog(
        NamingForm {
            title: label.clone(),
            confirm_label: label.clone(),
            dismiss_label: label.clone(),
            check_label: label,
            value,
            composing: signal(false),
            status: Rc::new(move || {
                let message = if short.get() {
                    "正在确认重命名结果。请检查连接后重试。".repeat(10)
                } else {
                    String::new()
                };
                (message, ColorRole::Muted)
            }),
            editable: computed(|| true),
            confirmable: computed(|| true),
            cancellable: computed(|| true),
            check_visible: computed(|| false),
            check_enabled: computed(|| false),
            current: Rc::new(|| true),
            changed: Rc::new(move |text| value.set(text)),
            confirm: Rc::new(|| {}),
            dismiss: Rc::new(|| {}),
            check: Rc::new(|| {}),
        },
        || "New name".into(),
    )
}

#[derive(Default)]
struct Field {
    id: Option<NodeId>,
    markers: std::collections::HashMap<String, NodeId>,
    selections: Vec<(NodeId, u32, u32)>,
    styles: std::collections::HashMap<NodeId, nsh_core::ViewStyle>,
}

impl Field {
    fn settle(&mut self, core: &mut Core<ApproxTextEngine>) {
        for _ in 0..24 {
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => core.component_layout(host, id, &listener, frame),
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            core.run_component_tasks();
            let Some(batch) = core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::Input { id, config } if self.id.is_none() => {
                        assert!(config.auto_focus && config.editable);
                        assert_eq!(config.submit(), SubmitBehavior::Submit);
                        self.id = Some(id);
                        core.component_event(id, EventKind::Focus, &EventPayload::None);
                    }
                    MountItem::Command {
                        id,
                        command: Command::SetSelection { start, end },
                    } => self.selections.push((id, start, end)),
                    MountItem::ViewProps { id, props } => {
                        if let Some(marker) = props.test_id {
                            self.markers.insert(marker.to_string(), id);
                        }
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn narrow_dialog_selects_the_utf16_name_once_in_both_appearances() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let size = Size::new(Points(320.0), Points(480.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_appearance(appearance);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| FixtureProps {
            short: false.into(),
        }));
        let mut field = Field::default();
        field.settle(&mut core);
        let id = field.id.expect("mounted naming input");
        let bounds = core.measure(id).unwrap();
        assert!(bounds.frame.size.width.0 > 100.0 && bounds.page.x.0 >= 0.0);
        assert!(bounds.page.x.0 + bounds.frame.size.width.0 <= 320.5);
        let style = &field.styles[&id];
        assert_eq!(style.border_radius, px(shape::CONTROL));
        assert_eq!(style.borders.widths.top, px(dimension::BORDER));
        assert_eq!(
            field.selections,
            [(id, 0, INITIAL.encode_utf16().count() as u32)]
        );
        assert!(core.component_event(
            id,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: "changed".into(),
                count: 1
            }
        ));
        core.component_event(id, EventKind::Blur, &EventPayload::None);
        core.component_event(id, EventKind::Focus, &EventPayload::None);
        field.settle(&mut core);
        assert_eq!(
            field.selections.len(),
            1,
            "refocus must not overwrite the user's selection"
        );
    }
}

#[test]
fn naming_dialog_keeps_a_bounded_scrollport_for_long_cjk_status() {
    let size = Size::new(Points(320.0), Points(200.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| FixtureProps {
        short: true.into(),
    }));
    let mut field = Field::default();
    field.settle(&mut core);
    let card = core.measure(field.markers["shared-naming-card"]).unwrap();
    let viewport = core.measure(field.markers["shared-naming-scroll"]).unwrap();
    assert!(card.page.y.0 >= space::MD - 0.5);
    assert!(card.page.y.0 + card.frame.size.height.0 <= size.height.0 - space::MD + 0.5);
    assert!(viewport.frame.size.height.0 > 0.0);
    assert!(
        viewport.page.y.0 + viewport.frame.size.height.0
            <= card.page.y.0 + card.frame.size.height.0 + 0.5
    );
}
