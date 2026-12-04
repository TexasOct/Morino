//! A client-owned browser tab. Only its logical ID and last loaded address are saved.
pub(in crate::nsh) mod links;
mod surface;

use std::any::Any;

use nsh_core::{
    element::{Composition, WebNavigation},
    prelude::*,
};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_component::{
    button::{ButtonSize, ButtonTone, button, icon_button},
    dialog,
    input::text_field,
};
use octarium_ui_surface::window::tab::{Tab, TabKind};
use octarium_ui_theme::{
    design::FeedbackLevel,
    occlusion::Occlusion,
    style::{self, ColorRole, dimension, space},
};

use crate::nsh::{
    ui::notifications::Notifications,
    window::{
        ViewState,
        kinds::TabCopy,
        pane::{item::PaneItem, projection::Pane},
    },
};

pub(in crate::nsh) const KIND: BrowserKind = BrowserKind;
pub(in crate::nsh) struct BrowserKind;
struct BrowserTab(TabCopy);

fn tr(copy: TabCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

impl TabKind for BrowserKind {
    fn id(&self) -> &'static str {
        "browser"
    }
    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        identity.downcast_ref::<BrowserTabId>()?;
        Some(Box::new(BrowserTab(*host?.downcast::<TabCopy>().ok()?)))
    }
    fn requires_backend(&self) -> bool {
        false
    }
    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        Some(identity.downcast_ref::<BrowserTabId>()?.as_str().to_owned())
    }
}

impl Tab for BrowserTab {
    fn title(&self) -> String {
        tr(self.0, MessageId::BrowserTab)
    }
    fn close_title(&self) -> String {
        self.title()
    }
    fn accessibility(&self) -> String {
        self.title()
    }
    fn dirty(&self) -> bool {
        false
    }
    fn decoration(&self) -> AnyElement {
        style::icon("globe")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .into_element()
    }
}

const ADDRESS_PREFERRED_WIDTH: f32 = 176.0;

fn touch() -> bool {
    matches!(
        idiom(),
        nsh_core::platform::Idiom::Phone | nsh_core::platform::Idiom::Pad
    )
}

fn tool_button(icon: &str) -> nsh_base::ButtonElement {
    icon_button(ButtonTone::Ghost, ButtonSize::Compact, icon)
        .style_when(touch, |s| s.size(px(dimension::MOBILE_TOUCH)))
}

fn tool_icon(icon: &str) -> impl IntoElement {
    style::icon(icon)
        .size(px(dimension::COMPACT_ICON))
        .accessibility_elements_hidden(true)
}

pub(in crate::nsh) fn mount(
    state: ViewState,
    item: PaneItem,
    copy: TabCopy,
    interactive: Memo<bool>,
) -> AnyElement {
    let (Some(workspace), Some(id)) = (
        state.selected_workspace.get_untracked(),
        item.as_browser().cloned(),
    ) else {
        return view().into_element();
    };
    let links = use_context::<links::Links>();
    let open_links = state.clone();
    let links_tab = id.clone();
    let links_trigger = element_ref();
    let key = (workspace.clone(), id);
    let urls = state.browser_urls;
    let initial = urls.with_untracked(|urls| {
        urls.get(&key)
            .map(|url| url.as_str().to_owned())
            .unwrap_or_default()
    });
    let address = signal(initial.clone());
    let source = if initial.is_empty() {
        "about:blank".into()
    } else {
        initial
    };
    let edited = signal(false);
    let composing = signal(false);
    let nav = signal(WebNavigation::default());
    let available = signal(None::<bool>);
    let web = surface::Surface::new();
    spawn(async move {
        available.try_set(Some(web.available().await));
    });
    let stopped = signal(false);
    let occlusion = use_context::<Occlusion>();
    let covered = move || !interactive.get() || occlusion.is_some_and(Occlusion::modal);
    let blocked = move || available.get() != Some(true) || covered();
    let notifications = use_context::<Notifications>();
    let notify = move |id| {
        if let Some(notifications) = notifications {
            notifications.publish_at(UiText::message(id), FeedbackLevel::Error);
        }
    };
    let selection = Pane::new(&state).selected();
    let leaf = state.leaf_id();
    let selected_workspace = state.selected_workspace;
    let placements = state.placements;
    let current = move || {
        selected_workspace.with_untracked(|current| current.as_ref() == Some(&workspace))
            && selection.with_untracked(|selected| selected.as_ref() == Some(&item))
    };
    let current_for_event = current.clone();
    let current_for_error = current.clone();
    let current_for_unavailable = current.clone();
    let toolbar_width = signal(f32::INFINITY);
    let stacked = move || {
        let count = 3.0 + u8::from(links.is_some()) as f32 + u8::from(web.has_dev_tools()) as f32;
        let size = if touch() {
            dimension::MOBILE_TOUCH
        } else {
            ButtonSize::Compact.height()
        };
        toolbar_width.get() < ADDRESS_PREFERRED_WIDTH + count * size + (count + 2.0) * space::XS
    };
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .w_full()
                .style_when(stacked, |s| s.flex_col().items_stretch())
                .on_layout(move |bounds: &Bounds<Points>| toolbar_width.set(bounds.size.width.0))
                .gap(px(space::XS))
                .p(px(space::XS))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .flex_none()
                        .max_w(percentage(1.0))
                        .gap(px(space::XS))
                        .child(
                            tool_button("arrow-left")
                                .accessibility_label(tr(copy, MessageId::BrowserBack))
                                .disabled(move || blocked() || !nav.with(|n| n.can_go_back))
                                .on_press(move || web.go_back()),
                        )
                        .child(
                            tool_button("arrow-right")
                                .accessibility_label(tr(copy, MessageId::BrowserForward))
                                .disabled(move || blocked() || !nav.with(|n| n.can_go_forward))
                                .on_press(move || web.go_forward()),
                        )
                        .child(
                            button(ButtonTone::Ghost, ButtonSize::Compact)
                                .w(px(ButtonSize::Compact.height()))
                                .h(px(ButtonSize::Compact.height()))
                                .p(px(0.0))
                                .style_when(touch, |s| s.size(px(dimension::MOBILE_TOUCH)))
                                .accessibility_label(move || {
                                    Some(
                                        tr(
                                            copy,
                                            if nav.with(|n| n.loading) {
                                                MessageId::BrowserStop
                                            } else {
                                                MessageId::BrowserReload
                                            },
                                        )
                                        .into(),
                                    )
                                })
                                .child(when(
                                    move || nav.with(|n| n.loading),
                                    || tool_icon("square"),
                                ))
                                .child(when(
                                    move || !nav.with(|n| n.loading),
                                    || tool_icon("refresh-cw"),
                                ))
                                .disabled(blocked)
                                .on_press(move || {
                                    if nav.with_untracked(|n| n.loading) {
                                        stopped.set(true);
                                        nav.update(|n| n.loading = false);
                                        web.stop_loading();
                                    } else {
                                        stopped.set(false);
                                        web.reload();
                                    }
                                }),
                        )
                        .child(when(
                            move || web.has_dev_tools(),
                            move || {
                                tool_button("code")
                                    .accessibility_label("Chromium DevTools")
                                    .disabled(blocked)
                                    .on_press(move || web.dev_tools())
                            },
                        ))
                        .child(when(
                            move || links.is_some(),
                            move || {
                                let state = open_links.clone();
                                let id = links_tab.clone();
                                tool_button("link")
                                    .element_ref(&links_trigger)
                                    .accessibility_label(tr(copy, MessageId::BrowserLinks))
                                    .disabled(covered)
                                    .on_press(move || {
                                        if let Some(links) = links {
                                            links.open(&state, id.clone(), links_trigger);
                                        }
                                    })
                            },
                        )),
                )
                .child(
                    text_field()
                        .flex_1()
                        .min_w(px(0.0))
                        .style_when(stacked, |s| s.flex_none().w_full())
                        .style_when(touch, |s| s.min_h(px(dimension::MOBILE_TOUCH)))
                        .label(move || tr(copy, MessageId::BrowserAddress))
                        .placeholder(move || tr(copy, MessageId::BrowserAddress))
                        .disabled(blocked)
                        .value(move || address.get())
                        .on_change(move |value: &str| {
                            edited.set(true);
                            address.set(value.to_owned());
                        })
                        .on_composition_change(move |value: &Composition| {
                            composing.set(value.composing)
                        })
                        .on_submit(move |value: &str| {
                            if composing.get_untracked() || !current() || blocked() {
                                return;
                            }
                            let Some(url) = BrowserUrl::parse(value.trim()) else {
                                notify(MessageId::BrowserInvalidAddress);
                                return;
                            };
                            edited.set(false);
                            address.set(url.as_str().to_owned());
                            stopped.set(false);
                            web.load(&url);
                        }),
                ),
        )
        .child(when(
            move || available.get() == Some(false),
            move || {
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(dialog::notice(
                        "circle-alert",
                        move || tr(copy, MessageId::BrowserUnavailable),
                        ColorRole::Muted,
                    ))
            },
        ))
        .child(when(
            move || available.get() == Some(true),
            move || {
                let current_for_unavailable = current_for_unavailable.clone();
                let current_for_error = current_for_error.clone();
                let current_for_event = current_for_event.clone();
                let key = key.clone();
                web.render(
                    source.clone(),
                    covered,
                    move |_: &str| {
                        if current_for_unavailable() {
                            available.set(Some(false));
                        }
                    },
                    move |_: &str| {
                        if current_for_error() {
                            nav.update(|n| n.loading = false);
                            if available.get_untracked() == Some(true) && !stopped.get_untracked() {
                                notify(MessageId::BrowserLoadFailed);
                            }
                        }
                    },
                    {
                        let current = current_for_event.clone();
                        move |n: &WebNavigation| {
                            if current() {
                                if n.loading {
                                    stopped.set(false);
                                }
                                nav.set(n.clone());
                            }
                        }
                    },
                    move |n: &WebNavigation| {
                        if !current_for_event() {
                            return;
                        }
                        if let Some(url) = BrowserUrl::parse(&n.url) {
                            if !edited.get_untracked() {
                                address.set(url.as_str().to_owned());
                            }
                            let needs_save = placements.with_untracked(|p| {
                                p.destinations.get(&(key.0.clone(), leaf)).is_some_and(|d| {
                                    d.selected.as_ref().and_then(PaneItem::as_browser)
                                        == Some(&key.1)
                                })
                            });
                            if needs_save
                                && urls.with_untracked(|urls| urls.get(&key) != Some(&url))
                            {
                                urls.update(|urls| {
                                    urls.insert(key.clone(), url);
                                });
                            }
                        }
                    },
                )
            },
        ))
        .into_element()
}
