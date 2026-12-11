//! Installing plugins into a window.
//!
//! [`WindowHost`] is the only registry a window keeps: tabs by kind, pages by
//! id and frame observers in an explicitly ordered list. Installation validates
//! everything up front and returns a structured error, so a bad plugin list
//! fails at startup with a readable reason instead of at the first click.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt,
};

use octarium_ui_plugin_wire::{KindId, PluginManifest};

use crate::PageId;

use super::{
    FrameCx, FrameObserver, FrameOutcome, FramePhase, MenuCx, MenuEntry, PageContribution,
    PluginId, TabPlugin,
};

/// One plugin's window contribution.
#[derive(Default)]
pub struct WindowPlugin {
    pub tabs: Vec<Box<dyn TabPlugin>>,
    pub pages: Vec<PageContribution>,
    pub frame: Option<Box<dyn FrameObserver>>,
    pub frame_order: FrameOrder,
}

impl WindowPlugin {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tab(mut self, tab: impl TabPlugin) -> Self {
        self.tabs.push(Box::new(tab));
        self
    }

    pub fn page(mut self, page: PageContribution) -> Self {
        self.pages.push(page);
        self
    }

    pub fn frame(mut self, frame: impl FrameObserver) -> Self {
        self.frame = Some(Box::new(frame));
        self
    }

    pub fn frame_after(mut self, order: FrameOrder) -> Self {
        self.frame_order = order;
        self
    }
}

/// Explicit ordering of a frame observer relative to other plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameOrder {
    /// Run after these plugins' observers.
    pub after: Vec<PluginId>,
}

impl FrameOrder {
    pub fn after(ids: impl IntoIterator<Item = impl Into<PluginId>>) -> Self {
        Self {
            after: ids.into_iter().map(Into::into).collect(),
        }
    }
}

struct InstalledTab {
    plugin: PluginId,
    tab: Box<dyn TabPlugin>,
}

struct FrameEntry {
    plugin: PluginId,
    observer: Box<dyn FrameObserver>,
    order: FrameOrder,
}

/// Everything installed into one window.
#[derive(Default)]
pub struct WindowHost {
    manifests: Vec<PluginManifest>,
    plugins: HashSet<PluginId>,
    tabs: Vec<InstalledTab>,
    tab_index: HashMap<KindId, usize>,
    pages: Vec<PageContribution>,
    page_index: HashMap<PageId, usize>,
    frame: Vec<FrameEntry>,
}

impl WindowHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install one plugin's window contribution.
    ///
    /// Every check runs before anything is committed, so a refused plugin
    /// leaves the host unchanged.
    pub fn install(
        &mut self,
        manifest: PluginManifest,
        plugin: WindowPlugin,
    ) -> Result<(), PluginError> {
        if !manifest.accepts_schema() {
            return Err(PluginError::Schema {
                plugin: manifest.plugin.clone(),
                schema: manifest.schema,
                min: octarium_ui_plugin_wire::MIN_PLUGIN_SCHEMA_VERSION,
                max: octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION,
            });
        }
        let id = PluginId::new(manifest.plugin.clone());
        if self.plugins.contains(&id) {
            return Err(PluginError::DuplicatePlugin(manifest.plugin.clone()));
        }

        let mut declared = HashSet::new();
        for kind in &manifest.kinds {
            if !declared.insert(kind.clone()) {
                return Err(PluginError::DuplicateKind(kind.clone()));
            }
        }

        let mut incoming_kinds = HashSet::new();
        for tab in &plugin.tabs {
            let kind = tab.id();
            if self.tab_index.contains_key(&kind) || !incoming_kinds.insert(kind.clone()) {
                return Err(PluginError::DuplicateKind(kind));
            }
            if !declared.contains(&kind) {
                return Err(PluginError::UndeclaredKind {
                    plugin: manifest.plugin.clone(),
                    kind,
                });
            }
        }

        let mut primary: Vec<KindId> = self
            .tabs
            .iter()
            .filter(|installed| installed.tab.owns_primary())
            .map(|installed| installed.tab.id())
            .collect();
        primary.extend(
            plugin
                .tabs
                .iter()
                .filter(|tab| tab.owns_primary())
                .map(|tab| tab.id()),
        );
        if primary.len() > 1 {
            return Err(PluginError::PrimaryConflict(primary));
        }

        let mut incoming_pages = HashSet::new();
        for page in &plugin.pages {
            let page_id = page.descriptor.id;
            if self.page_index.contains_key(&page_id) || !incoming_pages.insert(page_id) {
                return Err(PluginError::DuplicatePage(page_id));
            }
        }

        let order = match &plugin.frame {
            Some(_) => {
                for after in &plugin.frame_order.after {
                    if after == &id {
                        return Err(PluginError::FrameCycle(vec![id.clone()]));
                    }
                    if !self.plugins.contains(after) {
                        return Err(PluginError::UnknownFrameDependency {
                            plugin: id.clone(),
                            after: after.clone(),
                        });
                    }
                }
                let mut nodes: Vec<(PluginId, FrameOrder)> = self
                    .frame
                    .iter()
                    .map(|entry| (entry.plugin.clone(), entry.order.clone()))
                    .collect();
                nodes.push((id.clone(), plugin.frame_order.clone()));
                Some(order_frames(&nodes)?)
            }
            None => None,
        };

        for tab in plugin.tabs {
            let kind = tab.id();
            self.tab_index.insert(kind, self.tabs.len());
            self.tabs.push(InstalledTab {
                plugin: id.clone(),
                tab,
            });
        }
        for page in plugin.pages {
            self.page_index.insert(page.descriptor.id, self.pages.len());
            self.pages.push(page);
        }
        if let Some(observer) = plugin.frame {
            self.frame.push(FrameEntry {
                plugin: id.clone(),
                observer,
                order: plugin.frame_order,
            });
            if let Some(order) = order {
                let position: HashMap<PluginId, usize> = order
                    .into_iter()
                    .enumerate()
                    .map(|(at, plugin)| (plugin, at))
                    .collect();
                self.frame.sort_by_key(|entry| {
                    position.get(&entry.plugin).copied().unwrap_or(usize::MAX)
                });
            }
        }
        self.plugins.insert(id);
        self.manifests.push(manifest);
        Ok(())
    }

    /// The plugin for one kind.
    pub fn tab(&self, kind: &KindId) -> Option<&dyn TabPlugin> {
        self.tab_index.get(kind).map(|&at| &*self.tabs[at].tab)
    }

    /// Every installed tab plugin in registration order.
    pub fn tabs(&self) -> impl Iterator<Item = &dyn TabPlugin> {
        self.tabs.iter().map(|installed| &*installed.tab)
    }

    /// Every menu entry, grouped by section and order, with duplicate ids
    /// refused.
    ///
    /// The menu is built on demand, so this is where a duplicate id is caught.
    pub fn menus(&self, cx: &MenuCx<'_>) -> Result<Vec<(KindId, MenuEntry)>, PluginError> {
        let mut entries = Vec::new();
        for installed in &self.tabs {
            let kind = installed.tab.id();
            let mut seen = HashSet::new();
            for entry in installed.tab.menu(cx) {
                if !seen.insert(entry.id) {
                    return Err(PluginError::DuplicateMenu {
                        kind: kind.clone(),
                        id: entry.id,
                    });
                }
                entries.push((installed.plugin.clone(), kind.clone(), entry));
            }
        }
        entries.sort_by(|(left_plugin, _, left), (right_plugin, _, right)| {
            section_order(left.section)
                .cmp(&section_order(right.section))
                .then(left.order.cmp(&right.order))
                .then(left_plugin.cmp(right_plugin))
                .then(left.id.cmp(right.id))
        });
        Ok(entries
            .into_iter()
            .map(|(_, kind, entry)| (kind, entry))
            .collect())
    }

    pub fn pages(&self) -> impl Iterator<Item = &PageContribution> {
        self.pages.iter()
    }

    pub fn page(&self, id: PageId) -> Option<&PageContribution> {
        self.page_index.get(&id).map(|&at| &self.pages[at])
    }

    pub fn manifests(&self) -> &[PluginManifest] {
        &self.manifests
    }

    /// Run every frame observer for one phase, in declared order.
    pub fn frame(&self, cx: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome {
        self.frame
            .iter()
            .fold(FrameOutcome::IDLE, |outcome, entry| {
                outcome.or(entry.observer.frame(cx, phase))
            })
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.pages.is_empty() && self.frame.is_empty()
    }
}

fn section_order(section: crate::dock::menu::DockMenuSection) -> usize {
    crate::dock::menu::DockMenuSection::ALL
        .iter()
        .position(|known| *known == section)
        .unwrap_or(usize::MAX)
}

/// Deterministic topological order of frame observers.
fn order_frames(nodes: &[(PluginId, FrameOrder)]) -> Result<Vec<PluginId>, PluginError> {
    let ids: Vec<PluginId> = nodes.iter().map(|(id, _)| id.clone()).collect();
    let mut edges = vec![Vec::new(); nodes.len()];
    let mut indegree = vec![0usize; nodes.len()];
    for (to, (_, order)) in nodes.iter().enumerate() {
        for after in &order.after {
            let Some(from) = ids.iter().position(|id| id == after) else {
                continue;
            };
            if from == to {
                return Err(PluginError::FrameCycle(vec![ids[to].clone()]));
            }
            edges[from].push(to);
            indegree[to] += 1;
        }
    }
    let mut ready: BTreeSet<usize> = (0..nodes.len()).filter(|&at| indegree[at] == 0).collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(at) = ready.pop_first() {
        order.push(ids[at].clone());
        for &next in &edges[at] {
            indegree[next] -= 1;
            if indegree[next] == 0 {
                ready.insert(next);
            }
        }
    }
    if order.len() != nodes.len() {
        let mut cycle: Vec<PluginId> = (0..nodes.len())
            .filter(|&at| indegree[at] > 0)
            .map(|at| ids[at].clone())
            .collect();
        cycle.sort();
        return Err(PluginError::FrameCycle(cycle));
    }
    Ok(order)
}

/// Why a plugin list was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginError {
    Schema {
        plugin: String,
        schema: u32,
        min: u32,
        max: u32,
    },
    DuplicatePlugin(String),
    DuplicateKind(KindId),
    UndeclaredKind {
        plugin: String,
        kind: KindId,
    },
    DuplicatePage(PageId),
    PrimaryConflict(Vec<KindId>),
    DuplicateMenu {
        kind: KindId,
        id: &'static str,
    },
    UnknownFrameDependency {
        plugin: PluginId,
        after: PluginId,
    },
    FrameCycle(Vec<PluginId>),
}

impl fmt::Display for PluginError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Schema {
                plugin,
                schema,
                min,
                max,
            } => write!(
                formatter,
                "plugin '{plugin}' speaks schema {schema}, this host reads {min}..={max}"
            ),
            Self::DuplicatePlugin(plugin) => {
                write!(formatter, "plugin '{plugin}' is installed twice")
            }
            Self::DuplicateKind(kind) => write!(formatter, "tab kind '{kind}' is installed twice"),
            Self::UndeclaredKind { plugin, kind } => write!(
                formatter,
                "plugin '{plugin}' contributes kind '{kind}' without declaring it"
            ),
            Self::DuplicatePage(page) => {
                write!(formatter, "page '{}' is contributed twice", page.0)
            }
            Self::PrimaryConflict(kinds) => {
                let names: Vec<&str> = kinds.iter().map(KindId::as_str).collect();
                write!(
                    formatter,
                    "more than one kind owns the primary surface: {}",
                    names.join(", ")
                )
            }
            Self::DuplicateMenu { kind, id } => {
                write!(formatter, "kind '{kind}' contributes menu id '{id}' twice")
            }
            Self::UnknownFrameDependency { plugin, after } => write!(
                formatter,
                "plugin '{plugin}' orders its frame after unknown plugin '{after}'"
            ),
            Self::FrameCycle(plugins) => {
                let names: Vec<&str> = plugins.iter().map(PluginId::as_str).collect();
                write!(formatter, "frame order is cyclic: {}", names.join(" -> "))
            }
        }
    }
}

impl std::error::Error for PluginError {}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::prelude::IntoElement;
    use octarium_ui_plugin_wire::HostFacts;

    use super::*;
    use crate::{
        PageDescriptor, Surface,
        dock::{
            menu::{DockMenuIcon, DockMenuSection},
            tiling::LeafId,
        },
        plugin::{
            Body, FrameOutcome, MenuEntry, TabCx, TabItem, TabKey, TabKind, TabParts,
            WindowCommands,
        },
        window::EventBus,
    };

    #[derive(Default)]
    struct NoCommands;

    impl WindowCommands for NoCommands {
        fn select(&self, _: &TabItem) {}
        fn place(&self, _: TabItem, _: Option<LeafId>) {}
        fn toggle_maximized(&self, _: LeafId) {}
        fn request_close(&self, _: &TabItem) {}
        fn restore_host(&self, _: &TabItem) {}
    }

    macro_rules! plugin_only {
        ($ty:ty) => {
            impl crate::plugin::TabClose for $ty {}
            impl crate::plugin::TabDrag for $ty {}
            impl crate::plugin::TabPersistence for $ty {}
        };
    }

    struct FakeTab {
        id: KindId,
        primary: bool,
    }

    plugin_only!(FakeTab);

    impl FakeTab {
        fn new(id: &'static str, primary: bool) -> Self {
            Self {
                id: KindId::from_static(id),
                primary,
            }
        }
    }

    impl TabKind for FakeTab {
        fn id(&self) -> KindId {
            self.id.clone()
        }

        fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
            None
        }

        fn body(&self) -> Body {
            Body::None
        }

        fn owns_primary(&self) -> bool {
            self.primary
        }

        fn menu(&self, _: &MenuCx<'_>) -> Vec<MenuEntry> {
            vec![MenuEntry {
                id: "open",
                section: DockMenuSection::Primary,
                order: 2,
                icon: DockMenuIcon::Named("plus"),
                label: octarium_i18n::message::UiText::verbatim("Open"),
                disabled: false,
            }]
        }
    }

    struct LoggingFrame(Rc<RefCell<Vec<&'static str>>>, &'static str);

    impl FrameObserver for LoggingFrame {
        fn frame(&self, _: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome {
            self.0.borrow_mut().push(self.1);
            let _ = phase;
            FrameOutcome::IDLE
        }
    }

    fn manifest(id: &str, kinds: impl IntoIterator<Item = &'static str>) -> PluginManifest {
        PluginManifest::builtin(id, kinds.into_iter().map(KindId::from_static))
    }

    fn cx<'a>(bus: &'a Rc<EventBus>, commands: &'a Rc<dyn WindowCommands>) -> MenuCx<'a> {
        MenuCx {
            tab: TabCx::new(
                HostFacts {
                    request: 1,
                    service: None,
                    selected: None,
                    connected: true,
                    observing: true,
                    accepted_snapshot: false,
                },
                bus,
                commands,
            ),
            leaf: None,
            copy: None,
        }
    }

    fn page(id: &'static str) -> PageContribution {
        PageContribution::new(
            Surface::Dock,
            PageDescriptor {
                id: PageId(id),
                title: octarium_i18n::message::MessageId::SubagentsHost,
                icon: "file",
            },
            || nsh_core::element::view().into_element(),
        )
    }

    #[test]
    fn one_plugin_installs_its_tabs_pages_and_frame_observer() {
        let mut host = WindowHost::new();
        assert!(host.is_empty());
        host.install(
            manifest("demo", ["demo"]),
            WindowPlugin::new()
                .tab(FakeTab::new("demo", false))
                .page(page("demo.page"))
                .frame(LoggingFrame(Rc::default(), "frame")),
        )
        .unwrap();
        assert_eq!(host.tabs().count(), 1);
        assert_eq!(host.tab(&KindId::from_static("demo")).unwrap().id(), "demo");
        assert!(host.page(PageId("demo.page")).is_some());
        assert_eq!(host.pages().count(), 1);
        assert_eq!(host.manifests().len(), 1);
    }

    #[test]
    fn a_duplicate_plugin_id_is_refused() {
        let mut host = WindowHost::new();
        host.install(manifest("demo", []), WindowPlugin::new())
            .unwrap();
        assert_eq!(
            host.install(manifest("demo", []), WindowPlugin::new()),
            Err(PluginError::DuplicatePlugin("demo".to_owned()))
        );
    }

    #[test]
    fn a_duplicate_kind_is_refused_even_inside_one_plugin() {
        let mut host = WindowHost::new();
        host.install(
            manifest("one", ["demo"]),
            WindowPlugin::new().tab(FakeTab::new("demo", false)),
        )
        .unwrap();
        let error = host
            .install(
                manifest("two", ["demo"]),
                WindowPlugin::new().tab(FakeTab::new("demo", false)),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PluginError::DuplicateKind(KindId::from_static("demo"))
        );

        let mut host = WindowHost::new();
        let error = host
            .install(
                manifest("one", ["demo"]),
                WindowPlugin::new()
                    .tab(FakeTab::new("demo", false))
                    .tab(FakeTab::new("demo", false)),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PluginError::DuplicateKind(KindId::from_static("demo"))
        );
    }

    #[test]
    fn a_kind_must_be_declared_in_its_manifest() {
        let mut host = WindowHost::new();
        let error = host
            .install(
                manifest("demo", []),
                WindowPlugin::new().tab(FakeTab::new("demo", false)),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PluginError::UndeclaredKind {
                plugin: "demo".to_owned(),
                kind: KindId::from_static("demo"),
            }
        );
        assert!(host.is_empty(), "a refused plugin leaves nothing behind");
    }

    #[test]
    fn a_manifest_outside_the_supported_schema_is_refused() {
        let mut manifest = manifest("demo", []);
        manifest.schema = octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION + 1;
        let mut host = WindowHost::new();
        assert!(matches!(
            host.install(manifest, WindowPlugin::new()).unwrap_err(),
            PluginError::Schema { .. }
        ));
    }

    #[test]
    fn a_duplicate_page_is_refused() {
        let mut host = WindowHost::new();
        host.install(
            manifest("one", []),
            WindowPlugin::new().page(page("shared")),
        )
        .unwrap();
        let error = host
            .install(
                manifest("two", []),
                WindowPlugin::new().page(page("shared")),
            )
            .unwrap_err();
        assert_eq!(error, PluginError::DuplicatePage(PageId("shared")));
    }

    #[test]
    fn two_primary_claims_conflict() {
        let mut host = WindowHost::new();
        host.install(
            manifest("one", ["one"]),
            WindowPlugin::new().tab(FakeTab::new("one", true)),
        )
        .unwrap();
        let error = host
            .install(
                manifest("two", ["two"]),
                WindowPlugin::new().tab(FakeTab::new("two", true)),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PluginError::PrimaryConflict(vec![
                KindId::from_static("one"),
                KindId::from_static("two")
            ])
        );
    }

    #[test]
    fn frame_dependencies_order_observers_and_a_cycle_is_refused() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut host = WindowHost::new();
        host.install(
            manifest("later", []),
            WindowPlugin::new().frame(LoggingFrame(log.clone(), "later")),
        )
        .unwrap();
        host.install(
            manifest("earlier", []),
            WindowPlugin::new()
                .frame(LoggingFrame(log.clone(), "earlier"))
                .frame_after(FrameOrder::after([PluginId::from("later")])),
        )
        .unwrap();
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let bus = Rc::new(EventBus::default());
        let frame = FrameCx {
            host: HostFacts {
                request: 1,
                service: None,
                selected: None,
                connected: true,
                observing: true,
                accepted_snapshot: false,
            },
            bus: &bus,
            commands: &commands,
        };
        host.frame(&frame, FramePhase::Poll);
        assert_eq!(*log.borrow(), ["later", "earlier"]);

        let error = host
            .install(
                manifest("loop", []),
                WindowPlugin::new()
                    .frame(LoggingFrame(log.clone(), "loop"))
                    .frame_after(FrameOrder::after([PluginId::from("loop")])),
            )
            .unwrap_err();
        assert_eq!(error, PluginError::FrameCycle(vec![PluginId::from("loop")]));
    }

    #[test]
    fn an_unknown_frame_dependency_is_refused() {
        let mut host = WindowHost::new();
        let error = host
            .install(
                manifest("demo", []),
                WindowPlugin::new()
                    .frame(LoggingFrame(Rc::default(), "frame"))
                    .frame_after(FrameOrder::after([PluginId::from("absent")])),
            )
            .unwrap_err();
        assert_eq!(
            error,
            PluginError::UnknownFrameDependency {
                plugin: PluginId::from("demo"),
                after: PluginId::from("absent"),
            }
        );
    }

    #[test]
    fn menus_are_sorted_by_section_then_order_and_duplicate_ids_are_refused() {
        struct SecondMenu;
        plugin_only!(SecondMenu);
        impl TabKind for SecondMenu {
            fn id(&self) -> KindId {
                KindId::from_static("second")
            }
            fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
                None
            }
            fn body(&self) -> Body {
                Body::None
            }
            fn menu(&self, _: &MenuCx<'_>) -> Vec<MenuEntry> {
                vec![MenuEntry {
                    id: "open",
                    section: DockMenuSection::Primary,
                    order: 1,
                    icon: DockMenuIcon::Named("plus"),
                    label: octarium_i18n::message::UiText::verbatim("Second"),
                    disabled: false,
                }]
            }
        }
        let mut host = WindowHost::new();
        host.install(
            manifest("first", ["first"]),
            WindowPlugin::new().tab(FakeTab::new("first", false)),
        )
        .unwrap();
        host.install(
            manifest("second", ["second"]),
            WindowPlugin::new().tab(SecondMenu),
        )
        .unwrap();
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let bus = Rc::new(EventBus::default());
        let entries = host.menus(&cx(&bus, &commands)).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].1.id, "open");
        assert_eq!(entries[0].0, KindId::from_static("second"));

        struct DuplicateMenu;
        plugin_only!(DuplicateMenu);
        impl TabKind for DuplicateMenu {
            fn id(&self) -> KindId {
                KindId::from_static("duplicate")
            }
            fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
                None
            }
            fn body(&self) -> Body {
                Body::None
            }
            fn menu(&self, _: &MenuCx<'_>) -> Vec<MenuEntry> {
                vec![
                    MenuEntry {
                        id: "same",
                        section: DockMenuSection::Primary,
                        order: 0,
                        icon: DockMenuIcon::Named("plus"),
                        label: octarium_i18n::message::UiText::verbatim("One"),
                        disabled: false,
                    },
                    MenuEntry {
                        id: "same",
                        section: DockMenuSection::Profile,
                        order: 0,
                        icon: DockMenuIcon::Named("plus"),
                        label: octarium_i18n::message::UiText::verbatim("Two"),
                        disabled: false,
                    },
                ]
            }
        }
        let mut host = WindowHost::new();
        host.install(
            manifest("duplicate", ["duplicate"]),
            WindowPlugin::new().tab(DuplicateMenu),
        )
        .unwrap();
        assert_eq!(
            host.menus(&cx(&bus, &commands)).unwrap_err(),
            PluginError::DuplicateMenu {
                kind: KindId::from_static("duplicate"),
                id: "same"
            }
        );
    }

    #[test]
    fn a_tab_is_addressed_by_its_key_not_its_payload() {
        let first = TabItem::bare(TabKey::new(KindId::from_static("demo"), "one"));
        let second = TabItem::new(TabKey::new(KindId::from_static("demo"), "two"), "payload");
        assert_ne!(first, second);
        assert_eq!(second.payload::<&'static str>(), Some(&"payload"));
    }
}
