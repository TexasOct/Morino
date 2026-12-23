//! Real compact native-image mount with the bounded asynchronous decoder.
use std::{collections::HashMap, sync::atomic::Ordering, time::Instant};

use nsh_core::{
    ApproxTextEngine, Core, MountItem, NodeId, Points, TouchEvent, TouchPhase, TouchPoint,
    element::Root,
};
use tokio::runtime::{Builder, Runtime};

use super::{super::super::tests::TEST_LOCK, *};

mod viewer;

fn labels() -> ImageLabels {
    ImageLabels {
        open: "Open image".into(),
        preview: "Image preview".into(),
        close: "Close preview".into(),
        loading: "Loading tile".into(),
        unavailable: "Unavailable tile".into(),
        ..ImageLabels::default()
    }
}
fn compact_body() -> AnyElement {
    let shown = signal(true);
    view()
        .w_full()
        .flex_col()
        .child(
            nsh_core::element::input()
                .test_id("retained-viewer-input")
                .default_value("unchanged draft")
                .h(px(24.0)),
        )
        .child(
            button()
                .accessibility_label(Some("remove tile".into()))
                .on_press(move || shown.set(false)),
        )
        .child(when(
            move || shown.get(),
            move || {
                mount_compact(
                    "compact-test",
                    ImageRequest::new(
                        super::super::super::tests::png(1024, 256).into(),
                        "image/jpeg",
                        "real image",
                    ),
                    64.0,
                    labels,
                )
            },
        ))
        .into_element()
}
#[component]
fn Compact() -> impl IntoElement {
    compact_body()
}
#[component]
fn TranscriptThumb() -> impl IntoElement {
    let available = signal(None);
    view()
        .w_full()
        .flex_col()
        .on_layout(move |bounds: &Bounds<Points>| available.set(Some(bounds.size.width.0)))
        .child(mount_transcript_thumbnail(
            "transcript-thumb",
            ImageRequest::new(
                super::super::super::tests::png(1024, 256).into(),
                "image/png",
                "panorama",
            ),
            64.0,
            available.read_only(),
            labels,
        ))
}

#[test]
fn transcript_thumbnail_uses_the_decoded_aspect_without_replacing_the_trigger() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (mut core, mut m) = core::<TranscriptThumb>(&runtime);
    let (&trigger, _) = m
        .labels
        .iter()
        .find(|(_, label)| label.contains("Open image · panorama"))
        .unwrap();
    m.pump(&mut core, |m| m.images.len() == 1);
    let (&image, _) = m.images.iter().next().unwrap();
    let frame = m.frames[&trigger];
    assert_eq!((frame.size.width.0, frame.size.height.0), (128.0, 40.0));
    let raster = m.frames[&image].size;
    assert!(
        (raster.width.0 - 126.0).abs() <= 1.0 && (raster.height.0 - 38.0).abs() <= 1.0,
        "raster frame: {raster:?}"
    );
    core.set_viewport(nsh_core::Size::new(Points(60.0), Points(400.0)));
    m.pump(&mut core, |m| m.frames[&trigger].size.width.0 == 60.0);
    assert!(m.focusable[&trigger] && m.images.contains_key(&image));
    assert!(m.frames[&image].size.width.0 <= 58.5);
}

#[component]
fn Broken() -> impl IntoElement {
    mount_compact(
        "broken",
        ImageRequest::new(Arc::from(&b"not an image"[..]), "image/png", "broken image"),
        64.0,
        labels,
    )
}

#[component]
fn DocumentImageFailure() -> impl IntoElement {
    let mut image = nsh_base::text_view::Image::new("/tmp/agent-shot.png");
    image.alt = "diagram".into();
    view()
        .w_full()
        .child(mount_document_image("document-image", &image, None, labels))
}
#[test]
fn document_image_failure_states_the_failure_beside_its_alt() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (mut core, mut m) = core::<DocumentImageFailure>(&runtime);
    m.pump(&mut core, |m| {
        m.texts
            .values()
            .any(|text| text.contains("Unavailable tile"))
    });
    assert!(
        m.texts
            .values()
            .any(|text| text == "diagram · Unavailable tile"),
        "{:?}",
        m.texts
    );
}
#[derive(Default)]
struct Mounted {
    images: HashMap<NodeId, nsh_core::ImageSource>,
    inputs: HashMap<NodeId, String>,
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    parents: HashMap<NodeId, NodeId>,
    labels: HashMap<NodeId, String>,
    descriptions: HashMap<NodeId, String>,
    focusable: HashMap<NodeId, bool>,
    texts: HashMap<NodeId, String>,
    modals: HashMap<NodeId, nsh_core::ModalConfig>,
    focus: Vec<NodeId>,
    ids: HashMap<String, NodeId>,
    keymap: Option<Arc<nsh_core::keymap::Keymap>>,
}
impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        // Native hosts return measured layout callbacks after each commit.
        for _ in 0..8 {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Image {
                            id,
                            source: Some(source),
                            ..
                        } => {
                            self.images.insert(id, source);
                        }
                        MountItem::InputValue { id, text, .. } => {
                            self.inputs.insert(id, text);
                        }
                        MountItem::Frame { id, frame } => {
                            self.frames.insert(id, frame);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            self.parents.insert(child, parent);
                        }
                        MountItem::ViewProps { id, props } => {
                            self.ids.retain(|_, node| *node != id);
                            if let Some(name) = props.test_id.as_deref() {
                                self.ids.insert(name.to_owned(), id);
                            }
                            self.focusable.insert(id, props.focus_stop(true));
                            if let Some(description) = props.accessibility.description {
                                self.descriptions.insert(id, description.to_string());
                            }
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(id, label.to_string());
                            }
                        }
                        MountItem::AccessibilityLabel {
                            id,
                            label: Some(label),
                        } => {
                            self.labels.insert(id, label.to_string());
                        }
                        MountItem::Text { id, text, .. } => {
                            self.texts.insert(id, text.text.to_string());
                        }
                        MountItem::ModalConfig { id, config } => {
                            self.modals.insert(id, config);
                        }
                        MountItem::Command {
                            id,
                            command: nsh_core::Command::Focus,
                        } => {
                            self.focus.push(id);
                        }
                        MountItem::Keymap(keymap) => self.keymap = Some(keymap),
                        MountItem::Delete { id } => {
                            self.ids.retain(|_, node| *node != id);
                            self.images.remove(&id);
                            self.inputs.remove(&id);
                            self.frames.remove(&id);
                            self.labels.remove(&id);
                            self.descriptions.remove(&id);
                            self.texts.remove(&id);
                            self.modals.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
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
        }
    }
    fn pump(&mut self, core: &mut Core<ApproxTextEngine>, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            core.run_component_tasks();
            self.collect(core);
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("image did not settle: {:?}", self.labels);
    }
    fn press(&mut self, core: &mut Core<ApproxTextEngine>, id: NodeId) {
        assert!(core.component_event(
            id,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        self.collect(core);
    }
    fn command(&self, key: &str) -> Option<u32> {
        let stroke = nsh_core::keymap::Keystroke::parse_with(key, true).unwrap();
        self.keymap.as_ref()?.find(stroke, true, false).fired()
    }
    fn key(&mut self, core: &mut Core<ApproxTextEngine>, key: &str) {
        let id = self
            .command(key)
            .expect("viewer key overrides input editing");
        assert!(core.component_event(
            nsh_core::ROOT_ID,
            nsh_core::EventKind::KeyCommand,
            &nsh_core::EventPayload::Value(nsh_core::PayloadValue::Number(id as f64)),
        ));
        self.collect(core);
    }
    fn touch(
        &mut self,
        core: &mut Core<ApproxTextEngine>,
        canvas: NodeId,
        phase: TouchPhase,
        timestamp: f64,
        x: f32,
        y: f32,
    ) {
        core.component_event(
            nsh_core::ROOT_ID,
            nsh_core::EventKind::Touch,
            &nsh_core::EventPayload::Touch(Box::new(TouchEvent {
                phase,
                timestamp,
                activated: None,
                modifiers: Default::default(),
                points: vec![TouchPoint {
                    id: 7,
                    target: canvas,
                    path: if phase == TouchPhase::Start {
                        vec![canvas]
                    } else {
                        vec![]
                    },
                    page: point(px(x), px(y)),
                    location: point(px(x), px(y)),
                    changed: true,
                    pointer_type: PointerType::Mouse,
                    pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                        0.5
                    } else {
                        0.0
                    },
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }],
            })),
        );
        self.collect(core);
    }
    fn png(&self, id: NodeId) -> image::RgbaImage {
        let source = &self.images[&id];
        let bytes = source
            .data
            .as_ref()
            .expect("admitted in-memory PNG")
            .bytes();
        assert_eq!(image::guess_format(bytes).unwrap(), image::ImageFormat::Png);
        image::load_from_memory(bytes).unwrap().into_rgba8()
    }
}
fn core<C: nsh_core::element::Component<Props = ()>>(
    runtime: &Runtime,
) -> (Core<ApproxTextEngine>, Mounted) {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.set_task_runtime(runtime.handle().clone());
    core.mount_root(&Root::new::<C>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    (core, m)
}
#[test]
fn compact_uses_admitted_png_independent_pools_full_modal_and_exact_focus_restore() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (mut core, mut m) = core::<Compact>(&runtime);
    let trigger = *m
        .labels
        .iter()
        .find(|(_, s)| s.contains("Open image · real image"))
        .unwrap()
        .0;
    assert!(m.focusable[&trigger]);
    assert_eq!(
        (
            m.frames[&trigger].size.width.0,
            m.frames[&trigger].size.height.0
        ),
        (64.0, 64.0)
    );
    m.pump(&mut core, |m| m.images.len() == 1);
    let thumb = *m.images.keys().next().unwrap();
    let raster = m.png(thumb);
    assert_eq!((raster.width(), raster.height()), (512, 128));
    assert_eq!(&raster.as_raw()[..4], &[10, 20, 30, 255]);
    assert!(m.frames[&thumb].size.width.0 <= 64.0 && m.frames[&thumb].size.height.0 <= 64.0);
    let thumb_pool = super::super::super::budget(Resolution::Thumbnail);
    let full_pool = super::super::super::budget(Resolution::Full);
    assert_eq!(thumb_pool.bytes.load(Ordering::Relaxed), 512 * 128 * 4);
    assert_eq!(full_pool.bytes.load(Ordering::Relaxed), 0);
    assert!(core.component_event(
        thumb,
        nsh_core::EventKind::Load,
        &nsh_core::EventPayload::Image(nsh_core::Size::new(
            nsh_core::geometry::DevicePixels(512),
            nsh_core::geometry::DevicePixels(128)
        ))
    ));
    m.collect(&mut core);
    assert!(!m.labels[&trigger].contains("Loading tile"));
    assert!(core.component_event(
        thumb,
        nsh_core::EventKind::Error,
        &nsh_core::EventPayload::Error {
            message: "platform failure".into()
        }
    ));
    m.collect(&mut core);
    assert!(m.labels[&trigger].contains("Unavailable tile: platform failure"));
    assert_eq!(m.frames[&trigger].size.height.0, 64.0);
    m.press(&mut core, trigger);
    m.pump(&mut core, |m| m.images.len() == 2);
    let full = *m.images.keys().find(|id| **id != thumb).unwrap();
    let raster = m.png(full);
    assert_eq!((raster.width(), raster.height()), (1024, 256));
    assert_eq!(full_pool.bytes.load(Ordering::Relaxed), 1024 * 256 * 4);
    let (&modal, config) = m.modals.iter().next().unwrap();
    assert!(config.close_on_escape);
    assert_eq!(m.labels[&modal], "real image");
    assert!(core.component_event(
        modal,
        nsh_core::EventKind::RequestClose,
        &nsh_core::EventPayload::None
    ));
    m.collect(&mut core);
    assert!(!m.images.contains_key(&full));
    assert!(m.focus.contains(&trigger));
    assert_eq!(full_pool.bytes.load(Ordering::Relaxed), 0);
    assert_eq!(thumb_pool.bytes.load(Ordering::Relaxed), 512 * 128 * 4);
    // Reopen, close by the explicit native button and restore the same trigger.
    m.press(&mut core, trigger);
    m.pump(&mut core, |m| m.images.len() == 2);
    let close = *m
        .labels
        .iter()
        .find(|(_, s)| s.as_str() == "Close preview")
        .unwrap()
        .0;
    m.press(&mut core, close);
    assert_eq!(m.focus.last(), Some(&trigger));
    assert_eq!(m.images.len(), 1);
    // Removing an occurrence while its full viewer is open disposes BOTH
    // branches; no orphan modal or late focus request may survive the trigger.
    m.press(&mut core, trigger);
    m.pump(&mut core, |m| m.images.len() == 2);
    let focus_count = m.focus.len();
    let remove = *m
        .labels
        .iter()
        .find(|(_, s)| s.as_str() == "remove tile")
        .unwrap()
        .0;
    m.press(&mut core, remove);
    assert!(m.images.is_empty());
    assert!(m.modals.is_empty());
    assert_eq!(m.focus.len(), focus_count);
    assert_eq!(thumb_pool.bytes.load(Ordering::Relaxed), 0);
    assert_eq!(full_pool.bytes.load(Ordering::Relaxed), 0);
    assert_eq!(super::super::super::DECODERS.load(Ordering::Relaxed), 0);
}
#[test]
fn pending_permit_wait_cancels_on_unmount_and_errors_remain_bounded_inspectable() {
    let _lock = TEST_LOCK.lock().unwrap();
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let a = DecoderPermit::acquire().unwrap();
    let b = DecoderPermit::acquire().unwrap();
    let (mut core, mut m) = core::<Compact>(&runtime);
    core.run_component_tasks();
    m.collect(&mut core);
    assert!(m.images.is_empty());
    let remove = *m
        .labels
        .iter()
        .find(|(_, s)| s.as_str() == "remove tile")
        .unwrap()
        .0;
    m.press(&mut core, remove);
    drop(a);
    drop(b);
    std::thread::sleep(Duration::from_millis(60));
    core.run_component_tasks();
    m.collect(&mut core);
    assert!(
        m.images.is_empty(),
        "cancelled waiter never decodes/publishes later"
    );
    assert_eq!(super::super::super::DECODERS.load(Ordering::Relaxed), 0);
    let (mut core, mut m) = self::core::<Broken>(&runtime);
    m.pump(&mut core, |m| {
        m.labels.values().any(|l| l.contains("Unavailable tile:"))
    });
    let (&trigger, _) = m
        .labels
        .iter()
        .find(|(_, l)| l.contains("Open image · broken image"))
        .unwrap();
    assert_eq!(
        (
            m.frames[&trigger].size.width.0,
            m.frames[&trigger].size.height.0
        ),
        (64.0, 64.0)
    );
    assert!(m.images.is_empty());
    assert!(m.texts.values().any(|s| s.starts_with("Unavailable tile:")));
}

#[test]
fn mount_tab_image_decodes_full_image_and_opens_viewer_on_press() {
    #[component]
    fn TabImageFixture() -> impl IntoElement {
        mount_tab_image(
            "tab-img",
            ImageRequest::new(
                super::super::super::tests::png(6, 4).into(),
                "image/png",
                "tab.png",
            ),
            labels,
        )
    }

    let runtime = Runtime::new().unwrap();
    let (mut core, mut m) = core::<TabImageFixture>(&runtime);
    m.pump(&mut core, |m| !m.images.is_empty());
    let (&image_id, _) = m.images.iter().next().unwrap();
    assert_eq!(m.png(image_id).dimensions(), (6, 4));
    assert!(m.texts.values().any(|t| t.contains("6 × 4")));
    let (&canvas_trigger, _) = m
        .labels
        .iter()
        .find(|(_, label)| label.contains("Open image · tab.png"))
        .unwrap();
    m.press(&mut core, canvas_trigger);
    m.pump(&mut core, |m| {
        m.labels.values().any(|l| l == "Close preview")
    });
}
