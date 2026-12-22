//! A client-owned browser tab. Only its logical ID and last loaded address are saved.

use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    element::{Composition, WebNavigation},
    prelude::*,
};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, button, icon_button},
    design::FeedbackLevel,
    dialog,
    input::text_field,
    occlusion::Occlusion,
    style::{self, ColorRole, ModernStyled, dimension, space},
};

use crate::{tab::TabCopy, window::BrowserApi};

use super::{BrowserFeedback, links, tr};

const ADDRESS_PREFERRED_WIDTH: f32 = 176.0;
const INLINE_HEADER_BREAKPOINT: f32 = 480.0;
const HEADER_RESERVE_BASE: f32 = 300.0;
const HEADER_LINKS_RESERVE: f32 = 26.0;
const HEADER_DEVTOOLS_RESERVE: f32 = 26.0;
const HEADER_URL_DEFAULT: f32 = 260.0;
const HEADER_URL_MIN: f32 = 140.0;
const HEADER_URL_MAX: f32 = 620.0;

fn tool_button(icon: &str) -> nsh_base::ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Compact)
        .size(px(ButtonSize::Compact.height()))
        .p(px(0.0))
        .style_when(style::is_touch_layout, |s| {
            s.size(|| px(style::mobile_touch_target()))
        })
        .child(tool_icon(icon))
}

fn header_tool_button(icon: &str) -> nsh_base::ButtonElement {
    icon_button(ButtonTone::Ghost, ButtonSize::Compact, icon).h(px(dimension::GIT_FIELD_HEIGHT))
}

fn tool_icon(icon: &str) -> impl IntoElement {
    style::adaptive_icon(icon, dimension::COMPACT_ICON, dimension::MOBILE_ICON_MD)
        .accessibility_elements_hidden(true)
}

/// Shared reactive state connecting a browser pane's header chrome and webview body.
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
    surface: Rc<RefCell<Option<super::surface::Surface>>>,
    initial_source: Rc<String>,
}

impl BrowserChrome {
    pub(crate) fn new(
        host: BrowserApi,
        id: BrowserTabId,
        copy: TabCopy,
        interactive: Memo<bool>,
        feedback: Rc<dyn Fn(UiText, FeedbackLevel)>,
    ) -> Self {
        let initial = host
            .selected_workspace()
            .map(|workspace| {
                let key = (workspace, id.clone());
                host.browser_window().urls.with_untracked(|urls| {
                    urls.get(&key)
                        .map(|url| url.as_str().to_owned())
                        .unwrap_or_default()
                })
            })
            .unwrap_or_default();
        let initial_source = if initial.is_empty() {
            "about:blank".into()
        } else {
            initial.clone()
        };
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
            available: signal(None::<bool>),
            stopped: signal(false),
            pane_width: signal(0.0),
            has_dev_tools: signal(false),
            surface: Rc::default(),
            initial_source: Rc::new(initial_source),
        }
    }

    fn inline_header(&self) -> bool {
        if style::is_touch_layout() {
            return false;
        }
        let width = self.pane_width.get();
        width == 0.0 || width >= INLINE_HEADER_BREAKPOINT
    }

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

    fn notify(&self, id: MessageId) {
        (self.feedback)(UiText::message(id), FeedbackLevel::Error);
    }

    fn with_surface(&self, f: impl FnOnce(super::surface::Surface)) {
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
            .h(px(dimension::GIT_FIELD_HEIGHT))
            .min_h(px(dimension::GIT_FIELD_HEIGHT))
            .style_when(
                move || !in_header && style::is_touch_layout(),
                |s| {
                    s.h(|| px(style::mobile_touch_target()))
                        .min_h(|| px(style::mobile_touch_target()))
                        .modern_type(style::typography::MOBILE_UI)
                },
            )
            .rounded(px(style::shape::PICKER_SEARCH))
            .bg(style::wash_surface())
            .border_color(style::line_border())
            .hover(|s| s.border_color(style::focus_border()))
            .focus(|s| s.border_color(style::color(ColorRole::Accent)))
            .label(move || tr(copy, MessageId::BrowserAddress))
            .placeholder(move || tr(copy, MessageId::BrowserAddress))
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
                    submit_state.notify(MessageId::BrowserInvalidAddress);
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

    fn reload_button(&self, in_header: bool) -> nsh_base::ButtonElement {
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
            dimension::GIT_FIELD_HEIGHT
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
                    .accessibility_label(tr(copy, MessageId::BrowserBack))
                    .disabled(move || blocked_back() || !nav.with(|n| n.can_go_back))
                    .on_press(move || back_web.with_surface(|web| web.go_back())),
            )
            .child(
                make_button("arrow-right")
                    .accessibility_label(tr(copy, MessageId::BrowserForward))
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
                        .accessibility_label("Chromium DevTools")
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
                        .accessibility_label(tr(copy, MessageId::BrowserLinks))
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

    /// Trailing pane-header actions: DevTools (when Chromium) and workspace links.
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
        let urls = self.host.browser_window().urls;
        let titles = self.host.browser_window().titles;
        let remote_loads = self.host.browser_window().remote_loads;
        let web = super::surface::Surface::new();
        *self.surface.borrow_mut() = Some(web);
        self.has_dev_tools.set(web.has_dev_tools());
        let available = self.available;
        spawn(async move {
            available.try_set(Some(web.available().await));
        });
        let suppress_echo_url: Rc<RefCell<Option<BrowserUrl>>> = Rc::new(RefCell::new(None));
        {
            let remote_key = key.clone();
            let last_remote_seq = std::cell::Cell::new(
                remote_loads
                    .with_untracked(|loads| loads.get(&remote_key).map_or(0, |(seq, _)| *seq)),
            );
            let remote_address = self.address;
            let remote_edited = self.edited;
            let remote_suppress = suppress_echo_url.clone();
            effect(move || {
                let Some((seq, url)) = remote_loads.with(|loads| loads.get(&remote_key).cloned())
                else {
                    return;
                };
                if seq <= last_remote_seq.get() {
                    return;
                }
                last_remote_seq.set(seq);
                if !remote_edited.get_untracked() {
                    remote_address.set(url.as_str().to_owned());
                }
                *remote_suppress.borrow_mut() = Some(url.clone());
                web.load(&url);
            });
        }
        let occlusion = use_context::<Occlusion>();
        let interactive = self.interactive;
        let covered = move || !interactive.get() || occlusion.is_some_and(Occlusion::modal);
        let feedback = stored(use_context::<BrowserFeedback>());
        let fallback_feedback = self.feedback.clone();
        let notify = move |id| {
            let sent = feedback.with(|feedback| {
                if let Some(feedback) = feedback {
                    (feedback.0)(UiText::message(id), FeedbackLevel::Error);
                    true
                } else {
                    false
                }
            });
            if !sent {
                fallback_feedback(UiText::message(id), FeedbackLevel::Error);
            }
        };
        let host_current = self.host.clone();
        let current = move || host_current.is_browser_selected();
        let current_for_event = current.clone();
        let current_for_error = current.clone();
        let current_for_unavailable = current.clone();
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
        let source = (*self.initial_source).clone();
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
                        .border_b(px(dimension::BORDER))
                        .border_color(style::line_border())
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
                    let host_save = host_save.clone();
                    let key = key.clone();
                    let notify = notify.clone();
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
                                if available.get_untracked() == Some(true)
                                    && !stopped.get_untracked()
                                {
                                    notify(MessageId::BrowserLoadFailed);
                                }
                            }
                        },
                        {
                            let current = current_for_event.clone();
                            let nav_host = host_save.clone();
                            let nav_key = key.clone();
                            let nav_suppress = suppress_echo_url.clone();
                            move |n: &WebNavigation| {
                                if current() {
                                    if n.loading {
                                        stopped.set(false);
                                    }
                                    nav.set(n.clone());
                                    let parsed_url = BrowserUrl::parse(&n.url);
                                    let page_title = (!n.title.trim().is_empty())
                                        .then(|| n.title.trim().to_owned());
                                    let mut url_changed = false;
                                    let mut title_changed = false;
                                    if let Some(url) = &parsed_url
                                        && nav_host.should_save_url(&nav_key.1)
                                        && urls.with_untracked(|map| map.get(&nav_key) != Some(url))
                                    {
                                        urls.update(|map| {
                                            map.insert(nav_key.clone(), url.clone());
                                        });
                                        url_changed = true;
                                    }
                                    if let Some(title) = &page_title
                                        && titles
                                            .with_untracked(|map| map.get(&nav_key) != Some(title))
                                    {
                                        titles.update(|map| {
                                            map.insert(nav_key.clone(), title.clone());
                                        });
                                        title_changed = true;
                                    }
                                    let suppressed = parsed_url
                                        .as_ref()
                                        .zip(nav_suppress.borrow().as_ref())
                                        .is_some_and(|(actual, expected)| actual == expected);
                                    if suppressed && !n.loading {
                                        *nav_suppress.borrow_mut() = None;
                                    }
                                    if (url_changed || title_changed) && !suppressed {
                                        nav_host.browser_window().notify_local_nav(
                                            nav_key.0.clone(),
                                            nav_key.1.clone(),
                                            parsed_url,
                                            page_title,
                                        );
                                    }
                                }
                            }
                        },
                        {
                            let load_suppress = suppress_echo_url.clone();
                            move |n: &WebNavigation| {
                                if !current_for_event() {
                                    return;
                                }
                                let parsed_url = BrowserUrl::parse(&n.url);
                                let page_title =
                                    (!n.title.trim().is_empty()).then(|| n.title.trim().to_owned());
                                let mut url_changed = false;
                                let mut title_changed = false;
                                if let Some(url) = &parsed_url {
                                    if !edited.get_untracked() {
                                        address.set(url.as_str().to_owned());
                                    }
                                    if host_save.should_save_url(&key.1)
                                        && urls.with_untracked(|urls| urls.get(&key) != Some(url))
                                    {
                                        urls.update(|urls| {
                                            urls.insert(key.clone(), url.clone());
                                        });
                                        url_changed = true;
                                    }
                                }
                                if let Some(title) = &page_title
                                    && titles.with_untracked(|map| map.get(&key) != Some(title))
                                {
                                    titles.update(|map| {
                                        map.insert(key.clone(), title.clone());
                                    });
                                    title_changed = true;
                                }
                                let suppressed = parsed_url
                                    .as_ref()
                                    .zip(load_suppress.borrow().as_ref())
                                    .is_some_and(|(actual, expected)| actual == expected);
                                if suppressed {
                                    *load_suppress.borrow_mut() = None;
                                }
                                if (url_changed || title_changed) && !suppressed {
                                    host_save.browser_window().notify_local_nav(
                                        key.0.clone(),
                                        key.1.clone(),
                                        parsed_url,
                                        page_title,
                                    );
                                }
                            }
                        },
                    )
                },
            ))
            .into_element()
    }
}

pub fn mount(
    host: BrowserApi,
    id: BrowserTabId,
    copy: TabCopy,
    interactive: Memo<bool>,
) -> AnyElement {
    let feedback = use_context::<BrowserFeedback>();
    let cb: Rc<dyn Fn(UiText, FeedbackLevel)> = match feedback {
        Some(feedback) => Rc::new(move |message, level| (feedback.0)(message, level)),
        None => Rc::new(|_, _| {}),
    };
    BrowserChrome::new(host, id, copy, interactive, cb).mount_body()
}
