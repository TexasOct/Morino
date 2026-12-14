//! Settings adoption and presentation of the shared syntax service.
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_core::{Color, prelude::*};
use octarium_domain::settings::fonts::FontTarget;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, typography};
use octarium_ui_syntax::{
    highlight::Rgba,
    preview::{self, Preview, PreviewPaint},
    service::{CatalogRead, CatalogSnapshot, ResourceOutcome, SyntaxAppearance, SyntaxService},
};

use super::{
    SettingsPanel, SyntaxActions, SyntaxCatalogView, SyntaxOperation, SyntaxOperationKind,
    SyntaxOperationState, SyntaxOwner, SyntaxRequest, SyntaxResourcePicker, SyntaxThemeOption,
};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

type Pending = Rc<RefCell<Vec<(SyntaxRequest, SyntaxOperationKind)>>>;

pub(in crate::view) fn attach(
    panel: SettingsPanel,
    service: SyntaxService,
    pick_resource: SyntaxResourcePicker,
) {
    let copy = panel.copy;
    let owner = SyntaxOwner(NEXT_OWNER.fetch_add(1, Ordering::Relaxed));
    let pending: Pending = Rc::default();
    let reload_service = service.clone();
    let reload_pending = pending.clone();
    let reload_panel = panel.clone();
    let import_service = service.clone();
    let import_pending = pending.clone();
    let import_panel = panel.clone();
    let actions = SyntaxActions {
        reload: Rc::new(move || {
            admit(
                &reload_panel,
                &reload_pending,
                owner,
                SyntaxOperationKind::Reload,
                reload_service.reload(),
            )
        }),
        import: Some(Rc::new(move || {
            let service = import_service.clone();
            let pending = import_pending.clone();
            let panel = import_panel.clone();
            let picker = pick_resource.clone();
            Box::pin(async move {
                let label = copy.text(MessageId::SettingsSyntaxImport);
                let Some(path) = picker(label).await? else {
                    return Ok(None);
                };
                admit(
                    &panel,
                    &pending,
                    owner,
                    SyntaxOperationKind::Import,
                    service.import(path),
                )
                .map(Some)
            })
        })),
    };
    let paints = signal([PreviewPaint::default(), PreviewPaint::default()]);
    let names = signal([None::<String>, None]);
    let family = panel.font_family(FontTarget::File);
    let size = panel.resolved_font_size(FontTarget::File);
    let metrics = move || style::scale_type(typography::CODE, size.get(), typography::CODE.size);
    panel.set_syntax_preview(Rc::new(move |dark| {
        let selected = computed(move || paints.get()[usize::from(dark)].clone());
        view()
            .test_id(if dark {
                "syntax-preview-dark"
            } else {
                "syntax-preview-light"
            })
            .flex_col()
            .min_w(px(0.0))
            .rounded(px(style::shape::CARD))
            .border(px(dimension::BORDER))
            .border_color(move || preview_color(ColorRole::SoftBorder, dark))
            .overflow_hidden()
            .bg(move || {
                selected.get().background.map_or_else(
                    || AdaptiveColor::from(preview_color(ColorRole::Inset, dark)),
                    |color| color_value(color).into(),
                )
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(28.0))
                    .px(px(12.0))
                    .border_b(px(dimension::BORDER))
                    .border_color(move || preview_color(ColorRole::SoftBorder, dark))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                style::icon("code")
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .text_color(move || preview_color(ColorRole::Muted, dark)),
                            )
                            .child(
                                text(move || copy.text(MessageId::SettingsSyntaxPreview))
                                    .modern_type(typography::SETTINGS_NOTE)
                                    .text_color(move || preview_color(ColorRole::Muted, dark)),
                            ),
                    )
                    .child(
                        view()
                            .min_w(px(0.0))
                            .flex_shrink(1.0)
                            .px(px(6.0))
                            .rounded(px(style::shape::INLINE))
                            .bg(if dark {
                                style::surface_tint().dark
                            } else {
                                style::surface_tint().light
                            })
                            .style_when(
                                move || names.with(|names| names[usize::from(dark)].is_none()),
                                |s| s.hidden(),
                            )
                            .child(
                                text(move || {
                                    names.with(|names| {
                                        names[usize::from(dark)].clone().unwrap_or_default()
                                    })
                                })
                                .min_w(px(0.0))
                                .truncate()
                                .modern_type(typography::SETTINGS_NOTE)
                                .text_color(move || preview_color(ColorRole::Muted, dark)),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_col()
                    .min_w(px(0.0))
                    .px(px(14.0))
                    .py(px(12.0))
                    .child(dynamic(move || {
                        let paint = selected.get();
                        text(if paint.runs.is_empty() {
                            preview::SOURCE
                        } else {
                            ""
                        })
                        .font_family(move || family.get())
                        .text_size(move || px(metrics().size))
                        .line_height(move || px(metrics().line_height))
                        .children(paint.runs.into_iter().map(|run| {
                            let fragment = text(run.text)
                                .text_color(color_value(run.style.color))
                                .font_weight(if run.style.bold {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::NORMAL
                                });
                            let fragment = if run.style.italic {
                                fragment.italic()
                            } else {
                                fragment
                            };
                            if run.style.underline {
                                fragment.underline()
                            } else {
                                fragment
                            }
                        }))
                    }))
                    .child(
                        text(move || {
                            let paint = selected.get();
                            paint.diagnostic.unwrap_or_else(|| {
                                if paint.runs.is_empty() {
                                    copy.text(MessageId::SyntaxLoading)
                                } else {
                                    String::new()
                                }
                            })
                        })
                        .modern_secondary()
                        .text_color(style::color(ColorRole::Muted)),
                    ),
            )
            .into_element()
    }));
    let themes = panel.syntax_themes();
    let following = service.clone();
    let preview = RefCell::new(None::<Preview>);
    let active = panel.syntax_preview_active();
    let last_catalog = RefCell::new(None);
    set_interval(Duration::from_millis(50), move || {
        let visible = active.get_untracked();
        if !visible && preview.borrow_mut().take().is_some() {
            paints.set(Default::default());
        }
        match following.catalog_state() {
            CatalogRead::Ready(catalog) => {
                panel.set_syntax_resource_error(
                    (!following.worker_alive()).then(|| copy.text(MessageId::CoreUnavailable)),
                );
                let next = catalog_view(owner, &catalog);
                if last_catalog.borrow().as_ref() != Some(&next) {
                    panel.attach_syntax_resources(next.clone(), actions.clone());
                    *last_catalog.borrow_mut() = Some(next);
                }
                if visible {
                    let choices = themes.get_untracked();
                    let appearances = [
                        SyntaxAppearance {
                            dark: false,
                            theme: choices.light,
                        },
                        SyntaxAppearance {
                            dark: true,
                            theme: choices.dark,
                        },
                    ];
                    names.set(std::array::from_fn(|side| {
                        catalog.theme_name(&appearances[side])
                    }));
                    paints.set(
                        preview
                            .borrow_mut()
                            .get_or_insert_with(|| Preview::new(following.clone()))
                            .paint(&catalog, &appearances),
                    );
                }
            }
            CatalogRead::Unavailable => {
                let error = following
                    .bootstrap_error()
                    .unwrap_or_else(|| copy.text(MessageId::CoreUnavailable));
                panel.set_syntax_resource_error(Some(error.clone()));
                paints.set(std::array::from_fn(|_| PreviewPaint {
                    diagnostic: Some(error.clone()),
                    ..Default::default()
                }));
            }
            CatalogRead::Pending => {}
        }
        pending.borrow_mut().retain(|(request, kind)| {
            let Some(outcome) = following.claim(request.0) else {
                return true;
            };
            panel.publish_syntax_operation(SyntaxOperation {
                owner,
                request: *request,
                kind: *kind,
                state: operation_state(outcome),
            });
            false
        });
    });
}

// The preview chrome follows the side it represents, not the window appearance.
fn preview_color(role: ColorRole, dark: bool) -> Hsla {
    let color = AdaptiveColor::from(style::color(role));
    if dark { color.dark } else { color.light }
}

fn color_value(color: Rgba) -> Color {
    Color::rgba(color.r, color.g, color.b, color.a)
}

fn catalog_view(owner: SyntaxOwner, catalog: &CatalogSnapshot) -> SyntaxCatalogView {
    let status = catalog.status();
    SyntaxCatalogView {
        owner,
        themes: catalog
            .themes()
            .iter()
            .map(|theme| SyntaxThemeOption {
                id: theme.id.clone(),
                name: theme.name.clone(),
            })
            .collect(),
        syntax_revision: status.syntax_revision,
        theme_revision: status.theme_revision,
        diagnostics: status
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.clone())
            .collect(),
    }
}

fn admit(
    panel: &SettingsPanel,
    pending: &Pending,
    owner: SyntaxOwner,
    kind: SyntaxOperationKind,
    outcome: Result<u64, octarium_ui_syntax::service::SyntaxAdmissionError>,
) -> Result<SyntaxRequest, String> {
    let request = SyntaxRequest(outcome.map_err(|error| error.to_string())?);
    pending.borrow_mut().push((request, kind));
    panel.publish_syntax_operation(SyntaxOperation {
        owner,
        request,
        kind,
        state: SyntaxOperationState::Pending,
    });
    Ok(request)
}

fn operation_state(outcome: ResourceOutcome) -> SyntaxOperationState {
    match outcome {
        ResourceOutcome::Completed { status, .. } => SyntaxOperationState::Completed {
            diagnostics: status
                .diagnostics
                .into_iter()
                .map(|diagnostic| diagnostic.message)
                .collect(),
        },
        ResourceOutcome::Rejected { error, .. } => SyntaxOperationState::Rejected { error },
        ResourceOutcome::Unknown { .. } => SyntaxOperationState::Unconfirmed,
    }
}

#[cfg(test)]
mod tests;
