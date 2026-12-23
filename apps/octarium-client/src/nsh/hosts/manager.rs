//! Host manager modal state, page navigation, and profile CRUD receipts.

use std::{
    cell::RefCell,
    sync::mpsc::{Receiver, TryRecvError},
};

use nsh_core::prelude::*;
use octarium_domain::workspace::ProjectId;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::{
    frame::navigation_blocked,
    plugin::{
        FailureDisposition, GuardArbitrator, GuardKind, GuardLease, LinkPhase, RequestKind,
        evaluate_error_text,
    },
};
use octarium_ui_workspace::runtime::HostReply;

use super::{
    details::{HostScope, HostTarget},
    pairing::{ClientPairing, HostPairing},
};
use crate::{
    daemon::{ProfileCatalog, ProfileDraft, ProfileEndpoint, ProfileRecord},
    nsh::shell::{ShellState, notifications::WindowNotifications},
    runtime::ProfileChange,
};

pub(super) type Reply = Receiver<Result<ProfileCatalog, String>>;
pub(super) type HostPageReply = (HostReply, Option<Page>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PairReturn {
    List,
    Details,
    Devices,
}

#[derive(Clone, PartialEq)]
pub(super) enum Page {
    List,
    Details(HostTarget),
    Devices(HostTarget),
    Projects(HostTarget),
    Name {
        target: HostTarget,
        scope: HostScope,
        project: Option<ProjectId>,
    },
    Edit(ProfileRecord),
    Remove(ProfileRecord),
    PairHost {
        target: HostTarget,
        return_to: PairReturn,
    },
    PairClient,
}

#[derive(Clone, Copy)]
pub(in crate::nsh) struct HostManager {
    pub(super) open: Signal<bool>,
    pub(super) page: Signal<Page>,
    pub(super) selected: Signal<HostTarget>,
    pub(super) catalog: Signal<Option<ProfileCatalog>>,
    pub(super) name: Signal<String>,
    pub(super) address: Signal<String>,
    pub(super) busy: Signal<bool>,
    pub(super) error: Signal<Option<String>>,
    notifications: WindowNotifications,
    reply: Stored<RefCell<Option<(Reply, bool)>>>,
    host_reply: Stored<RefCell<Option<HostPageReply>>>,
    pub(super) host_pairing: HostPairing,
    pub(super) client_pairing: ClientPairing,
    pub(super) show_archived: Signal<bool>,
    guards: Stored<RefCell<Option<GuardArbitrator>>>,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl HostManager {
    pub(in crate::nsh) fn new(notifications: WindowNotifications) -> Self {
        Self {
            open: signal(false),
            page: signal(Page::List),
            selected: signal(HostTarget::Local),
            catalog: signal(None),
            name: signal(String::new()),
            address: signal(String::new()),
            busy: signal(false),
            error: signal(None),
            notifications,
            reply: stored(RefCell::new(None)),
            host_reply: stored(RefCell::new(None)),
            host_pairing: HostPairing::new(),
            client_pairing: ClientPairing::new(),
            show_archived: signal(false),
            guards: stored(RefCell::new(None)),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn bind_guards(self, guards: GuardArbitrator) {
        self.guards.with(|slot| *slot.borrow_mut() = Some(guards));
    }

    pub(super) fn is_subdialog(page: &Page) -> bool {
        matches!(
            page,
            Page::PairHost { .. }
                | Page::PairClient
                | Page::Edit(_)
                | Page::Remove(_)
                | Page::Name { .. }
        )
    }

    pub(super) fn dismiss_subdialog(self, state: &ShellState) {
        let current = self.page.get_untracked();
        let desktop = !octarium_ui_kit::style::is_mobile_layout();
        match current {
            Page::PairHost { target, return_to } => {
                self.host_pairing.cancel(state);
                match return_to {
                    PairReturn::Devices => self.show(Page::Devices(target)),
                    PairReturn::Details => self.inspect(target),
                    PairReturn::List if desktop => self.show(Page::Details(self.selected.get_untracked())),
                    PairReturn::List => self.show(Page::List),
                }
            }
            Page::Name {
                target,
                project: Some(_),
                ..
            } => self.show(Page::Projects(target)),
            Page::Name { target, .. } => self.show(Page::Details(target)),
            Page::Edit(_) | Page::Remove(_) | Page::PairClient => {
                if desktop {
                    self.show(Page::Details(self.selected.get_untracked()));
                } else {
                    self.show(Page::List);
                }
            }
            Page::List | Page::Details(_) | Page::Devices(_) | Page::Projects(_) => {}
        }
    }

    pub(in crate::nsh) fn open(self) {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let initial = Page::List;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let initial = if octarium_ui_kit::style::is_mobile_layout() {
            Page::List
        } else {
            Page::Details(self.selected.get_untracked())
        };
        self.open_page(initial);
    }

    pub(in crate::nsh) fn open_pair_client(self) {
        self.client_pairing.reset_and_discover();
        self.open_page(Page::PairClient);
    }

    fn open_page(self, page: Page) {
        if self.open.get_untracked() {
            return;
        }
        let blocked = self
            .guards
            .with(|slot| slot.borrow().as_ref().is_some_and(navigation_blocked));
        if blocked {
            return;
        }
        let lease = self.guards.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|g| g.acquire(GuardKind::ModalConfirm))
        });
        self.modal_guard.with(|slot| *slot.borrow_mut() = lease);
        self.show(page);
        self.open.set(true);
    }

    pub(in crate::nsh) fn close(self) {
        // Drop the ModalConfirm lease before hiding so synchronous callers
        // such as workspace selection or open_draft_for see unblocked state.
        self.modal_guard.with(|slot| slot.borrow_mut().take());
        if untracked(|| self.open.try_get()) == Some(true) {
            self.open.try_set(false);
        }
    }

    pub(super) fn fail(self, error: impl Into<String>) {
        let error = error.into();
        self.error.set(Some(error.clone()));
        if !self.open.get_untracked()
            && let FailureDisposition::WakeAndNotify(text) | FailureDisposition::Notify(text) =
                evaluate_error_text(RequestKind::Mutation, &error, LinkPhase::Disconnected)
        {
            self.notifications
                .try_publish_at(text, FeedbackLevel::Error);
        }
    }

    pub(super) fn clear_error(self) {
        self.error.set(None);
    }

    pub(super) fn show(self, page: Page) {
        self.clear_error();
        if let Page::Details(ref target) | Page::Devices(ref target) | Page::Projects(ref target) =
            page
        {
            self.selected.set(target.clone());
        }
        if let Page::Edit(record) = &page {
            self.name.set(record.configuration.label.clone());
            self.address
                .set(endpoint_text(&record.configuration.endpoint));
        } else {
            self.name.set(String::new());
            self.address.set(String::new());
        }
        self.page.set(page);
    }

    pub(super) fn inspect(self, target: HostTarget) {
        self.selected.set(target.clone());
        self.show_archived.set(false);
        self.show(Page::Details(target));
    }

    pub(super) fn edit_name(
        self,
        target: HostTarget,
        scope: HostScope,
        project: Option<ProjectId>,
        current: String,
    ) {
        self.show(Page::Name {
            target,
            scope,
            project,
        });
        self.name.set(current);
    }

    pub(super) fn enqueue_host(self, request: Result<HostReply, String>, next: Option<Page>) {
        self.busy.set(request.is_ok());
        match request {
            Ok(reply) => {
                self.host_reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, next)));
                self.clear_error();
            }
            Err(error) => self.fail(error),
        }
    }

    fn enqueue(self, request: Result<Reply, String>, return_to_list: bool) {
        match request {
            Ok(reply) => {
                self.reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, return_to_list)));
                self.busy.set(true);
                self.clear_error();
            }
            Err(error) => self.fail(error),
        }
    }

    pub(super) fn reload(self, state: &ShellState) {
        if let Some(connection) = &state.link.connection {
            self.enqueue(connection.load_daemon_profiles(), false);
        }
    }

    pub(super) fn submit(self, state: &ShellState, revision: u64, page: &Page) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(connection) = &state.link.connection else {
            return;
        };
        let name = self.name.get_untracked();
        let address = self.address.get_untracked();
        let change = match page {
            Page::List
            | Page::Details(_)
            | Page::Devices(_)
            | Page::Projects(_)
            | Page::Name { .. }
            | Page::PairHost { .. }
            | Page::PairClient => return,
            Page::Edit(record) => {
                let endpoint = &record.configuration.endpoint;
                if address_locked(record) || address.trim() == endpoint_text(endpoint) {
                    Ok(ProfileChange::Update(
                        record.id.clone(),
                        ProfileDraft {
                            label: name.trim().to_owned(),
                            endpoint: endpoint.clone(),
                        },
                    ))
                } else {
                    ProfileDraft::from_url(name.trim(), address.trim())
                        .map(|draft| ProfileChange::Update(record.id.clone(), draft))
                }
            }
            Page::Remove(record) => Ok(ProfileChange::Remove(record.id.clone())),
        };
        match change {
            Ok(change) => self.enqueue(connection.edit_daemon_profiles(revision, change), true),
            Err(error) => self.fail(error.to_string()),
        }
    }

    pub(super) fn poll(self, disconnected: impl Fn() -> String) {
        if let Some((result, next)) = self.host_reply.with(|slot| take_reply(slot)) {
            self.busy.set(false);
            match result.unwrap_or_else(|_| Err(disconnected())) {
                Ok(()) => {
                    if let Some(page) = next {
                        self.show(page);
                    }
                }
                Err(error) => self.fail(error),
            }
        }
        if let Some((result, return_to_list)) = self.reply.with(|slot| take_reply(slot)) {
            self.busy.set(false);
            match result.unwrap_or_else(|_| Err(disconnected())) {
                Ok(catalog) => {
                    let prev_ids: Vec<_> = self
                        .catalog
                        .with_untracked(|prev| {
                            prev.as_ref()
                                .map(|c| c.profiles.iter().map(|p| p.id.clone()).collect())
                                .unwrap_or_default()
                        });
                    if return_to_list {
                        let added = catalog
                            .profiles
                            .iter()
                            .find(|p| !prev_ids.contains(&p.id))
                            .map(|p| p.id.clone());
                        if let Some(new_id) = added {
                            self.selected.set(HostTarget::Remote(new_id));
                        } else if let HostTarget::Remote(sel_id) = self.selected.get_untracked()
                            && catalog.get(&sel_id).is_none()
                        {
                            self.selected.set(HostTarget::Local);
                        }
                        if octarium_ui_kit::style::is_mobile_layout() {
                            self.show(Page::List);
                        } else {
                            self.show(Page::Details(self.selected.get_untracked()));
                        }
                    } else if let HostTarget::Remote(sel_id) = self.selected.get_untracked()
                        && catalog.get(&sel_id).is_none()
                    {
                        let fallback = HostTarget::Local;
                        self.selected.set(fallback.clone());
                        if matches!(
                            self.page.get_untracked(),
                            Page::Details(_) | Page::Devices(_) | Page::Projects(_)
                        ) {
                            self.show(Page::Details(fallback));
                        }
                    }
                    self.catalog.set(Some(catalog));
                }
                Err(error) => self.fail(error),
            }
        }
    }
}

pub(super) fn take_reply<T, C>(
    slot: &RefCell<Option<(Receiver<T>, C)>>,
) -> Option<(Result<T, TryRecvError>, C)> {
    let mut slot = slot.borrow_mut();
    let result = slot.as_ref()?.0.try_recv();
    if matches!(result, Err(TryRecvError::Empty)) {
        return None;
    }
    slot.take().map(|(_, context)| (result, context))
}

pub(super) fn address_locked(record: &ProfileRecord) -> bool {
    record.expected_backend.is_some() || record.configuration.endpoint.is_unsupported()
}

pub(super) fn endpoint_text(endpoint: &ProfileEndpoint) -> String {
    match endpoint {
        ProfileEndpoint::Unix { socket } => format!("unix://{}", socket.display()),
        ProfileEndpoint::Url { url } => url.clone(),
        ProfileEndpoint::Remote { host, port, .. }
            if host.contains(':') && !host.starts_with('[') =>
        {
            format!("tcp://[{host}]:{port}")
        }
        ProfileEndpoint::Remote { host, port, .. } => format!("tcp://{host}:{port}"),
        ProfileEndpoint::PairedTls { host, port, .. }
            if host.contains(':') && !host.starts_with('[') =>
        {
            format!("tls://[{host}]:{port}")
        }
        ProfileEndpoint::PairedTls { host, port, .. } => format!("tls://{host}:{port}"),
    }
}
