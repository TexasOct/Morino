//! Stable Dock bodies for logical sessions and their independently keyed composers.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::SessionKey;
use octarium_ui_window::dock::{
    retained::RetainedContent,
    retained_tile_body,
    tiling::{LeafId, Projection},
};
use octarium_ui_window::{
    pane::PaneItem,
    placement::{LeafSurface, Placements},
};

use super::{HostId, SessionComposerHost, SessionInstance};

type HostLeaf = Rc<dyn Fn(&HostId) -> Option<LeafId>>;
type FocusFirst = Rc<dyn Fn(&[SessionComposerHost])>;
type SessionReading =
    Box<dyn Fn(SessionKey, Memo<Vec<SessionComposerHost>>, Memo<bool>, Memo<bool>) -> AnyElement>;

pub struct SessionDock {
    pub instances: Signal<Vec<SessionInstance>>,
    pub hosts: Signal<Vec<SessionComposerHost>>,
    pub projection: Memo<Projection>,
    pub workspace_visible: Memo<bool>,
    pub host_leaf: HostLeaf,
    pub placements: Signal<Placements>,
    pub primary_surface: Rc<dyn Fn(LeafId) -> bool>,
    pub focus_first: FocusFirst,
    pub native_clip_guard: Rc<dyn Fn() -> Box<dyn std::any::Any>>,
    pub reading: SessionReading,
}

impl RetainedContent for SessionDock {
    type Reclaim<'a> = super::ComposerReclaim<'a>;

    fn can_reclaim(facts: super::ComposerReclaim<'_>) -> bool {
        facts.allowed()
    }

    fn mount(self) -> AnyElement {
        let instances = self.instances;
        let dock = Rc::new(self);
        each(
            move || instances.get(),
            |instance| instance.key.clone(),
            move |instance, _| {
                let _guard = (dock.native_clip_guard)();
                let instance = instance.get_untracked();
                let hosts = instance.hosts(dock.hosts);
                let host_leaf = dock.host_leaf.clone();
                let leaf = computed(move || {
                    hosts.with(|hosts| hosts.iter().find_map(|h| host_leaf(&h.id)))
                });
                let projection = dock.projection;
                let rect = computed(move || {
                    let leaf = leaf.get()?;
                    projection.with(|p| {
                        p.leaves
                            .iter()
                            .find(|(known, _)| *known == leaf)
                            .map(|(_, rect)| *rect)
                    })
                });
                let workspace_visible = dock.workspace_visible;
                let placements = dock.placements;
                let primary_surface = dock.primary_surface.clone();
                let key = instance.key.clone();
                let reading_visible = computed(move || {
                    workspace_visible.get()
                        && rect.get().is_some()
                        && leaf.get().is_some_and(|leaf| {
                            placements.with(|placements| {
                                placements.presents(
                                    &key.workspace,
                                    leaf,
                                    &PaneItem::session(key.clone()),
                                    primary_surface(leaf),
                                    LeafSurface::Primary,
                                )
                            })
                        })
                });
                let visible = computed(move || {
                    rect.get().is_some()
                        && (reading_visible.get()
                            || hosts.with(|hosts| {
                                hosts.iter().any(|host| host.composer.composing().get())
                            }))
                });
                let focus = element_ref();
                let focus_first = dock.focus_first.clone();
                focus.on_focus_in(move || {
                    let hosts = hosts.get_untracked();
                    focus_first(&hosts);
                });
                let render = dock.clone();
                retained_tile_body(
                    &focus,
                    move || {
                        let rect = rect.get().unwrap_or_default();
                        [rect.x, rect.y, rect.width, rect.height]
                    },
                    move || visible.get(),
                )
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(octarium_ui_theme::native::clip_scope(
                    focus,
                    || 0.0,
                    move || {
                        provide_context(octarium_ui_theme::style::AnimationActive(reading_visible));
                        (render.reading)(instance.key.clone(), hosts, reading_visible, visible)
                    },
                ))
            },
        )
    }
}

/// Key composer rows by exact opening identity and dispose their owner with the mount.
pub fn retained_composers<E: IntoElement + 'static>(
    hosts: impl Fn() -> Vec<SessionComposerHost> + 'static,
    mount_hosts: bool,
    row: impl Fn(SessionComposerHost) -> E + 'static,
) -> AnyElement {
    each(
        hosts,
        |host| host.id.clone(),
        move |host, _| {
            let host = host.get_untracked();
            if mount_hosts {
                host.mount();
            }
            row(host)
        },
    )
}
