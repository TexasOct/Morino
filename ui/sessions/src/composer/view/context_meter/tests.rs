use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

use nsh_core::{ApproxTextEngine, Core, MountItem, Points, Size, element::Root};

use super::*;

#[test]
fn token_counts_round_and_promote_across_k_m_b_boundaries() {
    for (count, display) in [
        (0, "0"),
        (999, "999"),
        (1_000, "1K"),
        (24_520, "24.5K"),
        (999_949, "999.9K"),
        (999_950, "1M"),
        (1_250_000, "1.3M"),
        (999_950_000, "1B"),
        (2_400_000_000, "2.4B"),
    ] {
        assert_eq!(compact_tokens(count), display);
    }
}

#[test]
fn status_color_tracks_window_saturation_thresholds() {
    assert_eq!(status_color(None), ColorRole::Accent);
    assert_eq!(status_color(Some(0.50)), ColorRole::Accent);
    assert_eq!(status_color(Some(0.80)), ColorRole::Warning);
    assert_eq!(status_color(Some(0.95)), ColorRole::Danger);
    assert_eq!(status_color(Some(1.10)), ColorRole::Danger);
}

#[component]
fn MeterFixture() -> impl IntoElement {
    let raw = signal(Some(ContextUsage {
        used: Some(42_000),
        window: Some(200_000),
        last: Some(TokenBreakdown {
            input: 38_000,
            cached_input: 12_000,
            cache_write_input: 0,
            output: 4_000,
            reasoning_output: 1_200,
            total: 42_000,
        }),
        total: Some(TokenBreakdown {
            input: 1_200_000,
            cached_input: 450_000,
            cache_write_input: 0,
            output: 50_000,
            reasoning_output: 12_000,
            total: 1_250_000,
        }),
    }));
    let usage = computed(move || raw.get());
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(Default::default()))),
        SignalEquals::Never,
    )
    .read_only();
    view()
        .w(px(400.0))
        .h(px(300.0))
        .p(px(20.0))
        .child(meter_from_usage(usage, computed(|| true), copy))
}

#[test]
fn pressing_meter_mounts_formatted_context_and_token_breakdown_popover() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let size = Size::new(Points(400.0), Points(300.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MeterFixture>(|| ()));

    let mut ids = HashMap::new();
    let mut frames = HashMap::new();
    let mut texts = HashMap::new();
    let settle = |core: &mut Core<ApproxTextEngine>,
                  ids: &mut HashMap<String, nsh_core::NodeId>,
                  frames: &mut HashMap<nsh_core::NodeId, nsh_core::Bounds<Points>>,
                  texts: &mut HashMap<nsh_core::NodeId, String>| {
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
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    MountItem::Text { id, text, .. } => {
                        texts.insert(id, text.text.to_string());
                    }
                    MountItem::Delete { id } => {
                        texts.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    };

    settle(&mut core, &mut ids, &mut frames, &mut texts);
    let target = ids["session-context-meter"];
    core.component_event(
        target,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    clock.advance_to(nsh_core::time::now() + Duration::from_millis(700));
    settle(&mut core, &mut ids, &mut frames, &mut texts);

    let values: Vec<&str> = texts.values().map(String::as_str).collect();
    assert!(values.contains(&"21.0%"), "missing percent: {values:?}");
    for label in ["Used", "Window", "Remaining"] {
        assert!(values.contains(&label), "missing {label} label: {values:?}");
    }
    assert!(
        values.contains(&"42K") && values.contains(&"200K") && values.contains(&"158K"),
        "missing compact context values: {values:?}"
    );
    assert!(
        values.contains(&"1.3M"),
        "missing compact session total: {values:?}"
    );
    assert!(
        values.contains(&"1.2M"),
        "missing compact input breakdown: {values:?}"
    );
    assert!(
        values.contains(&"450K"),
        "missing compact cached breakdown: {values:?}"
    );
    assert!(
        values.contains(&"50K"),
        "missing compact output breakdown: {values:?}"
    );
    assert!(
        values.contains(&"12K"),
        "missing compact reasoning breakdown: {values:?}"
    );
    assert!(
        !values.contains(&"Cache write"),
        "zero breakdown fields should stay omitted: {values:?}"
    );

    let track = frames[&ids["session-context-bar-track"]];
    let fill = frames[&ids["session-context-bar-fill"]];
    assert_eq!(
        track.size.height.0,
        octarium_ui_kit::style::dimension::COMPOSER_CONTEXT_BAR
    );
    let ratio = fill.size.width.0 / track.size.width.0;
    assert!(
        (ratio - 0.21).abs() < 0.01,
        "fill tracks the used fraction: track={track:?}, fill={fill:?}"
    );
    assert!(
        fill.size.width.0 <= track.size.width.0 + 0.5,
        "fill never exceeds its track"
    );
}
