//! Retained Select triggers and popup captions fit without a wall of theme pills.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

use nsh_core::{
    AccessibilityRole, ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId,
    ViewProps, ViewStyle, element::Root,
};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::{I18n, message::UiValue};

use super::*;

thread_local! {
    static LOCALE: RefCell<SupportedLocale> = const { RefCell::new(SupportedLocale::EnUs) };
}

fn catalog() -> SyntaxCatalogView {
    SyntaxCatalogView {
        owner: SyntaxOwner(1),
        syntax_revision: 1,
        theme_revision: 1,
        diagnostics: vec![],
        themes: [
            "A very long imported syntax theme name for readable selection",
            "Catppuccin Frappé",
            "Catppuccin Macchiato",
            "Catppuccin Latte",
            "Catppuccin Mocha",
            "Dracula",
            "GitHub",
            "Nord",
            "One Half Dark",
            "One Half Light",
            "Base16 Ocean Dark",
        ]
        .into_iter()
        .enumerate()
        .map(|(id, name)| SyntaxThemeOption {
            id: format!("theme:{id}"),
            name: name.into(),
        })
        .collect(),
    }
}

#[component]
fn Fixture() -> impl IntoElement {
    let panel = SettingsPanel::new(Err("fixture".into()));
    let locale = LOCALE.with(|value| *value.borrow());
    let copy = RefCell::new(I18n::new(locale));
    panel.set_copy(Rc::new(move |id, args| {
        let args = args
            .iter()
            .map(|(key, value)| (*key, UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        copy.borrow_mut().tr(id, &args)
    }));
    panel.attach_syntax_resources(
        catalog(),
        SyntaxActions {
            reload: Rc::new(|| Err("fixture".into())),
            import: None,
        },
    );
    panel.choose_syntax_theme(false, Some("theme:2".into()));
    view()
        .flex_col()
        .w_full()
        .gap(px(16.0))
        .child(options(panel.clone(), false))
        .child(options(panel, true))
}

#[derive(Default)]
struct Mounted {
    props: HashMap<NodeId, ViewProps>,
    styles: HashMap<NodeId, ViewStyle>,
    images: HashSet<NodeId>,
    texts: HashMap<NodeId, String>,
    parents: HashMap<NodeId, NodeId>,
}
impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.props.insert(id, *props);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Image { id, .. } | MountItem::Canvas { id, .. } => {
                        self.images.insert(id);
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => {
                        self.props.entry(id).or_default().accessibility.label = Some(label);
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Delete { id } => {
                        self.props.remove(&id);
                        self.styles.remove(&id);
                        self.images.remove(&id);
                        self.texts.remove(&id);
                        self.parents.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn settle(&mut self, core: &mut Core<ApproxTextEngine>) {
        self.collect(core);
        for _ in 0..8 {
            let mut events = vec![];
            core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    _ => {}
                }
            }
            core.run_component_tasks();
            self.collect(core);
        }
    }
    fn triggers(&self) -> Vec<NodeId> {
        let mut ids = self
            .props
            .iter()
            .filter_map(|(id, p)| {
                (p.accessibility.role == AccessibilityRole::Combobox).then_some(*id)
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }
    fn option(&self, title: &str) -> NodeId {
        self.props
            .iter()
            .find_map(|(id, p)| {
                (p.accessibility.role == AccessibilityRole::Option
                    && p.accessibility.label.as_deref() == Some(title))
                .then_some(*id)
            })
            .unwrap_or_else(|| panic!("missing popup option {title}"))
    }
    fn check_marker(&self, option: NodeId, selected: bool) {
        let markers = self
            .images
            .iter()
            .filter_map(|image| {
                let marker = *self.parents.get(image)?;
                let mut ancestor = marker;
                while let Some(parent) = self.parents.get(&ancestor) {
                    if *parent == option {
                        return Some(marker);
                    }
                    ancestor = *parent;
                }
                None
            })
            .collect::<Vec<_>>();
        assert_eq!(markers.len(), 1, "one reserved check marker per option");
        assert_eq!(
            self.styles
                .get(&markers[0])
                .map_or_else(|| ViewStyle::default().opacity, |style| style.opacity),
            if selected { 1.0 } else { 0.0 }
        );
    }
    fn check_popup(&self, core: &Core<ApproxTextEngine>, width: f32) {
        let lists = self
            .props
            .iter()
            .filter_map(|(id, props)| {
                (props.accessibility.role == AccessibilityRole::Listbox).then_some(*id)
            })
            .collect::<Vec<_>>();
        assert_eq!(lists.len(), 1, "one open popup list");
        let bounds = core.measure(lists[0]).unwrap();
        assert!(bounds.frame.size.width.0 > 0.0 && bounds.frame.size.height.0 > 0.0);
        assert!(
            bounds.page.x.0 >= -0.1
                && bounds.page.x.0 + bounds.frame.size.width.0 <= width + 0.1
                && bounds.page.y.0 >= -0.1
                && bounds.page.y.0 + bounds.frame.size.height.0 <= 1000.1,
            "popup list escapes viewport {width}: {bounds:?}"
        );
    }
    fn press(&mut self, core: &mut Core<ApproxTextEngine>, id: NodeId) {
        assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
        self.settle(core);
    }
    fn value(&self, id: NodeId) -> Option<&str> {
        self.props[&id]
            .accessibility
            .value
            .as_ref()
            .and_then(|v| v.text.as_deref())
    }
    fn check(&self, core: &Core<ApproxTextEngine>, width: f32) {
        assert_eq!(
            self.triggers().len(),
            2,
            "exactly one selector per appearance"
        );
        for id in self.triggers() {
            let bounds = core.measure(id).unwrap();
            assert!(
                bounds.page.x.0 >= -0.1
                    && bounds.page.x.0 + bounds.frame.size.width.0 <= width + 0.1,
                "trigger outside {width}: {bounds:?}"
            );
            assert!(bounds.frame.size.height.0 >= 38.0);
        }
        for (id, caption) in &self.texts {
            let Some(bounds) = core.measure(*id) else {
                continue;
            };
            if bounds.frame.size.height.0 <= 0.0 {
                continue;
            }
            assert!(
                bounds.page.x.0 >= -0.1
                    && bounds.page.x.0 + bounds.frame.size.width.0 <= width + 0.1,
                "caption {caption:?} outside {width}: {bounds:?}"
            );
            if let Some(parent) = self.parents.get(id).and_then(|p| core.measure(*p)) {
                assert!(
                    bounds.frame.origin.x.0 >= -0.1
                        && bounds.frame.origin.x.0 + bounds.frame.size.width.0
                            <= parent.frame.size.width.0 + 0.1,
                    "caption {caption:?} escapes parent: {bounds:?} in {parent:?}"
                );
            }
        }
    }
}

#[test]
fn theme_selectors_and_popup_names_fit_across_resize_and_locales() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        for font_scale in [1.0, 2.0] {
            LOCALE.with(|slot| *slot.borrow_mut() = locale);
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(720.0), Points(1000.0)),
            );
            core.set_environment(nsh_core::element::Environment {
                window: nsh_core::Size::new(Points(720.0), Points(1000.0)),
                os: nsh_core::element::Os::MacOs,
                idiom: nsh_core::element::Idiom::Desktop,
                font_scale,
                ..Default::default()
            });
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut mounted = Mounted::default();
            mounted.settle(&mut core);
            let ids = mounted.triggers();
            let light = ids
                .iter()
                .copied()
                .find(|id| mounted.value(*id) == Some("Catppuccin Macchiato"))
                .unwrap();
            let dark = *ids.iter().find(|id| **id != light).unwrap();
            let dark_before = mounted.value(dark).unwrap().to_owned();
            for width in [720.0, 360.0, 240.0, 720.0] {
                core.set_viewport(nsh_core::Size::new(Points(width), Points(1000.0)));
                mounted.settle(&mut core);
                assert_eq!(mounted.triggers(), ids, "resize retains selectors");
                mounted.check(&core, width);
                mounted.press(&mut core, light);
                mounted.check_popup(&core, width);
                let selected = mounted.option("Catppuccin Macchiato");
                mounted.check_marker(selected, true);
                mounted.check_marker(mounted.option(&catalog().themes[0].name), false);
                mounted.press(&mut core, selected);
            }
            mounted.press(&mut core, light);
            assert_eq!(
                mounted.props[&light].accessibility.state.expanded,
                Some(true)
            );
            let selected = mounted.option("Catppuccin Macchiato");
            assert!(mounted.props[&selected].accessibility.state.selected);
            let long_name = &catalog().themes[0].name;
            let choice = mounted.option(long_name);
            assert!(!mounted.props[&choice].accessibility.state.selected);
            mounted.check(&core, 720.0);
            mounted.press(&mut core, choice);
            assert_eq!(
                mounted.props[&light].accessibility.state.expanded,
                Some(false)
            );
            assert_eq!(mounted.value(light), Some(long_name.as_str()));
            assert_eq!(
                mounted.value(dark),
                Some(dark_before.as_str()),
                "light choice cannot change dark mode"
            );
            mounted.press(&mut core, light);
            let choice = mounted.option(long_name);
            assert!(mounted.props[&choice].accessibility.state.selected);
            mounted.check_marker(choice, true);
            mounted.check_marker(mounted.option("Catppuccin Macchiato"), false);
            mounted.press(&mut core, choice);
            mounted.check(&core, 720.0);
        }
    }
}
