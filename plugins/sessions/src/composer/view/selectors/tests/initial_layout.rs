//! A picker mounted before the window receives its first usable size.
use std::{cell::RefCell, collections::HashMap};

use morino_domain::settings::locale::SupportedLocale;
use morino_plugin_sdk::i18n::I18n;
use nsh_core::{EventKind, EventPayload, Size};

use super::*;

thread_local! {
    static NARROW_DRAFT_PICKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[component]
fn DraftPickerFixture() -> impl IntoElement {
    let narrow = NARROW_DRAFT_PICKER.get();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view().child(composer_picker(
        move || {
            if narrow {
                ComposerPickerKind::Thinking
            } else {
                ComposerPickerKind::Model
            }
        },
        copy.read_only(),
        PickerSearch::new(),
        || false,
        || "Draft picker".into(),
        || "Draft picker".into(),
        || {
            vec![ComposerPickerOption {
                id: "draft-option".into(),
                label: "Draft option".into(),
                mark: None,
                description: None,
                tooltip: None,
                aria_label: Some("Draft option".into()),
                group: None,
                selected: true,
                enabled: Rc::new(|| true),
                select: Rc::new(|| {}),
            }]
        },
    ))
}

#[test]
fn draft_picker_options_get_usable_width_after_initial_window_layout() {
    for (narrow, viewport_width, min_option_width) in [
        (false, 640.0, 290.0),
        (false, 240.0, 190.0),
        (true, 640.0, 135.0),
    ] {
        NARROW_DRAFT_PICKER.set(narrow);
        let initial = Size::new(Points(0.0), Points(0.0));
        let mut core = Core::new(ApproxTextEngine, initial);
        core.set_environment(nsh_core::element::Environment {
            window: initial,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<DraftPickerFixture>(|| ()));
        let mut labels = HashMap::new();
        let mut settle = |core: &mut Core<ApproxTextEngine>| {
            for _ in 0..16 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                if let Some(batch) = core.commit() {
                    for item in batch.items {
                        if let MountItem::ViewProps { id, props } = item
                            && let Some(label) = props.accessibility.label
                        {
                            labels.insert(label.to_string(), id);
                        }
                    }
                }
            }
            labels.clone()
        };
        let labels = settle(&mut core);
        let viewport = Size::new(Points(viewport_width), Points(480.0));
        core.set_viewport(viewport);
        settle(&mut core);
        assert!(core.component_event(
            labels["Draft picker"],
            EventKind::Press,
            &EventPayload::None
        ));
        let labels = settle(&mut core);
        let row = core
            .measure(labels["Draft option"])
            .expect("draft option layout");
        assert!(
            row.frame.size.width.0 >= min_option_width,
            "narrow={narrow}, viewport={viewport_width}, row={row:?}"
        );
        assert!(row.page.x.0 >= 0.0 && row.page.x.0 + row.frame.size.width.0 <= viewport_width);
    }
}
