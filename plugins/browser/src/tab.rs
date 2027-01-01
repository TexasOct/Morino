//! Browser tab identity and Dock presentation.

use std::{cell::RefCell, rc::Rc};

use morino_domain::workspace::BrowserTabId;
use morino_plugin_sdk::i18n::{I18n, message::MessageRef};
use morino_ui_kit::style::{self, dimension};
use morino_ui_surface::plugin::ResourceKey;
use nsh_core::{element::ImageSrc, prelude::*};
use serde_json::Value;

/// The interface copy a browser tab renders in.
pub type TabCopy = ReadSignal<Rc<RefCell<I18n>>>;

/// The browser panel kind.
pub const KIND: &str = "browser";

fn tr(copy: TabCopy, id: impl Into<MessageRef>) -> String {
    crate::i18n::register();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, &[]))
}

pub fn title(copy: TabCopy) -> String {
    tr(copy, crate::i18n::BrowserMessage::BrowserTab)
}

pub fn globe() -> AnyElement {
    style::icon("browser")
        .size(px(dimension::FILE_TREE_ICON))
        .flex_none()
        .into_element()
}

/// Renders the first non-failed favicon candidate with a globe fallback that
/// stays visible until the image finishes loading.
///
/// Only reads `candidates` and `failed` at the outer level so updating `loaded`
/// inside `on_load` never remounts the `image` element.
pub fn favicon_or_globe(
    candidates: Signal<Vec<String>>,
    failed: Signal<Vec<String>>,
    loaded: Signal<Option<String>>,
) -> AnyElement {
    let url = candidates.with(|items| {
        failed.with(|bad| {
            items
                .iter()
                .find(|candidate| !bad.iter().any(|failed_url| failed_url == *candidate))
                .cloned()
        })
    });
    let Some(url) = url else {
        return globe();
    };
    let url_for_fallback = url.clone();
    let url_for_opacity = url.clone();
    let url_for_load = url.clone();
    let url_for_err = url.clone();
    let url_for_err2 = url.clone();
    let size = dimension::TOP_TAB_ICON;
    view()
        .relative()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .items_center()
        .justify_center()
        .child(when(
            move || loaded.get().as_deref() != Some(url_for_fallback.as_str()),
            globe,
        ))
        .child(
            image(ImageSrc::from(url))
                .absolute()
                .inset(px(0.0))
                .w(px(size))
                .h(px(size))
                .rounded(px(3.5))
                .overflow_hidden()
                .opacity(move || {
                    if loaded.get().as_deref() == Some(url_for_opacity.as_str()) {
                        1.0_f32
                    } else {
                        0.0_f32
                    }
                })
                .on_load(move |_: &nsh_core::Size<DevicePixels>| {
                    loaded.set(Some(url_for_load.clone()));
                })
                .on_error(move |_: &str| {
                    failed.update(|list| {
                        if !list.iter().any(|item| item == &url_for_err) {
                            list.push(url_for_err.clone());
                        }
                    });
                    if loaded.with_untracked(|cur| cur.as_deref() == Some(url_for_err2.as_str())) {
                        loaded.set(None);
                    }
                }),
        )
        .into_element()
}

/// The resource identity of one browser tab.
pub fn resource(id: &BrowserTabId) -> ResourceKey {
    ResourceKey::new(KIND, id.as_str())
}

/// The browser id a resource addresses, if it is one.
pub fn tab_id(resource: &ResourceKey) -> Option<BrowserTabId> {
    if resource.kind != KIND {
        return None;
    }
    serde_json::from_value(Value::String(resource.key.clone())).ok()
}
