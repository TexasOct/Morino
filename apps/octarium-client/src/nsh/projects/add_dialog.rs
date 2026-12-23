//! Unified Paseo-inspired "Add project" modal with host switcher, segmented
//! Existing / Clone / New folder tabs, daemon-proxied directory search, and
//! local-only native folder browser button.
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

use nsh_base::MenuEvent;
use nsh_core::{keymap::When, overlay::Align, prelude::*};
use octarium_api::ServiceId;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_kit::{
    badge::{connection_dot, host_dot},
    button::{ButtonSize, ButtonTone, reactive_button, with_guarded_availability},
    control::segmented_track,
    design::FeedbackLevel,
    input::{search_field_frame, search_inner_input},
    menu::{fit_menu_body, fit_menu_popup_style},
    occlusion::{self, menu, region},
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, space, surface::BADGE,
        typography, weight,
    },
};
use octarium_ui_surface::{
    frame::dialog,
    plugin::{GuardKind, GuardLease, LinkPhase, format_user_error_text, is_link_failure_text},
};
use octarium_ui_workspace::{
    runtime::{HostBrowseReply, HostCloneRepoReply, HostCreateDirReply},
    snapshot::{DaemonRow, Snapshot},
};
use octarium_wire::host_paths::WireHostDirectoryEntry;

use crate::{
    nsh::{
        app::{Locale, tr},
        shell::ShellState,
    },
    runtime::WorkspaceHandle,
};

const BROWSE_LIMIT: u32 = 30;
const DEBOUNCE_MS: u64 = 120;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Tab {
    #[default]
    Existing,
    Clone,
    NewFolder,
}

#[derive(Clone, PartialEq)]
struct ConnectedHost {
    key: String,
    name: String,
    service: ServiceId,
    request: u64,
    local: bool,
    address: Option<String>,
    rtt: Option<Duration>,
    index: usize,
}

fn tr_args(copy: Locale, id: MessageId, args: &[(&'static str, UiValue)]) -> String {
    copy.with(|i| i.borrow_mut().tr(id, args))
}

fn host_display_name(row: &DaemonRow) -> String {
    row.hostname
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| row.label.clone())
}

fn format_rtt(rtt: Duration) -> String {
    let micros = rtt.as_micros();
    if micros < 1_000 {
        format!("{micros}µs")
    } else if micros < 1_000_000 {
        format!("{}ms", (micros + 500) / 1_000)
    } else {
        format!("{:.1}s", rtt.as_secs_f64())
    }
}

fn connected_hosts(state: &ShellState) -> Vec<ConnectedHost> {
    state.link.model.with(|m| {
        m.daemons
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                if !row.connected {
                    return None;
                }
                let service = row.service.clone()?;
                let local = row.endpoint.is_local();
                let address = row
                    .endpoint
                    .remote_address()
                    .map(|(h, p)| format!("{h}:{p}"));
                Some(ConnectedHost {
                    key: row.key.clone(),
                    name: host_display_name(row),
                    service,
                    request: m.request,
                    local,
                    address,
                    rtt: row.link_health.and_then(|h| h.last_round_trip),
                    index,
                })
            })
            .collect()
    })
}

fn target_host_connected(model: Signal<Snapshot>, service: &ServiceId) -> bool {
    model.try_get().is_none_or(|m| {
        if m.daemons.is_empty() {
            m.connected
        } else {
            m.daemons
                .iter()
                .any(|d| d.connected && d.service.as_ref() == Some(service))
        }
    })
}

fn resolve_active_host(
    hosts: &[ConnectedHost],
    selected_key: Option<&str>,
) -> Option<ConnectedHost> {
    selected_key
        .and_then(|key| hosts.iter().find(|h| h.key == key).cloned())
        .or_else(|| hosts.first().cloned())
}

fn expand_preview_path(parent: &str, name: &str) -> String {
    let p = parent.trim();
    let n = name.trim();
    if p.is_empty() {
        n.to_owned()
    } else if n.is_empty() {
        p.to_owned()
    } else {
        octarium_paths::remote::remote_join(p, n)
    }
}

fn derive_repo_folder(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed
        .rsplit(['/', ':'])
        .next()?
        .trim_end_matches(".git")
        .trim();
    (!last.is_empty() && last != "." && last != "..").then(|| last.to_owned())
}

fn resolve_typed_path(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home.map(|h| {
            let base = h.to_string_lossy();
            PathBuf::from(octarium_paths::remote::remote_join(&base, rest))
        });
    }
    octarium_paths::remote::is_remote_absolute(trimmed).then(|| PathBuf::from(trimmed))
}

fn format_dialog_error(copy: Locale, raw: &str) -> String {
    let formatted = format_user_error_text(raw, LinkPhase::Disconnected);
    copy.with(|i| i.borrow_mut().render(&formatted))
}

fn keycap(child: impl IntoElement) -> View {
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .min_w(px(20.0))
        .h(px(20.0))
        .px(px(space::XS))
        .rounded(px(shape::TAB))
        .bg(style::neutral(BADGE))
        .child(child)
}

type OnAddedCallback = Rc<dyn Fn()>;

/// Modal state for the unified Add Project dialog.
#[derive(Clone, Copy)]
pub(in crate::nsh) struct AddProjectModal {
    pub(in crate::nsh) open: Signal<bool>,
    preferred_host: Signal<Option<String>>,
    on_added: Stored<RefCell<Option<OnAddedCallback>>>,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl AddProjectModal {
    pub(in crate::nsh) fn new() -> Self {
        Self {
            open: signal(false),
            preferred_host: signal(None),
            on_added: stored(RefCell::new(None)),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn open(
        &self,
        state: &ShellState,
        preferred_host_key: Option<String>,
        on_added: Rc<dyn Fn()>,
    ) {
        if state.blocked() || self.open.get_untracked() {
            return;
        }
        let lease = state.guards().acquire(GuardKind::ModalConfirm);
        self.modal_guard
            .with(|slot| *slot.borrow_mut() = Some(lease));
        self.preferred_host.set(preferred_host_key);
        self.on_added
            .with(|slot| *slot.borrow_mut() = Some(on_added));
        self.open.set(true);
    }

    pub(in crate::nsh) fn close(&self) {
        self.modal_guard.with(|slot| slot.borrow_mut().take());
        self.on_added.with(|slot| slot.borrow_mut().take());
        if self.open.try_get() == Some(true) {
            let _ = self.open.try_set(false);
        }
    }
}

pub(in crate::nsh) fn add_project_modal(state: ShellState, copy: Locale) -> impl IntoElement {
    let dialog_state = use_context::<AddProjectModal>().expect("add project modal state");
    let guards = state.guards().clone();
    let notifications = state.notifications;

    let tab = signal(Tab::Existing);
    let selected_host_key = signal(None::<String>);
    let host_menu_open = signal(false);
    let host_menu_height = signal(None::<f32>);
    let menu_closed_at = stored(Cell::new(None::<Instant>));

    let search = signal(String::new());
    let entries = signal(Vec::<WireHostDirectoryEntry>::new());
    let selected_idx = signal(0usize);
    let browse_loading = signal(false);
    let browse_error = signal(None::<String>);
    let submit_error = signal(None::<String>);
    let home_dir = signal(None::<PathBuf>);
    let default_parent = signal(String::new());

    let clone_url = signal(String::new());
    let clone_parent = signal(String::new());
    let clone_name = signal(String::new());

    let new_parent = signal(String::new());
    let new_name = signal(String::new());

    let composing = signal(false);
    let pending = signal(false);
    let pending_kind = signal(Tab::Existing);

    let query_seq = stored(Cell::new(0u64));
    let active_browse = stored(RefCell::new(None::<(u64, ServiceId, HostBrowseReply)>));
    let active_create = stored(RefCell::new(None::<(ServiceId, HostCreateDirReply)>));
    let active_clone = stored(RefCell::new(None::<(ServiceId, HostCloneRepoReply)>));
    let ime_guard = stored(RefCell::new(None::<GuardLease>));

    effect(move || {
        let active = dialog_state.open.get() && composing.get();
        ime_guard.with(|slot| {
            let mut slot = slot.borrow_mut();
            if active {
                if slot.is_none() {
                    *slot = Some(guards.acquire(GuardKind::ImeComposition));
                }
            } else {
                slot.take();
            }
        });
    });

    let poll_state = state.clone();
    set_interval(Duration::from_millis(40), move || {
        if !dialog_state.open.get_untracked() {
            return;
        }
        let browse_done = active_browse.with(|slot| {
            let mut slot = slot.borrow_mut();
            let (seq, service, reply) = slot.as_ref()?;
            match reply.try_recv() {
                Ok(res) => {
                    let item = (*seq, service.clone(), res);
                    slot.take();
                    Some(item)
                }
                Err(TryRecvError::Disconnected) => {
                    let item = (
                        *seq,
                        service.clone(),
                        Err("Directory lookup stopped".into()),
                    );
                    slot.take();
                    Some(item)
                }
                Err(TryRecvError::Empty) => None,
            }
        });
        if let Some((seq, service, res)) = browse_done {
            let hosts = connected_hosts(&poll_state);
            let current = resolve_active_host(&hosts, selected_host_key.get_untracked().as_deref());
            if seq == query_seq.with(|c| c.get())
                && current.as_ref().is_some_and(|h| h.service == service)
            {
                browse_loading.set(false);
                match res {
                    Ok(ok) => {
                        home_dir.set(Some(ok.home_dir.as_path().to_path_buf()));
                        let suggested = ok
                            .default_parent_dir
                            .as_path()
                            .to_string_lossy()
                            .into_owned();
                        if default_parent.with_untracked(String::is_empty) {
                            default_parent.set(suggested.clone());
                        }
                        if clone_parent.with_untracked(String::is_empty) {
                            clone_parent.set(suggested.clone());
                        }
                        if new_parent.with_untracked(String::is_empty) {
                            new_parent.set(suggested);
                        }
                        selected_idx.set(0);
                        entries.set(ok.entries);
                        browse_error.set(None);
                    }
                    Err(error) => {
                        entries.set(Vec::new());
                        if is_link_failure_text(&error) {
                            if let Some(connection) = &poll_state.link.connection {
                                connection.probe_offline_daemons();
                            }
                            browse_error.set(Some(tr(copy, MessageId::ShellReconnecting)));
                        } else if error.to_lowercase().contains("unsupported")
                            || error.to_lowercase().contains("does not serve")
                        {
                            browse_error
                                .set(Some(tr(copy, MessageId::AddProjectBrowseUnsupported)));
                        } else {
                            browse_error.set(Some(format_dialog_error(copy, &error)));
                        }
                    }
                }
            }
        }
    });

    let trigger_browse = {
        let state = state.clone();
        Rc::new(move |raw_query: String, delay_ms: u64| {
            let next_seq = query_seq.with(|c| {
                let n = c.get().wrapping_add(1);
                c.set(n);
                n
            });
            let hosts = connected_hosts(&state);
            let Some(host) =
                resolve_active_host(&hosts, selected_host_key.get_untracked().as_deref())
            else {
                browse_loading.set(false);
                entries.set(Vec::new());
                return;
            };
            let Some(connection) = state.link.connection.clone() else {
                browse_loading.set(false);
                return;
            };
            if connection.feature::<WorkspaceHandle>().is_none() {
                browse_loading.set(false);
                return;
            }
            browse_loading.set(true);
            browse_error.set(None);
            let service = host.service;
            let owner = Owner::current();
            if delay_ms == 0 {
                let Some(handle) = connection.feature::<WorkspaceHandle>() else {
                    browse_loading.set(false);
                    return;
                };
                match handle.host_browse_directories(service.clone(), raw_query, BROWSE_LIMIT) {
                    Ok(reply) => {
                        active_browse
                            .with(|slot| *slot.borrow_mut() = Some((next_seq, service, reply)));
                    }
                    Err(error) => {
                        browse_loading.set(false);
                        if is_link_failure_text(&error) {
                            connection.probe_offline_daemons();
                            browse_error.set(Some(tr(copy, MessageId::ShellReconnecting)));
                        } else {
                            browse_error.set(Some(format_dialog_error(copy, &error)));
                        }
                    }
                }
                return;
            }
            owner.run(|| {
                spawn(async move {
                    nsh_core::element::timer(Duration::from_millis(delay_ms)).await;
                    if !dialog_state.open.try_get().unwrap_or(false)
                        || query_seq.with(|c| c.get()) != next_seq
                    {
                        return;
                    }
                    let Some(handle) = connection.feature::<WorkspaceHandle>() else {
                        let _ = browse_loading.try_set(false);
                        return;
                    };
                    match handle.host_browse_directories(service.clone(), raw_query, BROWSE_LIMIT) {
                        Ok(reply) => {
                            active_browse
                                .with(|slot| *slot.borrow_mut() = Some((next_seq, service, reply)));
                        }
                        Err(error) => {
                            let _ = browse_loading.try_set(false);
                            if is_link_failure_text(&error) {
                                connection.probe_offline_daemons();
                                let _ = browse_error
                                    .try_set(Some(tr(copy, MessageId::ShellReconnecting)));
                            } else {
                                let _ =
                                    browse_error.try_set(Some(format_dialog_error(copy, &error)));
                            }
                        }
                    }
                });
            });
        })
    };

    let last_browsed_service = stored(RefCell::new(None::<ServiceId>));
    {
        let state = state.clone();
        let trigger_browse = trigger_browse.clone();
        effect(move || {
            if !dialog_state.open.get() {
                last_browsed_service.with(|slot| slot.borrow_mut().take());
                return;
            }
            let preferred = selected_host_key.get();
            let hosts = connected_hosts(&state);
            let active_service =
                resolve_active_host(&hosts, preferred.as_deref()).map(|host| host.service);
            let Some(service) = active_service else {
                last_browsed_service.with(|slot| slot.borrow_mut().take());
                return;
            };
            let already_browsed =
                last_browsed_service.with(|slot| slot.borrow().as_ref() == Some(&service));
            let already_fetching = active_browse.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|(_, inflight, _)| inflight == &service)
            });
            if !already_browsed && !already_fetching {
                last_browsed_service.with(|slot| *slot.borrow_mut() = Some(service));
                trigger_browse(search.get_untracked(), 0);
            }
        });
    }

    let scrim = region(move || dialog_state.open.get());
    let card = region(move || dialog_state.open.get());
    when(
        move || dialog_state.open.get(),
        move || {
            cleanup(move || {
                active_browse.with(|s| s.borrow_mut().take());
                active_create.with(|s| s.borrow_mut().take());
                active_clone.with(|s| s.borrow_mut().take());
                dialog_state.close();
            });
            tab.set(Tab::Existing);
            host_menu_open.set(false);
            menu_closed_at.with(|c| c.set(None));
            search.set(String::new());
            entries.set(Vec::new());
            selected_idx.set(0);
            browse_error.set(None);
            submit_error.set(None);
            home_dir.set(None);
            default_parent.set(String::new());
            clone_url.set(String::new());
            clone_parent.set(String::new());
            clone_name.set(String::new());
            new_parent.set(String::new());
            new_name.set(String::new());
            composing.set(false);
            pending.set(false);
            selected_host_key.set(dialog_state.preferred_host.get_untracked());
            trigger_browse(String::new(), 0);

            let dismiss = move || {
                if !composing.get_untracked() && !pending.get_untracked() {
                    host_menu_open.set(false);
                    dialog_state.close();
                }
            };

            let browse_for_keys = trigger_browse.clone();
            on_back_press(move || {
                if host_menu_open.get_untracked() {
                    host_menu_open.set(false);
                } else {
                    dismiss();
                }
                true
            });
            effect(move || {
                if !host_menu_open.get() {
                    on_key_with(
                        "escape",
                        KeyOptions {
                            when: When::Always,
                            repeat: false,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            let just_closed_menu = menu_closed_at.with(|c| {
                                c.get()
                                    .is_some_and(|t| t.elapsed() < Duration::from_millis(200))
                            });
                            if !just_closed_menu {
                                dismiss();
                            }
                        },
                    );
                }
            });
            on_key_with(
                "mod+1",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| {
                    if !composing.get_untracked() && !pending.get_untracked() {
                        tab.set(Tab::Existing);
                    }
                },
            );
            on_key_with(
                "mod+2",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| {
                    if !composing.get_untracked() && !pending.get_untracked() {
                        tab.set(Tab::Clone);
                    }
                },
            );
            on_key_with(
                "mod+3",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| {
                    if !composing.get_untracked() && !pending.get_untracked() {
                        tab.set(Tab::NewFolder);
                    }
                },
            );
            effect(move || {
                if tab.get() == Tab::Existing && !host_menu_open.get() {
                    let browse_for_keys = browse_for_keys.clone();
                    on_key_with(
                        "down",
                        KeyOptions {
                            when: When::Always,
                            repeat: true,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !composing.get_untracked() {
                                let len = entries.with_untracked(Vec::len);
                                if len > 0 {
                                    let cur = selected_idx.get_untracked();
                                    selected_idx.set((cur + 1).min(len - 1));
                                }
                            }
                        },
                    );
                    on_key_with(
                        "up",
                        KeyOptions {
                            when: When::Always,
                            repeat: true,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !composing.get_untracked() {
                                let cur = selected_idx.get_untracked();
                                selected_idx.set(cur.saturating_sub(1));
                            }
                        },
                    );
                    on_key_with(
                        "tab",
                        KeyOptions {
                            when: When::Always,
                            repeat: false,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !composing.get_untracked() {
                                let next_path = entries.with_untracked(|list| {
                                    let entry = list.get(selected_idx.get_untracked())?;
                                    let base = entry.display_path.trim_end_matches('/');
                                    Some(if base.is_empty() {
                                        "/".to_owned()
                                    } else {
                                        format!("{base}/")
                                    })
                                });
                                if let Some(next_path) = next_path {
                                    search.set(next_path.clone());
                                    browse_for_keys(next_path, 0);
                                }
                            }
                        },
                    );
                }
            });

            let search_field = element_ref();
            let clone_url_field = element_ref();
            let new_name_field = element_ref();
            let owner = Owner::current();

            let register_path = {
                let state = state.clone();
                Rc::new(move |host: ConnectedHost, path: PathBuf| {
                    let Some(connection) = state.link.connection.clone() else {
                        return;
                    };
                    let model = state.link.model;
                    submit_error.set(None);
                    pending.set(true);
                    owner.run(|| {
                        spawn(async move {
                            let result: Result<bool, String> = async {
                                let receipt = connection.add_project(
                                    path,
                                    host.request,
                                    host.service.clone(),
                                )?;
                                loop {
                                    if !dialog_state.open.try_get().unwrap_or(false)
                                        || !target_host_connected(model, &host.service)
                                    {
                                        return Ok(false);
                                    }
                                    match receipt.try_recv() {
                                        Ok(res) => {
                                            let _ = res?;
                                            return Ok(true);
                                        }
                                        Err(TryRecvError::Empty) => {
                                            nsh_core::element::timer(Duration::from_millis(30))
                                                .await;
                                        }
                                        Err(TryRecvError::Disconnected) => {
                                            return Err("Project registration stopped".into());
                                        }
                                    }
                                }
                            }
                            .await;
                            let _ = pending.try_set(false);
                            match result {
                                Ok(true) => {
                                    let cb = dialog_state.on_added.with(|s| s.borrow_mut().take());
                                    dialog_state.close();
                                    if let Some(on_added) = cb {
                                        on_added();
                                    }
                                }
                                Ok(false) => dialog_state.close(),
                                Err(reason) => {
                                    if is_link_failure_text(&reason) {
                                        connection.probe_offline_daemons();
                                    }
                                    let _ = submit_error
                                        .try_set(Some(format_dialog_error(copy, &reason)));
                                }
                            }
                        });
                    });
                })
            };

            let submit_state = state.clone();
            let submit_register = register_path.clone();
            let submit = Rc::new(move || {
                if pending.get_untracked() || composing.get_untracked() {
                    return;
                }
                let hosts = connected_hosts(&submit_state);
                let Some(host) =
                    resolve_active_host(&hosts, selected_host_key.get_untracked().as_deref())
                else {
                    return;
                };
                match tab.get_untracked() {
                    Tab::Existing => {
                        let chosen = entries.with_untracked(|list| {
                            list.get(selected_idx.get_untracked())
                                .map(|entry| entry.path.to_path_buf())
                        });
                        let raw = search.with_untracked(|s| s.trim().to_owned());
                        let typed = home_dir
                            .with_untracked(|home| resolve_typed_path(&raw, home.as_deref()));
                        let Some(path) = chosen.or(typed) else {
                            return;
                        };
                        pending_kind.set(Tab::Existing);
                        submit_register(host, path);
                    }
                    Tab::Clone => {
                        let url = clone_url.with_untracked(|s| s.trim().to_owned());
                        let parent = clone_parent.with_untracked(|s| s.trim().to_owned());
                        let name = clone_name.with_untracked(|s| {
                            let t = s.trim();
                            (!t.is_empty()).then(|| t.to_owned())
                        });
                        if url.is_empty() || parent.is_empty() {
                            return;
                        }
                        let Some(handle) = submit_state
                            .link
                            .connection
                            .as_ref()
                            .and_then(|conn| conn.feature::<WorkspaceHandle>())
                        else {
                            return;
                        };
                        let Some(connection) = submit_state.link.connection.clone() else {
                            return;
                        };
                        let model = submit_state.link.model;
                        pending_kind.set(Tab::Clone);
                        submit_error.set(None);
                        pending.set(true);
                        match handle.host_clone_repository(host.service.clone(), url, parent, name)
                        {
                            Ok(clone_reply) => {
                                active_clone.with(|s| {
                                    *s.borrow_mut() = Some((host.service.clone(), clone_reply));
                                });
                                owner.run(|| {
                                    spawn(async move {
                                        let result: Result<bool, String> = async {
                                            let cloned_path = loop {
                                                if !dialog_state.open.try_get().unwrap_or(false)
                                                    || !target_host_connected(model, &host.service)
                                                {
                                                    return Ok(false);
                                                }
                                                let polled = active_clone.with(|slot| {
                                                    let mut slot = slot.borrow_mut();
                                                    let Some((_, reply)) = slot.as_ref() else {
                                                        return Some(Err("Clone canceled".into()));
                                                    };
                                                    match reply.try_recv() {
                                                        Ok(res) => {
                                                            slot.take();
                                                            Some(res)
                                                        }
                                                        Err(TryRecvError::Disconnected) => {
                                                            slot.take();
                                                            Some(Err(
                                                                "Repository clone stopped".into()
                                                            ))
                                                        }
                                                        Err(TryRecvError::Empty) => None,
                                                    }
                                                });
                                                if let Some(res) = polled {
                                                    break res?.path.to_path_buf();
                                                }
                                                nsh_core::element::timer(Duration::from_millis(50))
                                                    .await;
                                            };
                                            let receipt = connection.add_project(
                                                cloned_path,
                                                host.request,
                                                host.service.clone(),
                                            )?;
                                            loop {
                                                if !dialog_state.open.try_get().unwrap_or(false)
                                                    || !target_host_connected(model, &host.service)
                                                {
                                                    return Ok(false);
                                                }
                                                match receipt.try_recv() {
                                                    Ok(res) => {
                                                        let _ = res?;
                                                        return Ok(true);
                                                    }
                                                    Err(TryRecvError::Empty) => {
                                                        nsh_core::element::timer(
                                                            Duration::from_millis(30),
                                                        )
                                                        .await;
                                                    }
                                                    Err(TryRecvError::Disconnected) => {
                                                        return Err(
                                                            "Project registration stopped".into()
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        .await;
                                        let _ = pending.try_set(false);
                                        match result {
                                            Ok(true) => {
                                                let cb = dialog_state
                                                    .on_added
                                                    .with(|s| s.borrow_mut().take());
                                                dialog_state.close();
                                                if let Some(on_added) = cb {
                                                    on_added();
                                                }
                                            }
                                            Ok(false) => dialog_state.close(),
                                            Err(reason) => {
                                                if is_link_failure_text(&reason) {
                                                    connection.probe_offline_daemons();
                                                }
                                                let _ = submit_error.try_set(Some(
                                                    format_dialog_error(copy, &reason),
                                                ));
                                            }
                                        }
                                    });
                                });
                            }
                            Err(error) => {
                                pending.set(false);
                                if is_link_failure_text(&error) {
                                    connection.probe_offline_daemons();
                                }
                                submit_error.set(Some(format_dialog_error(copy, &error)));
                            }
                        }
                    }
                    Tab::NewFolder => {
                        let parent = new_parent.with_untracked(|s| s.trim().to_owned());
                        let name = new_name.with_untracked(|s| s.trim().to_owned());
                        if parent.is_empty() || name.is_empty() {
                            return;
                        }
                        let Some(handle) = submit_state
                            .link
                            .connection
                            .as_ref()
                            .and_then(|conn| conn.feature::<WorkspaceHandle>())
                        else {
                            return;
                        };
                        let Some(connection) = submit_state.link.connection.clone() else {
                            return;
                        };
                        let model = submit_state.link.model;
                        pending_kind.set(Tab::NewFolder);
                        submit_error.set(None);
                        pending.set(true);
                        match handle.host_create_directory(host.service.clone(), parent, name) {
                            Ok(create_reply) => {
                                active_create.with(|s| {
                                    *s.borrow_mut() = Some((host.service.clone(), create_reply));
                                });
                                owner.run(|| {
                                    spawn(async move {
                                        let result: Result<bool, String> = async {
                                            let created_path = loop {
                                                if !dialog_state.open.try_get().unwrap_or(false)
                                                    || !target_host_connected(model, &host.service)
                                                {
                                                    return Ok(false);
                                                }
                                                let polled = active_create.with(|slot| {
                                                    let mut slot = slot.borrow_mut();
                                                    let Some((_, reply)) = slot.as_ref() else {
                                                        return Some(Err(
                                                            "Folder creation canceled".into(),
                                                        ));
                                                    };
                                                    match reply.try_recv() {
                                                        Ok(res) => {
                                                            slot.take();
                                                            Some(res)
                                                        }
                                                        Err(TryRecvError::Disconnected) => {
                                                            slot.take();
                                                            Some(Err(
                                                                "Folder creation stopped".into()
                                                            ))
                                                        }
                                                        Err(TryRecvError::Empty) => None,
                                                    }
                                                });
                                                if let Some(res) = polled {
                                                    break res?.path.to_path_buf();
                                                }
                                                nsh_core::element::timer(Duration::from_millis(30))
                                                    .await;
                                            };
                                            let receipt = connection.add_project(
                                                created_path,
                                                host.request,
                                                host.service.clone(),
                                            )?;
                                            loop {
                                                if !dialog_state.open.try_get().unwrap_or(false)
                                                    || !target_host_connected(model, &host.service)
                                                {
                                                    return Ok(false);
                                                }
                                                match receipt.try_recv() {
                                                    Ok(res) => {
                                                        let _ = res?;
                                                        return Ok(true);
                                                    }
                                                    Err(TryRecvError::Empty) => {
                                                        nsh_core::element::timer(
                                                            Duration::from_millis(30),
                                                        )
                                                        .await;
                                                    }
                                                    Err(TryRecvError::Disconnected) => {
                                                        return Err(
                                                            "Project registration stopped".into()
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        .await;
                                        let _ = pending.try_set(false);
                                        match result {
                                            Ok(true) => {
                                                let cb = dialog_state
                                                    .on_added
                                                    .with(|s| s.borrow_mut().take());
                                                dialog_state.close();
                                                if let Some(on_added) = cb {
                                                    on_added();
                                                }
                                            }
                                            Ok(false) => dialog_state.close(),
                                            Err(reason) => {
                                                if is_link_failure_text(&reason) {
                                                    connection.probe_offline_daemons();
                                                }
                                                let _ = submit_error.try_set(Some(
                                                    format_dialog_error(copy, &reason),
                                                ));
                                            }
                                        }
                                    });
                                });
                            }
                            Err(error) => {
                                pending.set(false);
                                if is_link_failure_text(&error) {
                                    connection.probe_offline_daemons();
                                }
                                submit_error.set(Some(format_dialog_error(copy, &error)));
                            }
                        }
                    }
                }
            });

            let host_list_state = state.clone();
            let active_host = computed(move || {
                let hosts = connected_hosts(&host_list_state);
                resolve_active_host(&hosts, selected_host_key.get().as_deref())
            });
            let active_is_local = computed(move || active_host.get().is_some_and(|h| h.local));

            let guarded = computed(move || composing.get());
            let submit_unavailable = computed(move || {
                if pending.get() || active_host.get().is_none() {
                    return true;
                }
                match tab.get() {
                    Tab::Existing => {
                        let has_row = entries.with(|list| list.get(selected_idx.get()).is_some());
                        let is_path = home_dir.with(|home| {
                            search.with(|s| resolve_typed_path(s, home.as_deref()).is_some())
                        });
                        !has_row && !is_path
                    }
                    Tab::Clone => {
                        clone_url.with(|s| s.trim().is_empty())
                            || clone_parent.with(|s| s.trim().is_empty())
                    }
                    Tab::NewFolder => {
                        new_parent.with(|s| s.trim().is_empty())
                            || new_name.with(|s| s.trim().is_empty())
                    }
                }
            });

            let host_picker_state = state.clone();
            let browse_on_switch = trigger_browse.clone();
            let host_trigger = reactive_button(|| ButtonTone::Ghost, ButtonSize::Dense)
                .test_id("add-project-host-trigger")
                .h(px(dimension::TITLEBAR_ACTION))
                .px(px(space::SM))
                .gap(px(space::XS))
                .rounded(px(shape::CONTROL))
                .disabled(move || pending.get())
                .accessibility_label(move || {
                    Some(
                        active_host
                            .get()
                            .map(|h| h.name)
                            .unwrap_or_else(|| tr(copy, MessageId::CoreUnavailable))
                            .into(),
                    )
                })
                .child(
                    style::icon("server")
                        .w(px(dimension::ICON))
                        .h(px(dimension::ICON))
                        .text_color(style::color(ColorRole::Muted))
                        .accessibility_elements_hidden(true),
                )
                .child(connection_dot(move || active_host.get().is_some()))
                .child(
                    text(move || {
                        active_host
                            .get()
                            .map(|h| h.name)
                            .unwrap_or_else(|| tr(copy, MessageId::CoreUnavailable))
                    })
                    .modern_type(typography::PROJECT)
                    .truncate()
                    .max_w(px(180.0)),
                )
                .child(
                    style::icon("chevron-down")
                        .w(px(dimension::COMPACT_ICON))
                        .h(px(dimension::COMPACT_ICON))
                        .text_color(style::color(ColorRole::Quiet))
                        .accessibility_elements_hidden(true),
                );
            let host_menu = menu()
                .open(move || Some(host_menu_open.get()))
                .on_open_change(move |event: &MenuEvent| {
                    if let MenuEvent::OpenChange(next, _) = event {
                        let was_open = host_menu_open.get_untracked();
                        let next_open = *next && !pending.get_untracked();
                        if was_open && !next_open {
                            menu_closed_at.with(|c| c.set(Some(Instant::now())));
                        }
                        host_menu_open.set(next_open);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(Points(space::XS))
                .margin(Points(space::MD))
                .popup_style(move |s| fit_menu_popup_style(s, host_menu_height, 260.0, 320.0))
                .trigger(host_trigger)
                .child(
                    fit_menu_body(host_menu_height)
                        .bg(style::surface_fill(SurfaceRole::Popover))
                        .child(each(
                            move || connected_hosts(&host_picker_state),
                            |h| {
                                (
                                    h.key.clone(),
                                    h.name.clone(),
                                    h.local,
                                    h.address.clone(),
                                    h.rtt,
                                )
                            },
                            move |item, _| {
                                let host = item.get_untracked();
                                let host_key = host.key.clone();
                                let is_selected = host.key.clone();
                                let selected = computed(move || {
                                    active_host.get().is_some_and(|cur| cur.key == is_selected)
                                });
                                let subtitle = if host.local {
                                    tr(copy, MessageId::AddProjectHostLocal)
                                } else if let Some(addr) = host.address {
                                    tr_args(
                                        copy,
                                        MessageId::AddProjectHostDirect,
                                        &[("address", UiValue::Text(addr))],
                                    )
                                } else {
                                    tr(copy, MessageId::NavigatorHostRemote)
                                };
                                let rtt_text = host.rtt.map(format_rtt).unwrap_or_default();
                                let has_rtt = !rtt_text.is_empty();
                                let browse_on_switch = browse_on_switch.clone();
                                let idx = host.index;
                                style::picker_option()
                                    .role(Some(AccessibilityRole::MenuItemRadio))
                                    .checked(move || Some(selected.get()))
                                    .accessibility_label(host.name.clone())
                                    .indicator(
                                        style::icon("check")
                                            .w(px(dimension::MENU_ICON))
                                            .h(px(dimension::MENU_ICON))
                                            .text_color(style::color(ColorRole::Accent))
                                            .opacity(move || {
                                                if selected.get() { 1.0_f32 } else { 0.0_f32 }
                                            }),
                                    )
                                    .on_select(move || {
                                        host_menu_open.set(false);
                                        if selected_host_key.get_untracked().as_deref()
                                            != Some(host_key.as_str())
                                        {
                                            selected_host_key.set(Some(host_key.clone()));
                                            home_dir.set(None);
                                            default_parent.set(String::new());
                                            clone_parent.set(String::new());
                                            new_parent.set(String::new());
                                            entries.set(Vec::new());
                                            search.set(String::new());
                                            selected_idx.set(0);
                                            browse_error.set(None);
                                            submit_error.set(None);
                                            browse_on_switch(String::new(), 0);
                                            if tab.get_untracked() == Tab::Existing {
                                                search_field.focus();
                                            }
                                        }
                                    })
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .pl(px(space::XS))
                                            .gap(px(space::SM))
                                            .child(host_dot(move || idx, || true))
                                            .child(
                                                style::icon("server")
                                                    .w(px(dimension::MENU_ICON))
                                                    .h(px(dimension::MENU_ICON))
                                                    .text_color(style::color(ColorRole::Muted))
                                                    .accessibility_elements_hidden(true),
                                            )
                                            .child(
                                                view()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .child(text(host.name).truncate())
                                                    .child(
                                                        text(subtitle)
                                                            .modern_type(
                                                                typography::WORKSPACE_METADATA,
                                                            )
                                                            .text_color(style::color(
                                                                ColorRole::Quiet,
                                                            ))
                                                            .truncate(),
                                                    ),
                                            )
                                            .child(when(
                                                move || has_rtt,
                                                move || {
                                                    text(rtt_text.clone())
                                                        .modern_type(typography::WORKSPACE_METADATA)
                                                        .tabular_nums()
                                                        .text_color(style::color(ColorRole::Quiet))
                                                },
                                            )),
                                    )
                            },
                        )),
                );

            let segment_btn = |which: Tab,
                               icon_name: &'static str,
                               label_id: MessageId,
                               test_id: &'static str| {
                let is_active = computed(move || tab.get() == which);
                with_guarded_availability(
                    reactive_button(
                        move || {
                            if is_active.get() {
                                ButtonTone::Surface
                            } else {
                                ButtonTone::Ghost
                            }
                        },
                        ButtonSize::Dense,
                    )
                    .test_id(test_id)
                    .role(AccessibilityRole::Tab)
                    .accessibility_label(move || Some(tr(copy, label_id).into()))
                    .accessibility_state(move || AccessibilityState {
                        selected: is_active.get(),
                        ..AccessibilityState::default()
                    })
                    .flex_1()
                    .h(px(dimension::DIALOG_ACTION - 4.0))
                    .rounded(px(shape::CONTROL))
                    .on_press(move || {
                        submit_error.set(None);
                        tab.set(which);
                    })
                    .child(
                        style::icon(icon_name)
                            .w(px(dimension::COMPACT_ICON))
                            .h(px(dimension::COMPACT_ICON))
                            .accessibility_elements_hidden(true),
                    )
                    .child(text(move || tr(copy, label_id)).truncate()),
                    computed(move || pending.get()),
                    guarded,
                )
            };

            let browse_for_search = trigger_browse.clone();
            let submit_on_search = submit.clone();
            let register_from_picker = register_path.clone();
            let browse_local_btn = move || {
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                {
                    let register_from_picker = register_from_picker.clone();
                    when(
                        move || active_is_local.get(),
                        move || {
                            let register_from_picker = register_from_picker.clone();
                            with_guarded_availability(
                                reactive_button(|| ButtonTone::Secondary, ButtonSize::Default)
                                    .test_id("add-project-browse")
                                    .h(px(dimension::DIALOG_FIELD))
                                    .px(px(space::MD))
                                    .rounded(px(shape::CONTROL))
                                    .on_press(move || {
                                        let Some(host) = active_host.get_untracked() else {
                                            return;
                                        };
                                        if !host.local {
                                            return;
                                        }
                                        let title = tr(copy, MessageId::NavigatorAddProjectFolder);
                                        let button = tr(copy, MessageId::NavigatorAddProject);
                                        let register_from_picker = register_from_picker.clone();
                                        owner.run(|| {
                                            spawn(async move {
                                                match nsh_core::element::pick_paths(
                                                    nsh_core::file_dialog::OpenDialog::folders()
                                                        .title(title)
                                                        .button_label(button),
                                                )
                                                .await
                                                {
                                                    Ok(Some(paths)) => {
                                                        if let Some(path) = paths.into_iter().next()
                                                        {
                                                            register_from_picker(host, path);
                                                        }
                                                    }
                                                    Ok(None) => {}
                                                    Err(error) => notifications.try_publish_at(
                                                        UiText::verbatim(error.to_string()),
                                                        FeedbackLevel::Error,
                                                    ),
                                                }
                                            });
                                        });
                                    })
                                    .child(
                                        style::icon("folder-open")
                                            .w(px(dimension::ICON))
                                            .h(px(dimension::ICON))
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(text(move || tr(copy, MessageId::AddProjectBrowse))),
                                computed(move || pending.get()),
                                guarded,
                            )
                        },
                    )
                }
                #[cfg(any(target_os = "ios", target_os = "android"))]
                {
                    view()
                }
            };

            let browse_parent_picker = move |target_sig: Signal<String>| {
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                {
                    when(
                        move || active_is_local.get(),
                        move || {
                            with_guarded_availability(
                                reactive_button(|| ButtonTone::Secondary, ButtonSize::Default)
                                    .h(px(dimension::DIALOG_FIELD))
                                    .px(px(space::MD))
                                    .rounded(px(shape::CONTROL))
                                    .on_press(move || {
                                        let title = tr(copy, MessageId::AddProjectParentFolder);
                                        let button = tr(copy, MessageId::AddProjectBrowse);
                                        owner.run(|| {
                                            spawn(async move {
                                                if let Ok(Some(paths)) =
                                                    nsh_core::element::pick_paths(
                                                        nsh_core::file_dialog::OpenDialog::folders(
                                                        )
                                                        .title(title)
                                                        .button_label(button),
                                                    )
                                                    .await
                                                    && let Some(path) = paths.into_iter().next()
                                                {
                                                    target_sig
                                                        .set(path.to_string_lossy().into_owned());
                                                }
                                            });
                                        });
                                    })
                                    .child(
                                        style::icon("folder-open")
                                            .w(px(dimension::ICON))
                                            .h(px(dimension::ICON))
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(text(move || tr(copy, MessageId::AddProjectBrowse))),
                                computed(move || pending.get()),
                                guarded,
                            )
                        },
                    )
                }
                #[cfg(any(target_os = "ios", target_os = "android"))]
                {
                    let _ = target_sig;
                    view()
                }
            };

            let register_from_row = register_path.clone();
            let existing_tab = move || {
                let browse_for_search = browse_for_search.clone();
                let submit_on_search = submit_on_search.clone();
                let register_from_row = register_from_row.clone();
                let tab_focused = stored(Cell::new(false));
                view()
                    .flex_col()
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .gap(px(space::MD))
                    .w_full()
                    .on_layout(move |_: &Bounds<Points>| {
                        if !tab_focused.with(|f| f.replace(true)) {
                            search_field.focus();
                        }
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::SM))
                            .w_full()
                            .child(
                                search_field_frame(
                                    None::<fn() -> bool>,
                                    search_inner_input()
                                        .element_ref(&search_field)
                                        .test_id("add-project-search")
                                        .label(move || tr(copy, MessageId::AddProjectSearchPlaceholder))
                                        .placeholder(move || {
                                            tr(copy, MessageId::AddProjectSearchPlaceholder)
                                        })
                                        .value(move || search.get())
                                        .disabled(move || pending.get())
                                        .on_composition_change(move |e: &Composition| {
                                            composing.set(e.composing)
                                        })
                                        .on_blur(move || composing.set(false))
                                        .on_change(move |next: &str| {
                                            submit_error.set(None);
                                            search.set(next.to_owned());
                                            let immediate = next.is_empty() || next.ends_with('/');
                                            browse_for_search(
                                                next.to_owned(),
                                                if immediate { 0 } else { DEBOUNCE_MS },
                                            );
                                        })
                                        .on_submit(move |_: &str| submit_on_search()),
                                )
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(dimension::DIALOG_FIELD)),
                            )
                            .child(browse_local_btn()),
                    )
                    .child(when(
                        move || browse_error.get().is_some(),
                        move || {
                            dynamic(move || {
                                let reconnecting = tr(copy, MessageId::ShellReconnecting);
                                let is_reconnecting =
                                    browse_error.get().is_some_and(|msg| msg == reconnecting);
                                dialog::notice(
                                    if is_reconnecting {
                                        "refresh-cw"
                                    } else {
                                        "alert-circle"
                                    },
                                    move || browse_error.get().unwrap_or_default(),
                                    if is_reconnecting {
                                        ColorRole::Muted
                                    } else {
                                        ColorRole::Danger
                                    },
                                )
                            })
                        },
                    ))
                    .child(
                        view()
                            .flex_col()
                            .flex_shrink(1.0)
                            .min_h(px(0.0))
                            .w_full()
                            .rounded(px(shape::CARD))
                            .bg(style::surface_fill(SurfaceRole::Card))
                            .overflow_hidden()
                            .child(
                                style::quiet_scroll()
                                    .max_h(move || {
                                        px(if keyboard_height().0 > 0.0 {
                                            148.0
                                        } else {
                                            248.0
                                        })
                                    })
                                    .min_h(px(88.0))
                                    .flex_shrink(1.0)
                                    .w_full()
                                    .child(
                                        view()
                                            .flex_col()
                                            .w_full()
                                            .child(when(
                                                move || {
                                                    browse_loading.get()
                                                        && entries.with(Vec::is_empty)
                                                },
                                                move || {
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(space::SM))
                                                        .p(px(space::MD))
                                                        .child(
                                                            style::adaptive_icon(
                                                                "loader-circle",
                                                                dimension::ICON,
                                                                dimension::MOBILE_ICON_MD,
                                                            )
                                                            .style_when(
                                                                style::animations_active,
                                                                |s| s.animate_spin(),
                                                            )
                                                            .text_color(style::color(
                                                                ColorRole::Muted,
                                                            ))
                                                            .accessibility_elements_hidden(true),
                                                        )
                                                        .child(
                                                            text(move || {
                                                                tr(
                                                                    copy,
                                                                    MessageId::AddProjectLoadingFolders,
                                                                )
                                                            })
                                                            .modern_secondary(),
                                                        )
                                                },
                                            ))
                                            .child(when(
                                                move || {
                                                    !browse_loading.get()
                                                        && entries.with(Vec::is_empty)
                                                        && browse_error.get().is_none()
                                                },
                                                move || {
                                                    view().p(px(space::MD)).child(
                                                        text(move || {
                                                            let is_valid_path =
                                                                home_dir.with(|home| {
                                                                    search.with(|s| {
                                                                        resolve_typed_path(
                                                                            s,
                                                                            home.as_deref(),
                                                                        )
                                                                        .is_some()
                                                                    })
                                                                });
                                                            tr(
                                                                copy,
                                                                if is_valid_path {
                                                                    MessageId::AddProjectNoSubfolders
                                                                } else {
                                                                    MessageId::AddProjectNoFolders
                                                                },
                                                            )
                                                        })
                                                        .modern_secondary(),
                                                    )
                                                },
                                            ))
                                            .child(each(
                                                move || {
                                                    entries
                                                        .get()
                                                        .into_iter()
                                                        .enumerate()
                                                        .collect::<Vec<_>>()
                                                },
                                                |(idx, item)| {
                                                    (*idx, item.path.as_path().to_path_buf())
                                                },
                                                move |item, _| {
                                                    let (idx, entry) = item.get_untracked();
                                                    let row_path = entry.path.to_path_buf();
                                                    let is_selected =
                                                        computed(move || selected_idx.get() == idx);
                                                    let register_from_row =
                                                        register_from_row.clone();
                                                    let row_btn = with_guarded_availability(
                                                        reactive_button(
                                                            move || {
                                                                if is_selected.get() {
                                                                    ButtonTone::Surface
                                                                } else {
                                                                    ButtonTone::Ghost
                                                                }
                                                            },
                                                            ButtonSize::Default,
                                                        )
                                                        .test_id("add-project-dir-row")
                                                        .role(AccessibilityRole::Option)
                                                        .accessibility_state(move || {
                                                            AccessibilityState {
                                                                selected: is_selected.get(),
                                                                ..AccessibilityState::default()
                                                            }
                                                        })
                                                        .w_full()
                                                        .h(px(52.0))
                                                        .px(px(space::MD))
                                                        .gap(px(space::SM))
                                                        .justify_start()
                                                        .rounded(px(0.0))
                                                        .on_press(move || {
                                                            if selected_idx.get_untracked() == idx {
                                                                if let Some(host) =
                                                                    active_host.get_untracked()
                                                                {
                                                                    pending_kind.set(Tab::Existing);
                                                                    register_from_row(
                                                                        host,
                                                                        row_path.clone(),
                                                                    );
                                                                }
                                                            } else {
                                                                selected_idx.set(idx);
                                                            }
                                                        })
                                                        .child(
                                                            style::icon("folder")
                                                                .w(px(dimension::ICON))
                                                                .h(px(dimension::ICON))
                                                                .flex_none()
                                                                .text_color(style::color(
                                                                    ColorRole::Muted,
                                                                ))
                                                                .accessibility_elements_hidden(
                                                                    true,
                                                                ),
                                                        )
                                                        .child(
                                                            view()
                                                                .flex_col()
                                                                .flex_1()
                                                                .min_w(px(0.0))
                                                                .items_start()
                                                                .child(
                                                                    text(entry.name.clone())
                                                                        .modern_type(
                                                                            typography::PROJECT,
                                                                        )
                                                                        .truncate(),
                                                                )
                                                                .child(
                                                                    text(
                                                                        entry.display_path.clone(),
                                                                    )
                                                                    .modern_secondary()
                                                                    .truncate(),
                                                                ),
                                                        )
                                                        .child(when(
                                                            move || is_selected.get(),
                                                            move || {
                                                                keycap(
                                                                style::icon("corner-down-left")
                                                                    .w(px(dimension::COMPACT_ICON))
                                                                    .h(px(dimension::COMPACT_ICON))
                                                                    .text_color(style::color(
                                                                        ColorRole::Quiet,
                                                                    ))
                                                                    .accessibility_elements_hidden(
                                                                        true,
                                                                    ),
                                                            )
                                                            },
                                                        )),
                                                        computed(move || pending.get()),
                                                        guarded,
                                                    );
                                                    if idx == 0 {
                                                        view().w_full().child(row_btn)
                                                    } else {
                                                        view()
                                                            .w_full()
                                                            .flex_col()
                                                            .child(style::divider())
                                                            .child(row_btn)
                                                    }
                                                },
                                            )),
                                    ),
                            ),
                    )
            };

            let submit_clone = submit.clone();
            let clone_tab = move || {
                let submit_clone = submit_clone.clone();
                let tab_focused = stored(Cell::new(false));
                view()
                    .flex_col()
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .gap(px(space::MD))
                    .w_full()
                    .on_layout(move |_: &Bounds<Points>| {
                        if !tab_focused.with(|f| f.replace(true)) {
                            clone_url_field.focus();
                        }
                    })
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::AddProjectCloneUrl))
                                    .modern_secondary(),
                            )
                            .child(
                                dialog::field()
                                    .element_ref(&clone_url_field)
                                    .test_id("add-project-clone-url")
                                    .label(move || tr(copy, MessageId::AddProjectCloneUrl))
                                    .placeholder(move || {
                                        tr(copy, MessageId::AddProjectCloneUrlPlaceholder)
                                    })
                                    .value(move || clone_url.get())
                                    .disabled(move || pending.get())
                                    .on_composition_change(move |e: &Composition| {
                                        composing.set(e.composing)
                                    })
                                    .on_blur(move || composing.set(false))
                                    .on_change(move |v: &str| {
                                        submit_error.set(None);
                                        clone_url.set(v.to_owned());
                                    })
                                    .on_submit(move |_: &str| submit_clone()),
                            ),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::AddProjectParentFolder))
                                    .modern_secondary(),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(space::SM))
                                    .child(
                                        dialog::field()
                                            .flex_1()
                                            .test_id("add-project-clone-parent")
                                            .label(move || {
                                                tr(copy, MessageId::AddProjectParentFolder)
                                            })
                                            .placeholder(move || default_parent.get())
                                            .value(move || clone_parent.get())
                                            .disabled(move || pending.get())
                                            .on_composition_change(move |e: &Composition| {
                                                composing.set(e.composing)
                                            })
                                            .on_blur(move || composing.set(false))
                                            .on_change(move |v: &str| {
                                                clone_parent.set(v.to_owned())
                                            }),
                                    )
                                    .child(browse_parent_picker(clone_parent)),
                            ),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::AddProjectFolderNameOptional))
                                    .modern_secondary(),
                            )
                            .child(
                                dialog::field()
                                    .test_id("add-project-clone-name")
                                    .label(move || {
                                        tr(copy, MessageId::AddProjectFolderNameOptional)
                                    })
                                    .placeholder(move || {
                                        derive_repo_folder(&clone_url.get()).unwrap_or_else(|| {
                                            tr(copy, MessageId::AddProjectFolderNamePlaceholder)
                                        })
                                    })
                                    .value(move || clone_name.get())
                                    .disabled(move || pending.get())
                                    .on_composition_change(move |e: &Composition| {
                                        composing.set(e.composing)
                                    })
                                    .on_blur(move || composing.set(false))
                                    .on_change(move |v: &str| clone_name.set(v.to_owned())),
                            ),
                    )
                    .child(when(
                        move || pending.get() && pending_kind.get() == Tab::Clone,
                        move || {
                            dialog::notice(
                                "loader-circle",
                                move || tr(copy, MessageId::AddProjectCloning),
                                ColorRole::Muted,
                            )
                        },
                    ))
            };

            let submit_new = submit.clone();
            let new_folder_tab = move || {
                let submit_new = submit_new.clone();
                let tab_focused = stored(Cell::new(false));
                view()
                    .flex_col()
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .gap(px(space::MD))
                    .w_full()
                    .on_layout(move |_: &Bounds<Points>| {
                        if !tab_focused.with(|f| f.replace(true)) {
                            new_name_field.focus();
                        }
                    })
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::AddProjectParentFolder))
                                    .modern_secondary(),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(space::SM))
                                    .child(
                                        dialog::field()
                                            .flex_1()
                                            .test_id("add-project-new-parent")
                                            .label(move || {
                                                tr(copy, MessageId::AddProjectParentFolder)
                                            })
                                            .placeholder(move || default_parent.get())
                                            .value(move || new_parent.get())
                                            .disabled(move || pending.get())
                                            .on_composition_change(move |e: &Composition| {
                                                composing.set(e.composing)
                                            })
                                            .on_blur(move || composing.set(false))
                                            .on_change(move |v: &str| new_parent.set(v.to_owned())),
                                    )
                                    .child(browse_parent_picker(new_parent)),
                            ),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::AddProjectFolderName))
                                    .modern_secondary(),
                            )
                            .child(
                                dialog::field()
                                    .element_ref(&new_name_field)
                                    .test_id("add-project-new-name")
                                    .label(move || tr(copy, MessageId::AddProjectFolderName))
                                    .placeholder(move || {
                                        tr(copy, MessageId::AddProjectFolderNamePlaceholder)
                                    })
                                    .value(move || new_name.get())
                                    .disabled(move || pending.get())
                                    .on_composition_change(move |e: &Composition| {
                                        composing.set(e.composing)
                                    })
                                    .on_blur(move || composing.set(false))
                                    .on_change(move |v: &str| {
                                        submit_error.set(None);
                                        new_name.set(v.to_owned());
                                    })
                                    .on_submit(move |_: &str| submit_new()),
                            ),
                    )
                    .child(when(
                        move || new_name.with(|s| !s.trim().is_empty()),
                        move || {
                            text(move || expand_preview_path(&new_parent.get(), &new_name.get()))
                                .modern_secondary()
                                .truncate()
                        },
                    ))
                    .child(when(
                        move || pending.get() && pending_kind.get() == Tab::NewFolder,
                        move || {
                            dialog::notice(
                                "loader-circle",
                                move || tr(copy, MessageId::AddProjectCreatingFolder),
                                ColorRole::Muted,
                            )
                        },
                    ))
            };

            let submit_footer = submit.clone();
            let compact = state.compact;
            dialog::overlay(55)
                .test_id("add-project-dialog")
                .label(move || SharedString::from(tr(copy, MessageId::NavigatorAddProject)))
                .child(when(|| true, occlusion::modal))
                .child(dialog::backdrop().element_ref(&scrim).on_press(dismiss))
                .child(
                    dialog::card(520.0)
                        .element_ref(&card)
                        .p(px(dimension::DIALOG_INSET))
                        .gap(px(space::MD))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::SM))
                                .child(
                                    text(move || tr(copy, MessageId::NavigatorAddProject))
                                        .modern_type(typography::HEADING)
                                        .font_weight(weight::STRONG)
                                        .text_color(style::color(ColorRole::Text))
                                        .flex_1(),
                                )
                                .child(host_menu)
                                .child(with_guarded_availability(
                                    dialog::close_button()
                                        .accessibility_label(move || {
                                            Some(tr(copy, MessageId::NavigatorCancel).into())
                                        })
                                        .on_press(dismiss),
                                    computed(move || pending.get()),
                                    guarded,
                                )),
                        )
                        .child(
                            segmented_track()
                                .w_full()
                                .child(segment_btn(
                                    Tab::Existing,
                                    "folder",
                                    MessageId::AddProjectTabExisting,
                                    "add-project-tab-existing",
                                ))
                                .child(segment_btn(
                                    Tab::Clone,
                                    "git-branch",
                                    MessageId::AddProjectTabClone,
                                    "add-project-tab-clone",
                                ))
                                .child(segment_btn(
                                    Tab::NewFolder,
                                    "folder-plus",
                                    MessageId::AddProjectTabNewFolder,
                                    "add-project-tab-new",
                                )),
                        )
                        .child(dynamic(move || match tab.get() {
                            Tab::Existing => existing_tab().into_element(),
                            Tab::Clone => clone_tab().into_element(),
                            Tab::NewFolder => new_folder_tab().into_element(),
                        }))
                        .child(when(
                            move || submit_error.get().is_some(),
                            move || {
                                dialog::notice(
                                    "alert-circle",
                                    move || submit_error.get().unwrap_or_default(),
                                    ColorRole::Danger,
                                )
                            },
                        ))
                        .child(style::divider())
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(space::SM))
                                .child(when(
                                    move || !compact.get(),
                                    move || {
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(space::MD))
                                            .child(when(
                                                move || tab.get() == Tab::Existing,
                                                move || {
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(space::MD))
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .items_center()
                                                                .gap(px(space::XS))
                                                                .child(keycap(
                                                                    view()
                                                                        .flex_row()
                                                                        .items_center()
                                                                        .child(
                                                                            style::icon("arrow-up")
                                                                                .w(px(10.0))
                                                                                .h(px(10.0))
                                                                                .text_color(
                                                                                    style::color(
                                                                                        ColorRole::Quiet,
                                                                                    ),
                                                                                )
                                                                                .accessibility_elements_hidden(
                                                                                    true,
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            style::icon(
                                                                                "arrow-down",
                                                                            )
                                                                            .w(px(10.0))
                                                                            .h(px(10.0))
                                                                            .text_color(
                                                                                style::color(
                                                                                    ColorRole::Quiet,
                                                                                ),
                                                                            )
                                                                            .accessibility_elements_hidden(
                                                                                true,
                                                                            ),
                                                                        ),
                                                                ))
                                                                .child(
                                                                    text(move || {
                                                                        tr(copy, MessageId::AddProjectHintMove)
                                                                    })
                                                                    .modern_secondary(),
                                                                ),
                                                        )
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .items_center()
                                                                .gap(px(space::XS))
                                                                .child(keycap(
                                                                    text("Tab")
                                                                        .modern_type(
                                                                            typography::WORKSPACE_METADATA,
                                                                        )
                                                                        .text_color(style::color(
                                                                            ColorRole::Quiet,
                                                                        )),
                                                                ))
                                                                .child(
                                                                    text(move || {
                                                                        tr(
                                                                            copy,
                                                                            MessageId::AddProjectHintEnterDir,
                                                                        )
                                                                    })
                                                                    .modern_secondary(),
                                                                ),
                                                        )
                                                },
                                            ))
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(space::XS))
                                                    .child(keycap(
                                                        text(if cfg!(target_os = "macos") {
                                                            "⌘1–3"
                                                        } else {
                                                            "Ctrl+1–3"
                                                        })
                                                            .modern_type(
                                                                typography::WORKSPACE_METADATA,
                                                            )
                                                            .text_color(style::color(
                                                                ColorRole::Quiet,
                                                            )),
                                                    ))
                                                    .child(
                                                        text(move || {
                                                            tr(copy, MessageId::AddProjectHintSwitch)
                                                        })
                                                        .modern_secondary(),
                                                    ),
                                            )
                                    },
                                ))
                                .child(view().flex_1())
                                .child(with_guarded_availability(
                                    dialog::text_action(|| dialog::Action::Primary)
                                        .test_id("add-project-submit")
                                        .on_press(move || submit_footer())
                                        .child(text(move || match tab.get() {
                                            Tab::Existing => tr(copy, MessageId::AddProjectOpen),
                                            Tab::Clone => tr(copy, MessageId::AddProjectCloneAndOpen),
                                            Tab::NewFolder => tr(copy, MessageId::AddProjectCreateAndOpen),
                                        })),
                                    submit_unavailable,
                                    guarded,
                                )),
                        ),
                )
        },
    )
}
