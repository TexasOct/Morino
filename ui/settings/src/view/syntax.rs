//! Syntax light/dark theme category. The persisted IDs use the neutral syntax
//! preference and the existing coalesced writer. The catalog, resource status
//! and operation receipts come from the shared syntax service.
use std::{future::Future, path::PathBuf, pin::Pin, rc::Rc};

use morino_domain::settings::syntax::SyntaxThemePreferences;
use morino_ui_kit::{
    self as ui_kit,
    design::FeedbackLevel,
    style::{self, ColorRole, ModernStyled, space, weight::EMPHASIS},
};
use nsh_base::{SelectEvent, SelectItem, SelectValue};
use nsh_core::prelude::*;

use super::{copy::Copy, panel::SettingsPanel};
use crate::style::{
    dimension::{SETTINGS_LABEL_MIN, SETTINGS_ROW_INSET_Y},
    typography::{SETTINGS_NOTE, SETTINGS_ROW},
};

pub(super) mod resources;

/// Host picker for one syntax resource. `Ok(None)` cancels the import before admission.
pub type SyntaxResourcePicker =
    Rc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Option<PathBuf>, String>>>>>;

/// One accepted theme, mirrored from the resource owner's catalog entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntaxThemeOption {
    pub id: String,
    pub name: String,
}

/// The resource owner's accepted catalog and revisions. Diagnostics are shown
/// verbatim: a failed candidate is never presented as an available resource.
/// A catalog is always produced by an owner, so it has no default: an empty
/// catalog would otherwise look like a real publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntaxCatalogView {
    /// The resource owner that produced this catalog. Ordinary refreshes keep the
    /// same token; a different token is a new owner and cannot confirm the previous
    /// owner's pending request.
    pub owner: SyntaxOwner,
    pub themes: Vec<SyntaxThemeOption>,
    pub syntax_revision: u64,
    pub theme_revision: u64,
    pub diagnostics: Vec<String>,
}

/// Identity of the resource owner instance. It is an explicit token, not a
/// counter: re-attaching a refreshed catalog from the same owner keeps it, so an
/// ordinary refresh never resets in-flight state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntaxOwner(pub u64);

/// Identity of one admitted resource operation, scoped to its owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntaxRequest(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxOperationKind {
    Reload,
    Import,
}

impl SyntaxOperationKind {
    fn label(self, copy: Copy) -> String {
        copy.text(match self {
            Self::Reload => crate::i18n::SettingsMessage::SettingsSyntaxReload,
            Self::Import => crate::i18n::SettingsMessage::SettingsSyntaxImport,
        })
    }
}

/// Owner-published lifecycle of one admitted request. `Pending` must only be
/// published for a request that was actually admitted; a refused or never-started
/// operation is reported through [`SyntaxActions`] returning `Err`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyntaxOperationState {
    Pending,
    Completed {
        diagnostics: Vec<String>,
    },
    Rejected {
        error: String,
    },
    /// The owner stopped without a receipt. The mutation may have happened;
    /// neither success nor rejection is known, and it must not be replayed.
    Unconfirmed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntaxOperation {
    pub owner: SyntaxOwner,
    pub request: SyntaxRequest,
    pub kind: SyntaxOperationKind,
    pub state: SyntaxOperationState,
}

/// Import picking can finish without admitting an operation: `Ok(None)` is
/// cancellation, not success or failure.
pub type SyntaxImport =
    Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<SyntaxRequest>, String>>>>>;

/// Non-blocking admission on the resource owner's side. Every admitted request
/// must receive an exact terminal publication; a refusal never invents one.
#[derive(Clone)]
pub struct SyntaxActions {
    pub reload: Rc<dyn Fn() -> Result<SyntaxRequest, String>>,
    pub import: Option<SyntaxImport>,
}

/// Preview renderer for one side of the light/dark sample.
pub type SyntaxPreview = Rc<dyn Fn(bool) -> AnyElement>;

/// One resource operation this view admitted, kept until its own terminal state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum LocalOperation {
    #[default]
    Idle,
    /// The owner refused before anything started, or no owner is attached.
    NotStarted {
        kind: SyntaxOperationKind,
        error: String,
    },
    /// Admitted by the owner. `running` records that the owner reported this
    /// request as in progress; a terminal publication has not matched yet.
    Admitted {
        owner: SyntaxOwner,
        kind: SyntaxOperationKind,
        request: SyntaxRequest,
        running: bool,
    },
    /// The owner's terminal state, kept here so a later foreign publication cannot
    /// rewind it.
    Completed {
        owner: SyntaxOwner,
        kind: SyntaxOperationKind,
        request: SyntaxRequest,
        diagnostics: Vec<String>,
    },
    Rejected {
        owner: SyntaxOwner,
        kind: SyntaxOperationKind,
        request: SyntaxRequest,
        error: String,
    },
    Unconfirmed {
        owner: SyntaxOwner,
        kind: SyntaxOperationKind,
        request: SyntaxRequest,
    },
    /// The owner was replaced before this request reached a terminal state.
    Unavailable { kind: SyntaxOperationKind },
}

/// Fixed-size resource-operation state: one slot for this view's own admission and
/// its terminal result, one slot for the latest publication that is not ours. No
/// unbounded request table, and no single slot that lets an external operation
/// overwrite a finished local one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SyntaxResourceState {
    owner: Option<SyntaxOwner>,
    /// Highest request id accepted from the current owner. Request ids increase
    /// strictly within one owner and are never reused, so they are the publication
    /// order; this is not reset by clearing the external slot or by a same-owner
    /// catalog refresh.
    order: Option<SyntaxRequest>,
    local: LocalOperation,
    external: Option<SyntaxOperation>,
}

impl SyntaxResourceState {
    /// A catalog refresh from the same owner changes nothing here. A different
    /// owner token cannot confirm the previous owner's pending request, so that
    /// request becomes an unconfirmed outcome rather than success.
    pub(crate) fn attached(&mut self, owner: SyntaxOwner) {
        if self.owner == Some(owner) {
            return;
        }
        if let LocalOperation::Admitted {
            owner: previous,
            kind,
            ..
        } = self.local
        {
            // Report the previous owner's in-flight request as unconfirmed instead of
            // keeping it matchable by the new owner's numeric ids.
            let _ = previous;
            self.local = LocalOperation::Unavailable { kind };
        }
        self.owner = Some(owner);
        // A new owner has its own monotonically increasing request space.
        self.order = None;
        self.external = None;
    }

    /// Record this view's own admission attempt.
    pub(crate) fn admitted(
        &mut self,
        kind: SyntaxOperationKind,
        outcome: Result<SyntaxRequest, String>,
    ) {
        let Some(owner) = self.owner else {
            self.local = LocalOperation::NotStarted {
                kind,
                error: "no resource owner is attached, so nothing was started".to_owned(),
            };
            return;
        };
        match outcome {
            Ok(request) => {
                self.local = LocalOperation::Admitted {
                    owner,
                    kind,
                    request,
                    running: false,
                };
                // Admitted work belongs to the same age domain as accepted
                // publications: it raises the order (pruning anything older) before a
                // terminal-before-return publication can be adopted.
                self.raise_order(request);
                // A synchronous owner may publish the terminal state before its
                // callback returns; adopt it instead of waiting for a second one.
                self.adopt(owner, kind, request);
            }
            Err(error) => self.local = LocalOperation::NotStarted { kind, error },
        }
    }

    fn adopt(&mut self, owner: SyntaxOwner, kind: SyntaxOperationKind, request: SyntaxRequest) {
        let Some(operation) = self.external.clone() else {
            return;
        };
        if operation.owner != owner || operation.request != request || operation.kind != kind {
            return;
        }
        match operation.state {
            SyntaxOperationState::Pending => {
                self.local = LocalOperation::Admitted {
                    owner,
                    kind,
                    request,
                    running: true,
                };
            }
            _ => self.apply_terminal(operation),
        }
        self.raise_order(request);
        self.external = None;
    }

    /// The single age invariant for this owner: `order` is the highest request id the
    /// view has admitted or accepted, and the external slot may never survive below
    /// it. An older external operation is pruned here, once, for every path that
    /// admits or accepts work; an entry at the current order is kept so a
    /// terminal-before-return publication can still be adopted.
    fn raise_order(&mut self, request: SyntaxRequest) {
        let order = match self.order {
            Some(order) if order.0 >= request.0 => order,
            _ => {
                self.order = Some(request);
                request
            }
        };
        if self
            .external
            .as_ref()
            .is_some_and(|external| external.request.0 < order.0)
        {
            self.external = None;
        }
    }

    /// One owner publication. Only a matching request and kind can advance this
    /// view's own operation; everything else stays in the external slot.
    pub(crate) fn published(&mut self, operation: SyntaxOperation) {
        if self.owner != Some(operation.owner) {
            // Stale owner token: never applied to current state.
            return;
        }
        if matches!(&self.local, LocalOperation::Admitted { owner, kind, request, .. }
            if *owner == operation.owner
                && *kind == operation.kind
                && *request == operation.request)
        {
            // The identity stays available after `apply_terminal` consumes the
            // operation.
            let owner = operation.owner;
            let kind = operation.kind;
            let request = operation.request;
            match operation.state {
                SyntaxOperationState::Pending => {
                    self.local = LocalOperation::Admitted {
                        owner,
                        kind,
                        request,
                        running: true,
                    };
                }
                _ => self.apply_terminal(operation),
            }
            self.raise_order(request);
            // This publication confirms the local request; it says nothing about a
            // different, newer external operation. Clear the slot only when it holds
            // exactly this request, so a later B keeps its state and terminal fence.
            if self.external.as_ref().is_some_and(|external| {
                external.owner == owner && external.kind == kind && external.request == request
            }) {
                self.external = None;
            }
            return;
        }
        // External slot: the owner's current operation only. An older request can
        // neither clear a newer operation's busy state nor re-lock a finished one,
        // and an accepted terminal is never rewound by a late `Pending`.
        match self.order {
            Some(order) if operation.request.0 < order.0 => {}
            Some(order) if operation.request.0 == order.0 => {
                let Some(current) = self.external.as_ref() else {
                    // The slot was cleared; a same-id publication cannot revive it.
                    return;
                };
                if current.request != operation.request || current.kind != operation.kind {
                    // Inconsistent same-id publication: keep the accepted one.
                    return;
                }
                if matches!(
                    current.state,
                    SyntaxOperationState::Completed { .. }
                        | SyntaxOperationState::Rejected { .. }
                        | SyntaxOperationState::Unconfirmed
                ) {
                    // Terminal already accepted for this request.
                    return;
                }
                if matches!(operation.state, SyntaxOperationState::Pending) {
                    // Duplicate `Pending` adds nothing.
                    return;
                }
                self.external = Some(operation);
            }
            _ => {
                self.raise_order(operation.request);
                self.external = Some(operation);
            }
        }
    }

    fn apply_terminal(&mut self, operation: SyntaxOperation) {
        self.local = match operation.state {
            SyntaxOperationState::Pending => return,
            SyntaxOperationState::Completed { diagnostics } => LocalOperation::Completed {
                owner: operation.owner,
                kind: operation.kind,
                request: operation.request,
                diagnostics,
            },
            SyntaxOperationState::Rejected { error } => LocalOperation::Rejected {
                owner: operation.owner,
                kind: operation.kind,
                request: operation.request,
                error,
            },
            SyntaxOperationState::Unconfirmed => LocalOperation::Unconfirmed {
                owner: operation.owner,
                kind: operation.kind,
                request: operation.request,
            },
        };
    }

    /// Full identity of the last local operation, including the owner that issued
    /// it, so a numeric id reused by another owner can never be mistaken for it.
    fn local_request(&self) -> Option<(SyntaxOwner, SyntaxOperationKind, SyntaxRequest)> {
        match &self.local {
            LocalOperation::Admitted {
                owner,
                kind,
                request,
                ..
            }
            | LocalOperation::Completed {
                owner,
                kind,
                request,
                ..
            }
            | LocalOperation::Rejected {
                owner,
                kind,
                request,
                ..
            }
            | LocalOperation::Unconfirmed {
                owner,
                kind,
                request,
            } => Some((*owner, *kind, *request)),
            LocalOperation::Idle
            | LocalOperation::NotStarted { .. }
            | LocalOperation::Unavailable { .. } => None,
        }
    }

    pub(super) fn local_level(&self) -> FeedbackLevel {
        match &self.local {
            LocalOperation::NotStarted { .. } | LocalOperation::Rejected { .. } => {
                FeedbackLevel::Error
            }
            LocalOperation::Unavailable { .. } | LocalOperation::Unconfirmed { .. } => {
                FeedbackLevel::Warning
            }
            LocalOperation::Admitted { owner, .. } if self.owner != Some(*owner) => {
                FeedbackLevel::Warning
            }
            LocalOperation::Completed { diagnostics, .. } if !diagnostics.is_empty() => {
                FeedbackLevel::Warning
            }
            _ => FeedbackLevel::Info,
        }
    }
    pub(super) fn external_level(&self) -> FeedbackLevel {
        match self.external.as_ref().map(|operation| &operation.state) {
            Some(SyntaxOperationState::Rejected { .. }) => FeedbackLevel::Error,
            Some(SyntaxOperationState::Unconfirmed) => FeedbackLevel::Warning,
            _ => FeedbackLevel::Info,
        }
    }

    /// This view's own line: its admission, its terminal state, or "unconfirmed".
    pub(super) fn local_line(&self, copy: Copy) -> String {
        let mut args = Vec::new();
        let id = match &self.local {
            LocalOperation::Idle => return String::new(),
            LocalOperation::NotStarted { kind, error } => {
                args.extend([
                    ("kind", kind.label(copy)),
                    (
                        "reason",
                        if self.owner.is_none() {
                            copy.text(crate::i18n::SettingsMessage::SettingsSyntaxResourcesNone)
                        } else {
                            error.clone()
                        },
                    ),
                ]);
                crate::i18n::SettingsMessage::SettingsOperationNotStarted
            }
            LocalOperation::Admitted {
                owner,
                kind,
                request,
                running,
            } => {
                args.extend([("kind", kind.label(copy)), ("id", request.0.to_string())]);
                if self.owner != Some(*owner) {
                    crate::i18n::SettingsMessage::SettingsOperationUnconfirmed
                } else if *running {
                    crate::i18n::SettingsMessage::SettingsOperationRunning
                } else {
                    crate::i18n::SettingsMessage::SettingsOperationAdmitted
                }
            }
            LocalOperation::Completed {
                owner,
                kind,
                request,
                diagnostics,
            } => {
                args.extend([
                    ("kind", kind.label(copy)),
                    ("id", request.0.to_string()),
                    ("reason", diagnostics.first().cloned().unwrap_or_default()),
                    (
                        "summary",
                        if self.owner != Some(*owner) {
                            copy.text(crate::i18n::SettingsMessage::SettingsPreviousOwner)
                        } else {
                            String::new()
                        },
                    ),
                ]);
                crate::i18n::SettingsMessage::SettingsOperationCompleted
            }
            LocalOperation::Rejected {
                owner,
                kind,
                request,
                error,
            } => {
                args.extend([
                    ("kind", kind.label(copy)),
                    ("id", request.0.to_string()),
                    ("reason", error.clone()),
                    (
                        "summary",
                        if self.owner != Some(*owner) {
                            copy.text(crate::i18n::SettingsMessage::SettingsPreviousOwner)
                        } else {
                            String::new()
                        },
                    ),
                ]);
                crate::i18n::SettingsMessage::SettingsOperationFailed
            }
            LocalOperation::Unconfirmed { kind, request, .. } => {
                args.extend([("kind", kind.label(copy)), ("id", request.0.to_string())]);
                crate::i18n::SettingsMessage::SettingsOperationUnconfirmed
            }
            LocalOperation::Unavailable { kind } => {
                args.extend([("kind", kind.label(copy)), ("id", String::new())]);
                crate::i18n::SettingsMessage::SettingsOperationUnconfirmed
            }
        };
        copy.format(id, &args)
    }

    /// The owner's current foreign operation, reported separately from this view's
    /// own result. Its own request (or a stale duplicate of it) is never repeated
    /// here.
    pub(super) fn external_line(&self, copy: Copy) -> Option<String> {
        let operation = self.external.as_ref()?;
        if self.local_request() == Some((operation.owner, operation.kind, operation.request)) {
            return None;
        }
        let (id, reason) = match &operation.state {
            SyntaxOperationState::Pending => (
                crate::i18n::SettingsMessage::SettingsExternalRunning,
                String::new(),
            ),
            SyntaxOperationState::Completed { .. } => (
                crate::i18n::SettingsMessage::SettingsExternalCompleted,
                String::new(),
            ),
            SyntaxOperationState::Rejected { error } => (
                crate::i18n::SettingsMessage::SettingsExternalFailed,
                error.clone(),
            ),
            SyntaxOperationState::Unconfirmed => (
                crate::i18n::SettingsMessage::SettingsOperationUnconfirmed,
                String::new(),
            ),
        };
        Some(copy.format(
            id,
            &[
                ("id", operation.request.0.to_string()),
                ("reason", reason),
                ("kind", operation.kind.label(copy)),
            ],
        ))
    }

    /// True while this view's request is admitted without a terminal state, or while
    /// the owner reports another operation in progress. A stale publication for a
    /// request this view already finished cannot block the controls again.
    fn is_busy(&self) -> bool {
        matches!(self.local, LocalOperation::Admitted { .. })
            || self.external.as_ref().is_some_and(|operation| {
                matches!(operation.state, SyntaxOperationState::Pending)
                    && self.local_request()
                        != Some((operation.owner, operation.kind, operation.request))
            })
    }
}

pub(super) fn row(panel: SettingsPanel, dark: bool) -> impl IntoElement {
    let copy = panel.copy;
    let preview = panel.syntax_preview;
    let is_dark = panel.is_dark();
    let blocked = panel.interaction_blocked();
    let preview_override = signal(None::<bool>);
    let preview_dark = computed(move || preview_override.get().unwrap_or_else(|| is_dark.get()));
    let title = if dark {
        crate::i18n::SettingsMessage::SyntaxDarkTheme
    } else {
        crate::i18n::SettingsMessage::SyntaxLightTheme
    };
    let content = view()
        .flex_col()
        .modern_type(SETTINGS_ROW)
        .child(crate::style::setting_row(
            move || copy.text(title),
            None::<fn() -> String>,
            options(panel, dark),
        ));
    if !dark {
        return content;
    }
    content.child(dynamic(move || {
        preview.get().map_or_else(
            || view().into_element(),
            |render| {
                view()
                    .flex_col()
                    .gap(px(space::SM))
                    .pb(px(SETTINGS_ROW_INSET_Y))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(space::SM))
                            .pt(px(space::XS))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w(px(0.0))
                                    .child(
                                        style::icon("code")
                                            .w(px(13.0))
                                            .h(px(13.0))
                                            .text_color(style::color(ColorRole::Quiet)),
                                    )
                                    .child(
                                        text(move || copy.text(crate::i18n::SettingsMessage::SettingsSyntaxPreview))
                                            .modern_type(SETTINGS_NOTE)
                                            .font_weight(EMPHASIS)
                                            .text_color(style::color(ColorRole::Muted))
                                            .truncate(),
                                    ),
                            )
                            .child(ui_kit::control::segmented_toggle(
                                vec![
                                    ui_kit::control::SegmentedOption {
                                        icon: "sun",
                                        label: Rc::new(move || {
                                            copy.text(crate::i18n::SettingsMessage::SettingsSyntaxPreviewLight)
                                        }),
                                        test_id: "syntax-preview-toggle-light",
                                    },
                                    ui_kit::control::SegmentedOption {
                                        icon: "moon",
                                        label: Rc::new(move || {
                                            copy.text(crate::i18n::SettingsMessage::SettingsSyntaxPreviewDark)
                                        }),
                                        test_id: "syntax-preview-toggle-dark",
                                    },
                                ],
                                move || usize::from(preview_dark.get()),
                                move || blocked.get(),
                                || false,
                                move |index| preview_override.set(Some(index == 1)),
                                "syntax-preview-mode-toggle",
                            )),
                    )
                    .child(dynamic(move || render(preview_dark.get())))
                    .into_element()
            },
        )
    }))
}

fn options(panel: SettingsPanel, dark: bool) -> impl IntoElement {
    let feedback = panel.feedback;
    let catalog = panel.catalog;
    let copy = panel.copy;
    let composing = panel.composing;
    let search_composing = panel.search_composing;
    let picker_open = panel.font_picker_open;
    let expanded = signal(false);
    let import_picker_open = panel.syntax_picker_open;
    // Keep selection inside the popup available while navigation is pinned.
    let blocked =
        computed(move || composing.get() || search_composing.get() || import_picker_open.get());
    let title = if dark {
        crate::i18n::SettingsMessage::SyntaxDarkTheme
    } else {
        crate::i18n::SettingsMessage::SyntaxLightTheme
    };
    crate::style::settings_select()
        .items(move || {
            let mut items = vec![SelectItem::new(
                "default",
                copy.text(crate::i18n::SettingsMessage::SyntaxDefault),
            )];
            if let Some(view) = catalog.get() {
                items.extend(
                    view.themes
                        .into_iter()
                        .map(|theme| SelectItem::new(format!("theme:{}", theme.id), theme.name)),
                );
            }
            items
        })
        .value(move || {
            SelectValue::Controlled(Some(
                stored_id(&feedback.get().preferences.syntax, dark)
                    .map_or_else(|| "default".into(), |id| format!("theme:{id}"))
                    .into(),
            ))
        })
        .disabled(move || blocked.get())
        .accessibility_label(move || Some(copy.text(title).into()))
        .on_open_change(move |event: &SelectEvent| {
            if let SelectEvent::OpenChange(open, _) = event {
                expanded.set(*open);
                picker_open.set(*open);
            }
        })
        .on_change(move |value: &Option<SharedString>| {
            if blocked.get() {
                return;
            }
            match value.as_deref() {
                Some("default") => panel.choose_syntax_theme(dark, None),
                Some(value) => {
                    if let Some(id) = value.strip_prefix("theme:")
                        && catalog.with(|view| {
                            view.as_ref()
                                .is_some_and(|view| view.themes.iter().any(|theme| theme.id == id))
                        })
                    {
                        panel.choose_syntax_theme(dark, Some(id.to_owned()));
                    }
                }
                None => {}
            }
        })
        .trigger(crate::style::settings_select_trigger(
            "code",
            move || {
                let Some(id) = stored_id(&feedback.get().preferences.syntax, dark) else {
                    return copy.text(crate::i18n::SettingsMessage::SyntaxDefault);
                };
                catalog
                    .get()
                    .and_then(|view| {
                        view.themes
                            .into_iter()
                            .find(|theme| theme.id == id)
                            .map(|theme| theme.name)
                    })
                    .unwrap_or(id)
            },
            move || expanded.get(),
        ))
}

pub(super) fn resource_section(panel: SettingsPanel) -> impl IntoElement {
    resources(panel.clone(), panel.catalog, panel.actions)
}

fn resources(
    panel: SettingsPanel,
    catalog: Signal<Option<SyntaxCatalogView>>,
    actions: Signal<Option<SyntaxActions>>,
) -> impl IntoElement {
    let copy = panel.copy;
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(space::MD))
        .py(px(SETTINGS_ROW_INSET_Y))
        .child(
            view()
                .flex_col()
                .items_start()
                .flex_1()
                .min_w(px(SETTINGS_LABEL_MIN))
                .gap(px(space::XS))
                .child(crate::style::setting_label_stack(
                    move || copy.text(crate::i18n::SettingsMessage::SettingsSyntaxResources),
                    Some(move || {
                        copy.text(crate::i18n::SettingsMessage::SettingsSyntaxResourcesHint)
                    }),
                ))
                .child(
                    text(move || match catalog.get() {
                        None => {
                            copy.text(crate::i18n::SettingsMessage::SettingsSyntaxResourcesNone)
                        }
                        Some(view) => copy.format(
                            crate::i18n::SettingsMessage::SettingsSyntaxThemesCount,
                            &[("count", view.themes.len().to_string())],
                        ),
                    })
                    .modern_type(SETTINGS_NOTE)
                    .text_color(style::color(ColorRole::Quiet))
                    .text_left(),
                ),
        )
        .child(when(
            move || actions.get().is_some(),
            move || action_buttons(panel.clone(), actions),
        ))
}

/// The native picker future can be cancelled with its mounted branch. Always
/// release the retained panel's navigation pin, including on scope disposal.
struct ImportPin {
    picking: Signal<bool>,
    engine: Option<nsh_core::element::EngineId>,
}

impl ImportPin {
    fn new(picking: Signal<bool>) -> Self {
        Self {
            picking,
            engine: nsh_core::element::engine_id(),
        }
    }
}

impl Drop for ImportPin {
    fn drop(&mut self) {
        if self.engine.is_some() && nsh_core::element::engine_id() == self.engine {
            self.picking.try_set(false);
        }
    }
}

fn action_buttons(
    panel: SettingsPanel,
    actions: Signal<Option<SyntaxActions>>,
) -> impl IntoElement {
    let state = panel.syntax;
    let reload = actions;
    let reload_busy = state;
    let import = actions;
    let import_busy = state;
    let reload_panel = panel.clone();
    let copy = panel.copy;
    let composing = panel.interaction_blocked();
    let picking = panel.syntax_picker_open;
    let import_panel = panel;
    use morino_ui_kit::button::{ButtonSize, ButtonTone, labeled_button};

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(space::SM))
        .child(
            labeled_button(ButtonTone::Surface, ButtonSize::Medium, "refresh-cw")
                .rounded_full()
                .px(px(14.0))
                .border(px(0.5))
                .border_color(style::surface_border())
                .shadow(style::glass_pill_shadows())
                .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
                .accessibility_label(move || {
                    Some(
                        copy.text(crate::i18n::SettingsMessage::SettingsSyntaxReload)
                            .into(),
                    )
                })
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(reload_busy.get().is_busy(), 1.0))
                })
                .disabled(move || composing.get() || reload_busy.get().is_busy())
                .on_press(move || {
                    if composing.get() || reload_busy.get().is_busy() {
                        return;
                    }
                    if let Some(actions) = reload.get() {
                        reload_panel.record_syntax_admission(
                            SyntaxOperationKind::Reload,
                            (actions.reload)(),
                        );
                    }
                })
                .child(text(move || {
                    copy.text(crate::i18n::SettingsMessage::SettingsSyntaxReload)
                })),
        )
        .child(when(
            move || {
                actions
                    .get()
                    .is_some_and(|actions| actions.import.is_some())
            },
            move || {
                let import_panel = import_panel.clone();
                labeled_button(ButtonTone::AccentSoft, ButtonSize::Medium, "import")
                    .rounded_full()
                    .px(px(14.0))
                    .border(px(0.5))
                    .border_color(style::surface_border())
                    .shadow(style::glass_pill_shadows())
                    .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
                    .accessibility_label(move || {
                        Some(
                            copy.text(crate::i18n::SettingsMessage::SettingsSyntaxImport)
                                .into(),
                        )
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(import_busy.get().is_busy(), 1.0)
                        })
                    })
                    .disabled(move || composing.get() || import_busy.get().is_busy())
                    .on_press(move || {
                        if composing.get() || import_busy.get().is_busy() {
                            return;
                        }
                        let Some(actions) = import.get() else {
                            return;
                        };
                        let Some(import) = &actions.import else {
                            return;
                        };
                        let owner = import_panel
                            .catalog
                            .get_untracked()
                            .map(|catalog| catalog.owner);
                        picking.set(true);
                        let pin = ImportPin::new(picking);
                        let future = import();
                        let panel = import_panel.clone();
                        spawn(async move {
                            let outcome = future.await;
                            drop(pin);
                            // A replaced owner has its own request space. Its old
                            // callback cannot admit work on behalf of the new owner.
                            if panel.catalog.get_untracked().map(|catalog| catalog.owner) != owner {
                                return;
                            }
                            match outcome {
                                Ok(Some(request)) => panel.record_syntax_admission(
                                    SyntaxOperationKind::Import,
                                    Ok(request),
                                ),
                                Ok(None) => {}
                                Err(error) => panel.record_syntax_admission(
                                    SyntaxOperationKind::Import,
                                    Err(error),
                                ),
                            }
                        });
                    })
                    .child(text(move || {
                        copy.text(crate::i18n::SettingsMessage::SettingsSyntaxImport)
                    }))
            },
        ))
}

fn stored_id(syntax: &SyntaxThemePreferences, dark: bool) -> Option<String> {
    if dark {
        syntax.dark.clone()
    } else {
        syntax.light.clone()
    }
}

#[cfg(test)]
mod tests;
