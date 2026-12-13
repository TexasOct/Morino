//! Terminal as a surface plugin: one retained native panel per instance.

mod worker;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_surface::{
    frame::{
        LeafId, RetainedContent,
        close::{CloseJob, CloseKind},
    },
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, GuardKind, GuardLease, HostBridge, HostCommand,
        MountMode, OctariumPlugin, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
        PluginRegistry, ResourceKey, SurfaceSlot, TabPresentation,
    },
};
use octarium_ui_theme::{brand::agent_icon, design::FeedbackLevel, style};

pub use worker::TerminalLauncher;
use worker::{SharedState, TerminalBinding, shared_state};

use crate::view::{
    FocusRestore, KIND, RetainedTerminalHost, TerminalDock, TerminalFocus, TerminalFont,
    TerminalLeaf, TerminalTab, agent_product_name, close_kind,
};

/// The panel kind.
pub const TERMINAL_KIND: &str = "terminal";

/// Live terminal font preferences registered in `FrameServices` by the client host.
#[derive(Clone, Copy)]
pub struct TerminalFontService(pub Memo<TerminalFont>);

/// Installs the Terminal panel.
#[derive(Default)]
pub struct TerminalPlugin {
    state: SharedState,
}

impl TerminalPlugin {
    pub fn new() -> Self {
        Self::default()
    }
}

impl OctariumPlugin for TerminalPlugin {
    fn id(&self) -> &'static str {
        TERMINAL_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        registry
            .register_provider(Rc::new(TerminalProvider {
                state: self.state.clone(),
            }))
            .expect("the terminal kind is registered once");
    }
}

struct TerminalProvider {
    state: SharedState,
}

impl PanelProvider for TerminalProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(TERMINAL_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(true)
            .requires_backend(true)
            .close_order_weight(20)
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        let state = shared_state(&self.state);
        let scope = state.scope.get_untracked();
        let disabled = state.backend.is_none()
            || !host.snapshot.connected.get_untracked()
            || scope.workspace.is_none()
            || scope.service.is_none();
        let mut entries = vec![
            AddMenuEntry {
                id: "open-terminal",
                section: AddMenuSection::Primary,
                order: 10,
                icon: AddMenuIcon::Named("terminal"),
                label: UiText::message(MessageId::ShellOpenTerminal),
                disabled,
            },
            AddMenuEntry {
                id: "terminal-profiles",
                section: AddMenuSection::Profile,
                order: 0,
                icon: AddMenuIcon::Named("bot"),
                label: UiText::message(MessageId::ShellTerminalProfiles),
                disabled: true,
            },
        ];
        entries.extend(
            TerminalAgentKind::ALL
                .iter()
                .enumerate()
                .map(|(order, kind)| AddMenuEntry {
                    id: kind.name(),
                    section: AddMenuSection::Agent,
                    order: order as u16,
                    icon: AddMenuIcon::Element(agent_icon(*kind).into_element()),
                    label: UiText::verbatim(agent_product_name(*kind)),
                    disabled,
                }),
        );
        entries
    }

    fn invoke_add_menu(&self, id: &'static str, leaf: LeafId, host: HostBridge) {
        let agent = match id {
            "open-terminal" => None,
            "terminal-profiles" => return,
            other => {
                let Some(kind) = TerminalAgentKind::ALL
                    .iter()
                    .find(|kind| kind.name() == other)
                    .copied()
                else {
                    return;
                };
                Some(kind)
            }
        };
        let state = shared_state(&self.state);
        host.dispatch(HostCommand::FocusLeaf(leaf));
        let dispatch_host = host.clone();
        let sink: Rc<dyn Fn(HostCommand)> = Rc::new(move |cmd| dispatch_host.dispatch(cmd));
        if let Err(error) = state.open_terminal(&sink, agent) {
            host.dispatch(HostCommand::ShowToast {
                message: UiText::verbatim(error),
                level: FeedbackLevel::Error,
            });
        }
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let request = resource.key.parse::<u64>().unwrap_or_default();
        let state = shared_state(&self.state);

        // The IME guard follows the native composition pin for this window.
        let composing = state.mounts.composing();
        let lease = Rc::new(RefCell::new(None::<GuardLease>));
        let guard_owner = host.clone();
        let guard_slot = lease.clone();
        effect(move || {
            if composing.get() {
                if guard_slot.borrow().is_none() {
                    *guard_slot.borrow_mut() =
                        Some(guard_owner.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                guard_slot.borrow_mut().take();
            }
        });

        let projections = state.mounts.projections();
        let copy = host.snapshot.locale;
        let labels = computed(move || {
            projections.with(|map| {
                TerminalTab {
                    projection: map.get(&request).cloned(),
                    agent_kind: None,
                    copy: Some(copy),
                }
                .labels()
            })
        });
        let title = computed(move || labels.with(|l| l.title.clone()));
        let close_title = computed(move || labels.with(|l| l.close_title.clone()));
        let accessibility = computed(move || labels.with(|l| l.accessibility.clone()));
        let agent = computed(move || labels.with(|l| l.agent));
        let dirty: Memo<bool> = computed(|| false);

        Box::new(TerminalInstance {
            request,
            state,
            host,
            title,
            close_title,
            accessibility,
            agent,
            dirty,
            _guard: lease,
        })
    }
}

struct TerminalInstance {
    request: u64,
    state: Rc<TerminalBinding>,
    host: HostBridge,
    title: Memo<String>,
    close_title: Memo<String>,
    accessibility: Memo<String>,
    agent: Memo<Option<TerminalAgentKind>>,
    dirty: Memo<bool>,
    _guard: Rc<RefCell<Option<GuardLease>>>,
}

impl PanelInstance for TerminalInstance {
    fn mount(&self) -> AnyElement {
        let request = self.request;
        let state = self.state.clone();
        let host = self.host.clone();
        let binding_signal = signal_with(
            state
                .backend
                .as_ref()
                .and_then(|backend| backend.binding(request)),
            SignalEquals::Never,
        );
        if binding_signal.with_untracked(Option::is_none) && state.backend.is_some() {
            let poll_state = state.clone();
            set_interval(Duration::from_millis(16), move || {
                if !TerminalDock::can_reclaim(poll_state.mounts.composing().get_untracked()) {
                    return;
                }
                if let Some(next) = poll_state
                    .backend
                    .as_ref()
                    .and_then(|backend| backend.binding(request))
                    && binding_signal.with_untracked(|old| old.as_ref() != Some(&next))
                {
                    binding_signal.set(Some(next));
                }
            });
        }

        view()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .child(each(
                move || binding_signal.get().into_iter().collect::<Vec<_>>(),
                |binding| binding.request,
                move |live_binding, _| {
                    let binding = live_binding.get_untracked();
                    let req = binding.request;
                    if let Some(backend) = &state.backend {
                        let _ = backend.launch_if_idle(req);
                    }
                    let workspace = binding.scope.workspace().clone();
                    let mount = state.mounts.mount(req);
                    let composing = mount.composing();
                    let visible = host.snapshot.visible;
                    let focused = host.snapshot.focused;
                    let compact = host.snapshot.compact;
                    let copy = host.snapshot.locale;
                    let font_service = host
                        .service::<TerminalFontService>()
                        .map(|service| service.0);
                    let font_tokens = host.snapshot.font_tokens;
                    let font = computed(move || {
                        if let Some(service) = font_service {
                            service.get()
                        } else {
                            let mono = font_tokens.get().mono;
                            TerminalFont {
                                size: Some(f64::from(mono.size)),
                                ..TerminalFont::default()
                            }
                        }
                    });
                    let restore_focus = Rc::new(RefCell::new(None::<FocusRestore>));
                    let focus_register_slot = restore_focus.clone();
                    let focused_host = host.clone();
                    let focus_guards = host.guards().snapshot();
                    let focus_bridge = TerminalFocus {
                        register: Rc::new(move |restore| {
                            *focus_register_slot.borrow_mut() = Some(restore);
                        }),
                        focused: Rc::new(move || {
                            if !focused.get_untracked() {
                                focused_host.dispatch(HostCommand::FocusPanel(ResourceKey::new(
                                    TERMINAL_KIND,
                                    req.to_string(),
                                )));
                            }
                        }),
                        is_focused: Rc::new(move || visible.get() && focused.get()),
                        content_focused: Rc::new(move || {
                            focus_guards.with(|g| g.is_active(GuardKind::ModalConfirm))
                        }),
                    };
                    let open_file_host = host.clone();
                    let open_file_ws = workspace.clone();
                    let toast_host = host.clone();
                    let close_host = host.clone();
                    let leaf_id = host.snapshot.leaf_id;
                    let was_focused = Rc::new(Cell::new(false));
                    let body = KIND.retained_body(
                        binding,
                        |leaf: TerminalLeaf| {
                            leaf.with_file_open(Rc::new(move |target| {
                                let Some(path_str) = target.path.to_str() else {
                                    return false;
                                };
                                open_file_host.dispatch(HostCommand::OpenPanel {
                                    slot: SurfaceSlot::Tiling,
                                    resource: ResourceKey::new(
                                        "file",
                                        serde_json::json!({
                                            "workspace": open_file_ws,
                                            "file": path_str,
                                        })
                                        .to_string(),
                                    ),
                                    placement: PlacementHint::ReuseOrActive,
                                });
                                true
                            }))
                            .with_focus(focus_bridge)
                            .with_composing(composing)
                            .with_visibility(move || visible.get())
                            .with_touch_keys(compact)
                            .with_font(move || font.get())
                        },
                        RetainedTerminalHost {
                            copy,
                            recovery: Box::new(move |recovery| {
                                let last_failure = Cell::new(None::<u64>);
                                effect(move || {
                                    if let Some(failure) = recovery.failure.get()
                                        && last_failure.get() != Some(failure.id)
                                    {
                                        last_failure.set(Some(failure.id));
                                        toast_host.dispatch(HostCommand::ShowToast {
                                            message: UiText::verbatim(failure.message),
                                            level: FeedbackLevel::Error,
                                        });
                                    }
                                });
                            }),
                            publish: Box::new(move |projection| mount.publish(projection)),
                            focus: Box::new(move || {
                                let is_now = visible.get_untracked() && focused.get_untracked();
                                if is_now && !was_focused.replace(true) {
                                    if let Some(restore) = restore_focus.borrow().as_ref() {
                                        restore();
                                    }
                                } else if !is_now {
                                    was_focused.set(false);
                                }
                            }),
                            placement: leaf_id,
                            close_settled: Box::new(move |_| {
                                close_host.dispatch(HostCommand::CloseSelf);
                            }),
                        },
                    );
                    let focus = element_ref();
                    let activate = host.clone();
                    focus.on_focus_in(move || {
                        activate.dispatch(HostCommand::FocusPanel(ResourceKey::new(
                            TERMINAL_KIND,
                            req.to_string(),
                        )));
                    });
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .element_ref(&focus)
                        .child(octarium_ui_theme::native::clip_scope(focus, || 0.0, body))
                },
            ))
            .into_element()
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let agent = self.agent;
        Some(TabPresentation {
            title: self.title,
            close_title: self.close_title,
            accessibility: self.accessibility,
            dirty: self.dirty,
            decoration: Rc::new(move || {
                if let Some(kind) = agent.get() {
                    octarium_ui_theme::brand::agent_icon(kind).into_element()
                } else {
                    style::icon("terminal").into_element()
                }
            }),
        })
    }

    fn close_kind(&self) -> CloseKind {
        let request = self.request;
        let backend = self.state.backend.clone();
        self.state.mounts.projections().with(|projections| {
            close_kind(projections.get(&request), || {
                backend.as_ref().and_then(|b| b.close_state(request))
            })
        })
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(backend) = &self.state.backend else {
            return Ok(None);
        };
        if backend.unopened(self.request) {
            return Ok(None);
        }
        backend.admit_close(self.request)
    }

    fn handle_action(&self, action: &str, payload: &serde_json::Value) {
        match action {
            "focus" | "select" => {
                if let Some(request) = payload.as_u64() {
                    self.host.dispatch(HostCommand::FocusPanel(ResourceKey::new(
                        crate::view::KIND_NAME,
                        request.to_string(),
                    )));
                }
            }
            "open" => {
                let agent: Option<TerminalAgentKind> = payload
                    .get("agent")
                    .and_then(|agent| serde_json::from_value(agent.clone()).ok());
                let host = self.host.clone();
                let sink: Rc<dyn Fn(HostCommand)> = Rc::new(move |cmd| host.dispatch(cmd));
                let _ = self.state.open_terminal(&sink, agent);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
