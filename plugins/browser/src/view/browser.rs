//! A client-owned browser tab. Only its logical ID is saved.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_domain::workspace::{BrowserTabId, BrowserUrl};
use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone, button, icon_button},
    design::FeedbackLevel,
    dialog,
    input::text_field,
    occlusion::Occlusion,
    style::{
        self, ColorRole, ModernStyled, dimension, shape::PICKER_SEARCH, space,
        typography::MOBILE_UI,
    },
};
use nsh_base::ButtonElement;
use nsh_core::{
    element::{Composition, WebNavigation},
    prelude::*,
};

use super::{BrowserFeedback, links, surface::Surface, tr};
use crate::{tab::TabCopy, window::BrowserApi};

const ADDRESS_PREFERRED_WIDTH: f32 = 176.0;
const INLINE_HEADER_BREAKPOINT: f32 = 480.0;
#[allow(dead_code)]
const HEADER_RESERVE_BASE: f32 = 300.0;
#[allow(dead_code)]
const HEADER_LINKS_RESERVE: f32 = 26.0;
#[allow(dead_code)]
const HEADER_DEVTOOLS_RESERVE: f32 = 26.0;
#[allow(dead_code)]
const HEADER_URL_DEFAULT: f32 = 260.0;
#[allow(dead_code)]
const HEADER_URL_MIN: f32 = 140.0;
#[allow(dead_code)]
const HEADER_URL_MAX: f32 = 620.0;

fn tool_button(icon: &str) -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Compact)
        .size(px(ButtonSize::Compact.height()))
        .p(px(0.0))
        .style_when(style::is_touch_layout, |s| {
            s.size(|| px(style::mobile_touch_target()))
        })
        .child(tool_icon(icon))
}

#[allow(dead_code)]
fn header_tool_button(icon: &str) -> ButtonElement {
    icon_button(ButtonTone::Ghost, ButtonSize::Compact, icon).h(px(dimension::DENSE_CONTROL_HEIGHT))
}

fn tool_icon(icon: &str) -> impl IntoElement {
    style::adaptive_icon(icon, dimension::COMPACT_ICON, dimension::MOBILE_ICON_MD)
        .accessibility_elements_hidden(true)
}

/// Shared reactive state connecting a browser pane's header chrome and WebView body.
#[derive(Clone)]
pub(crate) struct BrowserChrome {
    host: BrowserApi,
    id: BrowserTabId,
    copy: TabCopy,
    interactive: Memo<bool>,
    feedback: Rc<dyn Fn(UiText, FeedbackLevel)>,
    address: Signal<String>,
    edited: Signal<bool>,
    composing: Signal<bool>,
    nav: Signal<WebNavigation>,
    available: Signal<Option<bool>>,
    stopped: Signal<bool>,
    pane_width: Signal<f32>,
    has_dev_tools: Signal<bool>,
    surface: Rc<RefCell<Option<Surface>>>,
}

impl BrowserChrome {
    pub(crate) fn new(
        host: BrowserApi,
        id: BrowserTabId,
        copy: TabCopy,
        interactive: Memo<bool>,
        feedback: Rc<dyn Fn(UiText, FeedbackLevel)>,
    ) -> Self {
        let selected_workspace = host.selected_workspace();
        let workspace_selected = selected_workspace.is_some();
        let initial = selected_workspace
            .map(|workspace| {
                let key = (workspace, id.clone());
                host.browser_window().urls.with_untracked(|urls| {
                    urls.get(&key)
                        .map(|url| url.as_str().to_owned())
                        .unwrap_or_default()
                })
            })
            .unwrap_or_default();
        let available = super::surface::available();
        Self {
            host,
            id,
            copy,
            interactive,
            feedback,
            address: signal(initial),
            edited: signal(false),
            composing: signal(false),
            nav: signal(WebNavigation::default()),
            available: signal(workspace_selected.then_some(available)),
            stopped: signal(false),
            pane_width: signal(0.0),
            has_dev_tools: signal(workspace_selected && available),
            surface: Rc::default(),
        }
    }

    fn inline_header(&self) -> bool {
        if style::is_touch_layout() {
            return false;
        }
        let width = self.pane_width.get();
        width == 0.0 || width >= INLINE_HEADER_BREAKPOINT
    }

    #[allow(dead_code)]
    fn url_width(&self, has_links: bool) -> f32 {
        let width = self.pane_width.get();
        if width <= 0.0 {
            return HEADER_URL_DEFAULT;
        }
        let mut reserve = HEADER_RESERVE_BASE;
        if has_links {
            reserve += HEADER_LINKS_RESERVE;
        }
        if self.has_dev_tools.get() {
            reserve += HEADER_DEVTOOLS_RESERVE;
        }
        (width - reserve).clamp(HEADER_URL_MIN, HEADER_URL_MAX)
    }

    fn notify(&self, id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>) {
        crate::i18n::register();
        (self.feedback)(UiText::from_ref(id), FeedbackLevel::Error);
    }

    fn with_surface(&self, f: impl FnOnce(Surface)) {
        if let Some(surface) = *self.surface.borrow() {
            f(surface);
        }
    }

    fn address_field(&self, in_header: bool) -> Input {
        let blocked_state = self.clone();
        let current_state = self.clone();
        let submit_state = self.clone();
        let copy = self.copy;
        let address = self.address;
        let edited = self.edited;
        let composing = self.composing;
        let occlusion = use_context::<Occlusion>();
        let blocked = move || {
            blocked_state.available.get() != Some(true)
                || !blocked_state.interactive.get()
                || occlusion.is_some_and(Occlusion::modal)
        };
        let field = text_field()
            .h(px(dimension::DENSE_CONTROL_HEIGHT))
            .min_h(px(dimension::DENSE_CONTROL_HEIGHT))
            .style_when(
                move || !in_header && style::is_touch_layout(),
                |s| {
                    s.h(|| px(style::mobile_touch_target()))
                        .min_h(|| px(style::mobile_touch_target()))
                        .modern_type(MOBILE_UI)
                },
            )
            .rounded(px(PICKER_SEARCH))
            .bg(style::wash_surface())
            .hover(|s| s.bg(style::wash_surface()))
            .focus(|s| s.bg(style::focus_surface()))
            .label(move || tr(copy, crate::i18n::BrowserMessage::BrowserAddress))
            .placeholder(move || tr(copy, crate::i18n::BrowserMessage::BrowserAddress))
            .disabled(blocked)
            .value(move || address.get())
            .on_change(move |value: &str| {
                edited.set(true);
                address.set(value.to_owned());
            })
            .on_composition_change(move |value: &Composition| composing.set(value.composing))
            .on_submit(move |value: &str| {
                let is_blocked = submit_state.available.get_untracked() != Some(true)
                    || !submit_state.interactive.get_untracked()
                    || occlusion.is_some_and(Occlusion::modal);
                if composing.get_untracked()
                    || !current_state.host.is_browser_selected()
                    || is_blocked
                {
                    return;
                }
                let Some(url) = BrowserUrl::parse(value.trim()) else {
                    submit_state.notify(crate::i18n::BrowserMessage::BrowserInvalidAddress);
                    return;
                };
                edited.set(false);
                address.set(url.as_str().to_owned());
                submit_state.stopped.set(false);
                submit_state.with_surface(|web| web.load(&url));
            });
        if in_header {
            field
                .w_full()
                .min_w(px(HEADER_URL_MIN))
                .test_id("browser-header-address")
        } else {
            field.flex_1().min_w(px(0.0))
        }
    }

    fn reload_button(&self, in_header: bool) -> ButtonElement {
        let copy = self.copy;
        let nav = self.nav;
        let stopped = self.stopped;
        let this = self.clone();
        let blocked_state = self.clone();
        let occlusion = use_context::<Occlusion>();
        let blocked = move || {
            blocked_state.available.get() != Some(true)
                || !blocked_state.interactive.get()
                || occlusion.is_some_and(Occlusion::modal)
        };
        let height = if in_header {
            dimension::DENSE_CONTROL_HEIGHT
        } else {
            ButtonSize::Compact.height()
        };
        button(ButtonTone::Ghost, ButtonSize::Compact)
            .w(px(ButtonSize::Compact.height()))
            .h(px(height))
            .p(px(0.0))
            .style_when(
                move || !in_header && style::is_touch_layout(),
                |s| s.size(|| px(style::mobile_touch_target())),
            )
            .accessibility_label(move || {
                Some(
                    tr(
                        copy,
                        if nav.with(|n| n.loading) {
                            crate::i18n::BrowserMessage::BrowserStop
                        } else {
                            crate::i18n::BrowserMessage::BrowserReload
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
                    this.with_surface(|web| web.stop_loading());
                } else {
                    stopped.set(false);
                    this.with_surface(|web| web.reload());
                }
            })
    }

    fn nav_buttons(&self, in_header: bool) -> impl IntoElement {
        let copy = self.copy;
        let nav = self.nav;
        let occlusion = use_context::<Occlusion>();
        let back_state = self.clone();
        let fwd_state = self.clone();
        let blocked_back = move || {
            back_state.available.get() != Some(true)
                || !back_state.interactive.get()
                || occlusion.is_some_and(Occlusion::modal)
        };
        let blocked_fwd = move || {
            fwd_state.available.get() != Some(true)
                || !fwd_state.interactive.get()
                || occlusion.is_some_and(Occlusion::modal)
        };
        let back_web = self.clone();
        let fwd_web = self.clone();
        let make_button = move |icon: &'static str| {
            if in_header {
                header_tool_button(icon)
            } else {
                tool_button(icon)
            }
        };
        view()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(if in_header { space::XXS } else { space::XS }))
            .child(
                make_button("arrow-left")
                    .accessibility_label(tr(copy, crate::i18n::BrowserMessage::BrowserBack))
                    .disabled(move || blocked_back() || !nav.with(|n| n.can_go_back))
                    .on_press(move || back_web.with_surface(|web| web.go_back())),
            )
            .child(
                make_button("arrow-right")
                    .accessibility_label(tr(copy, crate::i18n::BrowserMessage::BrowserForward))
                    .disabled(move || blocked_fwd() || !nav.with(|n| n.can_go_forward))
                    .on_press(move || fwd_web.with_surface(|web| web.go_forward())),
            )
            .child(self.reload_button(in_header))
    }

    fn utility_buttons(&self, in_header: bool, links: Option<links::Links>) -> impl IntoElement {
        let copy = self.copy;
        let occlusion = use_context::<Occlusion>();
        let dev_state = self.clone();
        let dev_web = self.clone();
        let has_dev_tools = self.has_dev_tools;
        let links_host = self.host.clone();
        let links_tab = self.id.clone();
        let links_trigger = element_ref();
        let interactive = self.interactive;
        let covered = move || !interactive.get() || occlusion.is_some_and(Occlusion::modal);
        let blocked = move || dev_state.available.get() != Some(true) || covered();
        let make_button = move |icon: &'static str| {
            if in_header {
                header_tool_button(icon)
            } else {
                tool_button(icon)
            }
        };
        view()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(if in_header { space::XXS } else { space::XS }))
            .child(when(
                move || has_dev_tools.get(),
                move || {
                    let dev_web = dev_web.clone();
                    make_button("code")
                        .accessibility_label("Web Inspector")
                        .disabled(blocked)
                        .on_press(move || dev_web.with_surface(|web| web.dev_tools()))
                },
            ))
            .child(when(
                move || links.is_some(),
                move || {
                    let host = links_host.clone();
                    let id = links_tab.clone();
                    make_button("link")
                        .element_ref(&links_trigger)
                        .accessibility_label(tr(copy, crate::i18n::BrowserMessage::BrowserLinks))
                        .disabled(covered)
                        .on_press(move || {
                            if let Some(links) = links {
                                links.open(&host, id.clone(), links_trigger);
                            }
                        })
                },
            ))
    }

    /// Leading pane-header controls: navigation buttons and responsive pill URL bar.
    #[allow(dead_code)]
    pub(crate) fn header_leading(&self) -> AnyElement {
        let this = self.clone();
        let show = self.clone();
        let links = use_context::<links::Links>();
        let has_links = links.is_some();
        when(
            move || show.inline_header(),
            move || {
                let state = this.clone();
                let url_state = this.clone();
                view()
                    .test_id("browser-header-leading")
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(space::XS))
                    .h(px(dimension::PANE_HEADER))
                    .child(state.nav_buttons(true))
                    .child(
                        view()
                            .flex_none()
                            .w(move || px(url_state.url_width(has_links)))
                            .min_w(px(HEADER_URL_MIN))
                            .child(state.address_field(true)),
                    )
            },
        )
        .into_element()
    }

    /// Trailing pane-header actions: Web Inspector (when available) and workspace links.
    #[allow(dead_code)]
    pub(crate) fn header_badge(&self) -> AnyElement {
        let this = self.clone();
        let show = self.clone();
        let links = use_context::<links::Links>();
        when(
            move || show.inline_header() && (show.has_dev_tools.get() || links.is_some()),
            move || {
                view()
                    .test_id("browser-header-badge")
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .h(px(dimension::PANE_HEADER))
                    .child(this.utility_buttons(true, links))
            },
        )
        .into_element()
    }

    pub(crate) fn mount_body(&self) -> AnyElement {
        let Some(workspace) = self.host.selected_workspace() else {
            return view().into_element();
        };
        let links = use_context::<links::Links>();
        let key = (workspace, self.id.clone());
        let web = Surface::new();
        *self.surface.borrow_mut() = Some(web);
        let available = self.available;
        let occlusion = use_context::<Occlusion>();
        let host = self.host.clone();
        let visible = computed(move || host.is_browser_selected());
        let covered = move || !visible.get() || occlusion.is_some_and(Occlusion::modal);
        let feedback = stored(use_context::<BrowserFeedback>());
        let fallback_feedback = self.feedback.clone();
        let notify = move |id: crate::i18n::BrowserMessage| {
            let sent = feedback.with(|feedback| {
                if let Some(feedback) = feedback {
                    (feedback.0)(UiText::from_ref(id), FeedbackLevel::Error);
                    true
                } else {
                    false
                }
            });
            if !sent {
                fallback_feedback(UiText::from_ref(id), FeedbackLevel::Error);
            }
        };
        let current_for_error = move || visible.get_untracked();
        let host_save = self.host.clone();
        let toolbar_width = self.pane_width;
        let has_dev_tools = self.has_dev_tools;
        let stacked = move || {
            let count =
                3.0 + u8::from(links.is_some()) as f32 + u8::from(has_dev_tools.get()) as f32;
            let size = if style::is_touch_layout() {
                style::mobile_touch_target()
            } else {
                ButtonSize::Compact.height()
            };
            toolbar_width.get() < ADDRESS_PREFERRED_WIDTH + count * size + (count + 2.0) * space::XS
        };
        let inline_check = self.clone();
        let body_state = self.clone();
        let copy = self.copy;
        let nav = self.nav;
        let stopped = self.stopped;
        let address = self.address;
        let edited = self.edited;
        // Restoring a workspace must not start a renderer for every saved tab.
        // Once visited, keep the native view through tab switches and resizes.
        let seen = Cell::new(false);
        let selection = self.host.clone();
        let visited = computed(move || {
            let next = seen.get() || selection.is_browser_selected();
            seen.set(next);
            next
        });
        let popup_host = self.host.clone();
        let popup_leaf = self.host.leaf_id();
        view()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .on_layout(move |bounds: &Bounds<Points>| toolbar_width.set(bounds.size.width.0))
            .child(when(
                move || !inline_check.inline_header(),
                move || {
                    view()
                        .test_id("browser-body-toolbar")
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .w_full()
                        .style_when(stacked, |s| s.flex_col().items_stretch())
                        .gap(px(space::XS))
                        .px(px(space::SM))
                        .py(px(space::XS))
                        .style_when(style::is_touch_layout, |s| {
                            s.gap(px(space::MOBILE_TOOLBAR_GAP))
                                .px(px(space::MD))
                                .py(px(space::SM))
                        })
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .flex_none()
                                .max_w(percentage(1.0))
                                .gap(px(space::XS))
                                .child(body_state.nav_buttons(false))
                                .child(body_state.utility_buttons(false, links)),
                        )
                        .child(
                            body_state
                                .address_field(false)
                                .style_when(stacked, |s| s.flex_none().w_full())
                                .style_when(style::is_touch_layout, |s| {
                                    s.min_h(|| px(style::mobile_touch_target()))
                                }),
                        )
                },
            ))
            .child(when(
                move || available.get() == Some(false),
                move || {
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(dialog::notice(
                            "alert-circle",
                            move || tr(copy, crate::i18n::BrowserMessage::BrowserUnavailable),
                            ColorRole::Muted,
                        ))
                },
            ))
            .child(when(
                move || visited.get() && available.get() == Some(true),
                move || {
                    let host_save = host_save.clone();
                    let key = key.clone();
                    let notify = notify.clone();
                    let popup_host = popup_host.clone();
                    let close_tab = host_save.close_tab.clone();
                    let tab_id = key.1.clone();
                    let source = host_save
                        .browser_window()
                        .url(&key.0, &key.1)
                        .map_or_else(|| "about:blank".to_owned(), |url| url.as_str().to_owned());
                    web.render(
                        source,
                        covered,
                        move |_: &str| {
                            available.set(Some(false));
                        },
                        move |_: &str| {
                            if current_for_error() {
                                nav.update(|n| n.loading = false);
                                if available.get_untracked() == Some(true)
                                    && !stopped.get_untracked()
                                {
                                    notify(crate::i18n::BrowserMessage::BrowserLoadFailed);
                                }
                            }
                        },
                        move |n: &WebNavigation| {
                            if n.loading {
                                stopped.set(false);
                            }
                            nav.set(n.clone());
                        },
                        move |n: &WebNavigation| {
                            let state = host_save.browser_window();
                            if let Some(url) = BrowserUrl::parse(&n.url) {
                                if !edited.get_untracked() {
                                    address.set(url.as_str().to_owned());
                                }
                                if state.url(&key.0, &key.1).as_ref() != Some(&url) {
                                    state.set_url(key.0.clone(), key.1.clone(), url);
                                }
                            }
                            if !n.title.trim().is_empty() {
                                state.set_title(key.0.clone(), key.1.clone(), n.title.clone());
                            }
                        },
                        move || close_tab(&tab_id),
                        move |target| {
                            if popup_host.is_browser_selected() {
                                popup_host.open_browser_at(popup_leaf, target);
                            }
                        },
                    )
                },
            ))
            .into_element()
    }
}
