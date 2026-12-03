//! Host management. Saved connections and daemon-owned settings have separate receipts.
mod detail;
mod secure_listener;
use std::sync::mpsc::TryRecvError;

use super::*;
use crate::{
    daemon::{ProfileCatalog, ProfileDraft, ProfileEndpoint, ProfileRecord},
    nsh::window::{
        ProfileChange,
        host_settings::{HostProfilesReply as Reply, HostReply},
    },
};
use detail::{HostScope, HostTarget};
use nsh_core::keymap::When;
use octarium_ui_surface::dialog::{self, Action};
use octarium_ui_theme::style::space;

type Locale = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

#[derive(Clone, PartialEq)]
enum Page {
    List,
    Details(HostTarget),
    Project(HostTarget, octarium_domain::workspace::ProjectId),
    Name {
        target: HostTarget,
        scope: HostScope,
        project: Option<octarium_domain::workspace::ProjectId>,
    },
    Add,
    Edit(ProfileRecord),
    Remove(ProfileRecord),
}

type HostPageReply = (HostReply, Option<Page>);

#[derive(Clone, Copy)]
pub(crate) struct HostManager {
    open: Signal<bool>,
    page: Signal<Page>,
    catalog: Signal<Option<ProfileCatalog>>,
    name: Signal<String>,
    address: Signal<String>,
    busy: Signal<bool>,
    error: Signal<Option<String>>,
    reply: Stored<RefCell<Option<(Reply, bool)>>>,
    host_reply: Stored<RefCell<Option<HostPageReply>>>,
    secure_listener: secure_listener::Setting,
    show_archived: Signal<bool>,
}

impl HostManager {
    pub(crate) fn new() -> Self {
        Self {
            open: signal(false),
            page: signal(Page::List),
            catalog: signal(None),
            name: signal(String::new()),
            address: signal(String::new()),
            busy: signal(false),
            error: signal(None),
            reply: stored(RefCell::new(None)),
            host_reply: stored(RefCell::new(None)),
            secure_listener: secure_listener::Setting::new(),
            show_archived: signal(false),
        }
    }

    pub(crate) fn add(self) {
        if !self.open.get_untracked() {
            self.show(Page::Add);
            self.open.set(true);
        }
    }

    pub(super) fn open(self) {
        if !self.open.get_untracked() {
            self.show(Page::List);
            self.open.set(true);
        }
    }

    fn show(self, page: Page) {
        self.error.set(None);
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

    fn inspect(self, target: HostTarget) {
        self.show_archived.set(false);
        self.show(Page::Details(target));
    }

    fn edit_name(
        self,
        target: HostTarget,
        scope: HostScope,
        project: Option<octarium_domain::workspace::ProjectId>,
        name: String,
    ) {
        self.show(Page::Name {
            target,
            scope,
            project,
        });
        self.name.set(name);
    }

    fn enqueue_host(self, request: Result<HostReply, String>, next: Option<Page>) {
        self.busy.set(request.is_ok());
        match request {
            Ok(reply) => {
                self.host_reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, next)));
                self.error.set(None);
            }
            Err(error) => self.error.set(Some(error)),
        }
    }

    fn enqueue(self, request: Result<Reply, String>, return_to_list: bool) {
        match request {
            Ok(reply) => {
                self.reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, return_to_list)));
                self.busy.set(true);
                self.error.set(None);
            }
            Err(error) => self.error.set(Some(error)),
        }
    }

    fn reload(self, state: &ViewState) {
        self.enqueue(state.load_host_profiles(), false);
    }

    fn submit(self, state: &ViewState, revision: u64, page: &Page) {
        if self.busy.get_untracked() {
            return;
        }
        let name = self.name.get_untracked();
        let address = self.address.get_untracked();
        let change = match page {
            Page::List | Page::Details(_) | Page::Project(..) | Page::Name { .. } => return,
            Page::Add => {
                ProfileDraft::from_url(name.trim(), address.trim()).map(ProfileChange::Add)
            }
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
            Ok(change) => self.enqueue(state.edit_host_profiles(revision, change), true),
            Err(error) => self.error.set(Some(error.to_string())),
        }
    }

    fn poll(self, disconnected: impl Fn() -> String) {
        if let Some((result, next)) = self.host_reply.with(|slot| take_reply(slot)) {
            self.busy.set(false);
            match result.unwrap_or_else(|_| Err(disconnected())) {
                Ok(()) => {
                    if let Some(page) = next {
                        self.show(page);
                    }
                }
                Err(error) => self.error.set(Some(error)),
            }
        }
        if let Some((result, return_to_list)) = self.reply.with(|slot| take_reply(slot)) {
            self.busy.set(false);
            match result.unwrap_or_else(|_| Err(disconnected())) {
                Ok(catalog) => {
                    if return_to_list {
                        self.show(Page::List);
                    }
                    self.catalog.set(Some(catalog));
                }
                Err(error) => self.error.set(Some(error)),
            }
        }
    }
}

fn take_reply<T, C>(
    slot: &RefCell<Option<(std::sync::mpsc::Receiver<T>, C)>>,
) -> Option<(Result<T, TryRecvError>, C)> {
    let mut slot = slot.borrow_mut();
    let result = slot.as_ref()?.0.try_recv();
    if matches!(result, Err(TryRecvError::Empty)) {
        return None;
    }
    slot.take().map(|(_, context)| (result, context))
}

fn address_locked(record: &ProfileRecord) -> bool {
    record.expected_backend.is_some() || record.configuration.endpoint.is_unsupported()
}

fn endpoint_text(endpoint: &ProfileEndpoint) -> String {
    match endpoint {
        ProfileEndpoint::Unix { socket } => format!("unix://{}", socket.display()),
        ProfileEndpoint::Url { url } => url.clone(),
        ProfileEndpoint::Remote { host, port, .. }
            if host.contains(':') && !host.starts_with('[') =>
        {
            format!("tcp://[{host}]:{port}")
        }
        ProfileEndpoint::Remote { host, port, .. } => format!("tcp://{host}:{port}"),
    }
}

pub(crate) fn modal(state: ViewState, manager: HostManager, copy: Locale) -> impl IntoElement {
    let editor_blocked = state.composition_blocked();
    let name_composing = signal(false);
    let address_composing = signal(false);
    let composing = move || editor_blocked.get() || name_composing.get() || address_composing.get();
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    if state.has_host_connection() {
        let state = state.clone();
        set_interval(std::time::Duration::from_millis(100), move || {
            manager.poll(|| tr(MessageId::NavigatorHostProfilesUnavailable));
            let local_visible = manager.open.get_untracked()
                && manager
                    .page
                    .with_untracked(|page| matches!(page, Page::Details(HostTarget::Local)));
            manager.secure_listener.poll(&state, local_visible);
        });
    }
    let scrim = octarium_ui_theme::occlusion::region(move || manager.open.get());
    let card = octarium_ui_theme::occlusion::region(move || manager.open.get());
    when(
        move || manager.open.get(),
        move || {
            name_composing.set(false);
            address_composing.set(false);
            if state.has_host_connection() {
                manager.reload(&state);
            }
            let dismiss = move || {
                if !composing() && !manager.busy.get_untracked() {
                    manager.open.set(false);
                }
            };
            on_key_with(
                "escape",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| dismiss(),
            );
            let close = element_ref();
            let focused = stored(std::cell::Cell::new(false));
            let reload = state.clone();
            let form_state = state.clone();
            let page_title = move || {
                tr(match manager.page.get() {
                    Page::List => MessageId::NavigatorHostManage,
                    Page::Details(_) => MessageId::NavigatorHostDetails,
                    Page::Project(..) => MessageId::NavigatorProjects,
                    Page::Name {
                        project: Some(_), ..
                    } => MessageId::NavigatorRenameProject,
                    Page::Name { .. } => MessageId::NavigatorHostName,
                    Page::Add => MessageId::NavigatorHostAdd,
                    Page::Edit(_) => MessageId::NavigatorHostEdit,
                    Page::Remove(_) => MessageId::NavigatorHostDelete,
                })
            };
            dialog::overlay(50)
            .test_id("host-manager")
            .label(move || SharedString::from(page_title()))
            .child(when(|| true, octarium_ui_theme::occlusion::modal))
            .child(dialog::backdrop().element_ref(&scrim).on_press(dismiss))
            .child(dialog::card(480.0).element_ref(&card)
                .on_layout(move |_: &Bounds<Points>| {
                    if !focused.with(|f| f.replace(true)) { close.focus(); }
                })
                .child(view().flex_row().flex_none().items_center().gap(px(space::SM))
                    .px(px(dimension::DIALOG_INSET)).pt(px(dimension::DIALOG_INSET))
                    .child(dialog::heading("server", page_title).flex_1())
                    .child(dialog::close_button().element_ref(&close)
                        .accessibility_label(move || Some(tr(MessageId::NavigatorHostManagerClose).into()))
                        .disabled(move || manager.busy.get() || composing())
                        .on_press(dismiss)))
                .child(style::quiet_scroll().flex_shrink(1.0).min_h(px(0.0)).child(
                    view().flex_col().flex_none().px(px(dimension::DIALOG_INSET)).pb(px(dimension::DIALOG_INSET)).pt(px(space::LG)).gap(px(space::MD))
                    .child(when(move || manager.busy.get(), move || {
                        dialog::notice("loader-circle", move || tr(MessageId::NavigatorHostProfilesPending), ColorRole::Muted)
                    }))
                    .child(when(move || manager.error.get().is_some(), move || {
                        view().flex_col().gap(px(space::SM))
                            .child(dialog::notice("alert-circle", move || manager.error.get().unwrap_or_default(), ColorRole::Danger))
                            .child(dialog::actions().child(action(copy, MessageId::NavigatorHostProfilesReload, move || manager.busy.get() || composing(), {
                                let reload = reload.clone(); move || manager.reload(&reload)
                            })))
                    }))
                    .child(dynamic(move || {
                        let page = manager.page.get();
                        let body = view().flex_col().gap(px(space::MD)).w_full();
                        let catalog = manager.catalog.get();
                        let blocked = move || manager.busy.get() || composing();
                        let detail = detail::Detail { state: &form_state, manager, copy, blocked };
                        match page {
                            Page::List => {
                                let body = body.child(detail.local_row()).child(detail.attached_row());
                                if let Some(catalog) = catalog {
                                    profile_list(body, &catalog, manager, copy, blocked, &form_state)
                                } else {
                                    body
                                }
                            }
                            Page::Details(target) => detail.host(body, target, catalog.as_ref()),
                            Page::Project(target, project) => detail.project(body, target, project),
                            Page::Name { target, scope, project } =>
                                detail.name_form(body, target, scope, project, name_composing),
                            Page::Add | Page::Edit(_) | Page::Remove(_) => {
                                let Some(catalog) = catalog else { return body; };
                                let state = form_state.clone();
                                let revision = catalog.revision;
                                let deleting = matches!(&page, Page::Remove(_));
                                let unavailable = move || blocked() || (!deleting && (manager.name.get().trim().is_empty() || manager.address.get().trim().is_empty()));
                                let submit = {
                                    let page = page.clone();
                                    move || {
                                        if !unavailable() { manager.submit(&state, revision, &page); }
                                    }
                                };
                                let (body, confirm) = match &page {
                                    Page::Remove(record) => (
                                        body.child(text(record.configuration.label.clone()).modern_type(typography::HEADING))
                                            .child(dialog::notice("alert-circle", move || tr(MessageId::NavigatorHostRemoveHint), ColorRole::Danger)),
                                        MessageId::NavigatorHostDelete,
                                    ),
                                    _ => {
                                        let locked = matches!(&page, Page::Edit(record) if address_locked(record));
                                        (body.child(field(copy, MessageId::NavigatorHostName, manager.name, name_composing, move || manager.busy.get(), true, submit.clone()))
                                            .child(field(copy, MessageId::NavigatorHostAddress, manager.address, address_composing, move || locked || manager.busy.get(), false, submit.clone()))
                                            .child(text(move || tr(if locked { MessageId::NavigatorHostAddressLocked } else { MessageId::NavigatorHostAddressHint }))
                                                .modern_secondary()), MessageId::SettingsSave)
                                    }
                                };
                                body.child(dialog::actions()
                                    .child(action(copy, MessageId::NavigatorCancel, blocked, move || manager.show(Page::List)))
                                    .child(action(copy, confirm, unavailable, submit)))
                            }
                        }
                    })))))
            .into_element()
        },
    )
}

fn profile_list(
    body: View,
    catalog: &ProfileCatalog,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
    state: &ViewState,
) -> View {
    let model = state.model;
    body.child(if catalog.profiles.is_empty() {
        dialog::notice(
            "server",
            move || {
                copy.with(|i| {
                    i.borrow_mut()
                        .tr(MessageId::NavigatorHostProfilesEmpty, &[])
                })
            },
            ColorRole::Muted,
        )
        .into_element()
    } else {
        view()
            .flex_col()
            .gap(px(space::XS))
            .children(
                catalog
                    .profiles
                    .iter()
                    .map(|record| {
                        let edit = record.clone();
                        let remove = record.clone();
                        let target = HostTarget::Remote(record.id.clone());
                        let profile = record.id.clone();
                        let online = computed(move || {
                            model.with(|m| {
                                m.daemons
                                    .iter()
                                    .any(|row| row.id.as_ref() == Some(&profile) && row.connected)
                            })
                        });
                        octarium_ui_component::surface::item_card()
                            .rounded(px(shape::MEDIA))
                            .border(px(0.0))
                            .bg(style::neutral(style::surface::BADGE))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        text(record.configuration.label.clone())
                                            .modern_type(typography::PROJECT)
                                            .truncate(),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(dimension::DETAIL_GAP))
                                            .child(octarium_ui_component::badge::connection_dot(
                                                move || online.get(),
                                            ))
                                            .child(
                                                text(move || {
                                                    copy.with(|i| {
                                                        i.borrow_mut().tr(
                                                            if online.get() {
                                                                MessageId::NavigatorHostOnline
                                                            } else {
                                                                MessageId::NavigatorHostOffline
                                                            },
                                                            &[],
                                                        )
                                                    })
                                                })
                                                .modern_secondary(),
                                            ),
                                    ),
                            )
                            .child(
                                dialog::actions()
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostDetails,
                                        blocked,
                                        move || manager.inspect(target.clone()),
                                    ))
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostEdit,
                                        blocked,
                                        move || manager.show(Page::Edit(edit.clone())),
                                    ))
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostDelete,
                                        blocked,
                                        move || manager.show(Page::Remove(remove.clone())),
                                    )),
                            )
                    })
                    .collect::<Vec<_>>(),
            )
            .into_element()
    })
    .child(dialog::actions().child(action(
        copy,
        MessageId::NavigatorHostAdd,
        blocked,
        move || manager.show(Page::Add),
    )))
}

fn field(
    copy: Locale,
    label: MessageId,
    value: Signal<String>,
    composing: Signal<bool>,
    disabled: impl Fn() -> bool + 'static,
    autofocus: bool,
    submit: impl Fn() + 'static,
) -> impl IntoElement {
    let field = element_ref();
    let focused = stored(std::cell::Cell::new(false));
    let title = move || copy.with(|i| i.borrow_mut().tr(label, &[]));
    view()
        .flex_col()
        .gap(px(space::XS))
        .on_layout(move |_: &Bounds<Points>| {
            if autofocus && !focused.with(|state| state.replace(true)) {
                field.focus();
            }
        })
        .child(text(title).modern_secondary())
        .child(
            dialog::field()
                .element_ref(&field)
                .on_submit(move |_: &str| {
                    if !composing.get_untracked() {
                        submit();
                    }
                })
                .label(title)
                .value(move || value.get())
                .disabled(disabled)
                .on_composition_change(move |event: &Composition| composing.set(event.composing))
                .on_blur(move || composing.set(false))
                .on_change(move |s: &str| value.set(s.to_owned())),
        )
}

fn action(
    copy: Locale,
    label: MessageId,
    disabled: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    labeled_action(
        label,
        move || copy.with(|i| i.borrow_mut().tr(label, &[])),
        disabled,
        press,
    )
}

fn connection_action(
    copy: Locale,
    label: MessageId,
    host: String,
    disabled: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    labeled_action(
        label,
        move || {
            copy.with(|i| {
                i.borrow_mut()
                    .tr(label, &[("host", UiValue::Text(host.clone()))])
            })
        },
        disabled,
        press,
    )
}

fn labeled_action(
    label: MessageId,
    title: impl Fn() -> String + Clone + 'static,
    disabled: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let (icon, tone) = match label {
        MessageId::NavigatorHostAdd => ("plus", Action::Primary),
        MessageId::SettingsSave => ("check", Action::Primary),
        MessageId::NavigatorHostDelete => ("trash", Action::Danger),
        MessageId::NavigatorHostEdit
        | MessageId::NavigatorHostName
        | MessageId::NavigatorHostRenameAdvertised => ("pencil", Action::Neutral),
        MessageId::NavigatorHostProfilesReload | MessageId::NavigatorHostRetry => {
            ("refresh-cw", Action::Neutral)
        }
        MessageId::NavigatorHostDetails => ("server", Action::Neutral),
        MessageId::NavigatorHostConnect => ("plug", Action::Neutral),
        MessageId::NavigatorHostDisconnect => ("unplug", Action::Neutral),
        MessageId::NavigatorAddProjectFolder => ("plus", Action::Neutral),
        MessageId::NavigatorRenameProject => ("pencil", Action::Neutral),
        MessageId::NavigatorHostArchiveProject => ("archive", Action::Neutral),
        MessageId::NavigatorHostRestoreProject => ("undo-2", Action::Neutral),
        MessageId::NavigatorHostBack => ("arrow-left", Action::Neutral),
        MessageId::NavigatorHostArchivedProjects => ("archive", Action::Neutral),
        _ => ("close", Action::Neutral),
    };
    let accessibility = title.clone();
    dialog::action(icon, tone)
        .accessibility_label(move || Some(accessibility().into()))
        .disabled(disabled)
        .on_press(press)
        .child(text(title))
}
