//! Native views only receive a freshly encoded, admitted, oriented static PNG.
use std::{io::Write, sync::Arc, time::Duration};

use base64::Engine as _;
use image::ImageEncoder as _;
use nsh_base::{
    button,
    text_view::{Image as DocumentImage, ImageLength},
    theme,
};
use nsh_core::prelude::*;
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, dimension, shape, space, surface, typography,
};

use super::{Decoded, DecoderPermit, ImageRequest, Resolution, decode_admitted, metadata};

pub(super) mod viewer;
#[cfg(test)]
use viewer::ImageOverlayHost;
use viewer::mount_viewer;

pub(crate) struct NativeRaster {
    uri: SharedString,
    width: u32,
    height: u32,
    metadata: String,
    // Keep the resident-pixel lease until this mounted image is removed, even
    // though our RGBA allocation is gone once PNG encoding finishes.
    _reservation: super::Reservation,
}

impl NativeRaster {
    pub(crate) fn encoded_bytes(&self) -> usize {
        self.uri.len()
    }

    #[cfg(test)]
    pub(crate) fn test_stub(encoded_len: usize) -> Self {
        Self {
            uri: "a".repeat(encoded_len).into(),
            width: 1,
            height: 1,
            metadata: String::new(),
            _reservation: super::test_empty_reservation(),
        }
    }
}

// Fail explicitly rather than allowing PNG or base64 transport to grow without
// bound. This is separate from the original 32 MiB source-admission limit.
const MAX_NATIVE_PNG_BYTES: usize = 80 * 1024 * 1024;
struct BoundedPng(Vec<u8>);
impl Write for BoundedPng {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_NATIVE_PNG_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other(
                "Native image PNG exceeds transport limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn encode(decoded: Decoded) -> Result<NativeRaster, String> {
    let mut png = BoundedPng(Vec::new());
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &decoded.pixels,
            decoded.width,
            decoded.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| error.to_string())?;
    let mut uri = String::from("data:image/png;base64,");
    base64::engine::general_purpose::STANDARD.encode_string(&png.0, &mut uri);
    Ok(NativeRaster {
        uri: uri.into(),
        width: decoded.width,
        height: decoded.height,
        metadata: metadata(decoded.width, decoded.height, decoded.bytes, decoded.format),
        _reservation: decoded.reservation,
    })
}

/// Caller-localized labels for image triggers and the shared viewer. Keeping these
/// at the boundary avoids coupling this rendering primitive to an app catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageLabels {
    pub open: String,
    pub preview: String,
    pub copy: String,
    pub close: String,
    pub loading: String,
    pub unavailable: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub fit: String,
    pub actual_size: String,
    pub controls_hint: String,
}

impl Default for ImageLabels {
    fn default() -> Self {
        Self {
            open: "Open image".into(),
            preview: "Image preview".into(),
            copy: "Copy image".into(),
            close: "Close image".into(),
            loading: "Loading image…".into(),
            unavailable: "Image unavailable".into(),
            zoom_in: "Zoom in".into(),
            zoom_out: "Zoom out".into(),
            fit: "Fit".into(),
            actual_size: "Actual size (100%)".into(),
            controls_hint:
                "Scroll to zoom · Drag to pan · + / − zoom · 0 fit · 1 actual size · Esc close"
                    .into(),
        }
    }
}

#[derive(Clone, PartialEq)]
enum NativeStatus {
    Loading,
    Ready,
    Failed(String),
}

/// Build once inside a mounted NSH owner. `key` must be the stable attachment/
/// message identity; mount a new owner when replacing the immutable request.
/// The thumbnail button opens a native modal containing the full static image.
/// Neither source MIME nor source bytes are passed to native `image` directly.
pub fn mount(key: impl Into<String>, request: ImageRequest) -> AnyElement {
    mount_with_labels(key, request, ImageLabels::default)
}

/// The expanded thumbnail presentation with caller-localized viewer controls.
pub fn mount_with_labels(
    key: impl Into<String>,
    request: ImageRequest,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    let labels = labels.into_reactive();
    let labels = computed(move || labels.get());
    let key = key.into();
    let open = signal(false);
    let trigger = element_ref();
    let viewer_request = request.clone();
    let viewer_key = format!("{key}-viewer");
    let label = request.label().to_owned();
    view()
        .key(key)
        .gap_2()
        .child(text(label).text_color(move || theme().foreground))
        .child(
            action()
                .element_ref(&trigger)
                .on_press(move || open.set(true))
                .child(raster(request, Resolution::Thumbnail, labels))
                .child(text(move || labels.get().open).text_color(move || theme().primary)),
        )
        .child(when(
            move || open.get(),
            move || {
                let close = move || {
                    open.set(false);
                    trigger.focus();
                };
                mount_viewer(viewer_key.clone(), viewer_request.clone(), labels, close)
            },
        ))
        .into_element()
}

/// A fixed square trigger using the same admitted thumbnail/full-image pipeline
/// as `mount`. Each occurrence needs its own owner/key.
pub fn mount_compact(
    key: impl Into<String>,
    request: ImageRequest,
    edge: f32,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    mount_thumbnail(key, request, edge, None, labels)
}

/// Fit the entire thumbnail inside a bounded, aspect-aware transcript tile.
pub fn mount_transcript_thumbnail(
    key: impl Into<String>,
    request: ImageRequest,
    edge: f32,
    available: ReadSignal<Option<f32>>,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    mount_thumbnail(key, request, edge, Some(available), labels)
}

fn mount_thumbnail(
    key: impl Into<String>,
    request: ImageRequest,
    edge: f32,
    available: Option<ReadSignal<Option<f32>>>,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    assert!(edge.is_finite() && edge > 0.0);
    let labels = labels.into_reactive();
    let labels = computed(move || labels.get());
    let key = key.into();
    let open = signal(false);
    let trigger = element_ref();
    let name = request.label().to_owned();
    let viewer_request = request.clone();
    let transcript = available.is_some();
    let (preview, diagnostic, size) = compact_thumbnail(request, edge, available, labels);
    let display_name = computed(move || {
        if name.is_empty() {
            labels.get().preview
        } else {
            name.clone()
        }
    });
    view()
        .key(key.clone())
        .w(move || px(size.get().0))
        .h(move || px(size.get().1))
        .flex_shrink(0.0)
        .child(
            action()
                .key(format!("{key}-trigger"))
                .element_ref(&trigger)
                .on_press(move || open.set(true))
                .w_full()
                .h_full()
                .p_0()
                .min_w(px(0.0))
                .style_when(
                    move || transcript,
                    |s| {
                        s.rounded(px(shape::MEDIA))
                            .border_color(style::neutral(surface::MEDIA_EDGE))
                    },
                )
                .accessibility_label(move || {
                    Some(
                        format!(
                            "{} · {} · {}",
                            labels.get().open,
                            display_name.get(),
                            diagnostic()
                        )
                        .into(),
                    )
                })
                .child(preview),
        )
        .child(when(
            move || open.get(),
            move || {
                let close = move || {
                    open.set(false);
                    trigger.focus();
                };
                mount_viewer(
                    format!("{key}-viewer"),
                    viewer_request.clone(),
                    labels,
                    close,
                )
            },
        ))
        .into_element()
}

/// Passive thumbnail for a caller that already owns the surrounding button.
pub fn compact_preview(request: ImageRequest, edge: f32, labels: Memo<ImageLabels>) -> AnyElement {
    compact_thumbnail(request, edge, None, labels).0
}

/// Full-pane responsive image view for an opened file tab. Clicking opens `mount_viewer`.
pub fn mount_tab_image(
    key: impl Into<String>,
    request: ImageRequest,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    let key = key.into();
    let labels = computed({
        let labels = labels.into_reactive();
        move || labels.get()
    });
    let open = signal(false);
    let trigger = element_ref();
    let viewer_request = request.clone();
    let viewer_key = format!("{key}-viewer");
    let state = load(request.clone(), Resolution::Full);
    let status = signal(NativeStatus::Loading);
    let fallback = format!(
        "{} · {} · {} bytes",
        request.label(),
        request.mime(),
        request.bytes().len()
    );
    let label_name: Arc<str> = Arc::from(request.label());
    let accessibility_label_name = Arc::clone(&label_name);
    let body_label_name = Arc::clone(&label_name);
    view()
        .key(key.clone())
        .flex_col()
        .flex_1()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .p(px(space::LG))
        .gap(px(space::SM))
        .items_center()
        .justify_center()
        .child(
            button()
                .key(format!("{key}-canvas"))
                .element_ref(&trigger)
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .p(px(space::SM))
                .rounded(px(shape::MEDIA))
                .border(px(dimension::BORDER))
                .border_color(style::neutral(surface::MEDIA_EDGE))
                .bg(style::color(ColorRole::Inset))
                .accessibility_label(move || {
                    Some(
                        format!(
                            "{} · {}",
                            labels.get().open,
                            if accessibility_label_name.is_empty() {
                                labels.get().preview
                            } else {
                                accessibility_label_name.to_string()
                            }
                        )
                        .into(),
                    )
                })
                .on_press(move || open.set(true))
                .child(dynamic(move || {
                    let body_label_name = Arc::clone(&body_label_name);
                    state.with(|result| match result {
                        None => {
                            document_placeholder(&body_label_name, &labels.get().loading, false)
                        }
                        Some(Err(error)) => document_placeholder(&body_label_name, error, true),
                        Some(Ok(raster)) => {
                            let lease = raster.clone();
                            let error_label_name = Arc::clone(&body_label_name);
                            view()
                                .w_full()
                                .h_full()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .items_center()
                                .justify_center()
                                .overflow_hidden()
                                .child(
                                    image(raster.uri.clone())
                                        .w_full()
                                        .h_full()
                                        .object_fit(ResizeMode::Contain)
                                        .on_load(
                                            move |_: &nsh_core::Size<
                                                nsh_core::geometry::DevicePixels,
                                            >| {
                                                let _ = &lease;
                                                status.set(NativeStatus::Ready);
                                            },
                                        )
                                        .on_error(move |error: &str| {
                                            status.set(NativeStatus::Failed(error.to_owned()))
                                        }),
                                )
                                .child(when(
                                    move || matches!(status.get(), NativeStatus::Failed(_)),
                                    move || {
                                        let detail = match status.get() {
                                            NativeStatus::Failed(error) => error,
                                            _ => labels.get().unavailable,
                                        };
                                        document_placeholder(&error_label_name, &detail, true)
                                    },
                                ))
                                .into_element()
                        }
                    })
                })),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(space::SM))
                .child(
                    text(move || {
                        state.with(|result| match result {
                            Some(Ok(raster)) => raster.metadata.clone(),
                            _ => fallback.clone(),
                        })
                    })
                    .modern_type(typography::FILE_FOOTER)
                    .text_color(style::color(ColorRole::Quiet)),
                )
                .child(
                    text(move || labels.get().open)
                        .modern_type(typography::FILE_FOOTER)
                        .text_color(style::color(ColorRole::Accent)),
                ),
        )
        .child(when(
            move || open.get(),
            move || {
                let close = move || {
                    open.set(false);
                    trigger.focus();
                };
                mount_viewer(viewer_key.clone(), viewer_request.clone(), labels, close)
            },
        ))
        .into_element()
}

const MAX_DOCUMENT_IMAGE_HEIGHT: f32 = 360.0;

/// Non-interactive Markdown document image preview backed by `ImageSourceHost`.
/// `TextView` owns outer press routing (`on_link_press` / `on_image_press`).
pub fn mount_document_image(
    key: impl Into<String>,
    image_node: &DocumentImage,
    host: Option<&crate::markdown::ImageSourceHost>,
    labels: impl IntoReactive<ImageLabels>,
) -> AnyElement {
    let key = key.into();
    let labels = labels.into_reactive();
    let labels = computed(move || labels.get());
    let src = image_node.src.clone();
    let alt = image_node.alt.clone();
    let title = image_node.title.clone();
    let requested_width = image_node.width;
    let requested_height = image_node.height;

    if let Some(raster) = host.and_then(|host| host.cached_raster(&src)) {
        return render_document_raster(
            key,
            &raster,
            &alt,
            title.as_deref(),
            requested_width,
            requested_height,
            labels,
        );
    }

    let request_state = signal_with(None::<Result<ImageRequest, String>>, SignalEquals::Never);
    if let Some(host) = host {
        host.request_cached(&src, &alt, request_state);
    } else if let Some(result) = crate::markdown::decode_data_image_uri(&src, &alt) {
        request_state.set(Some(result));
    } else {
        request_state.set(Some(Err("Image source host is unavailable".to_owned())));
    }

    let raster_state = signal_with(
        None::<Result<Arc<NativeRaster>, String>>,
        SignalEquals::Never,
    );
    let decoding_started = std::cell::Cell::new(false);
    let cache_host = host.cloned();
    let cache_src = src.clone();
    effect(move || {
        if decoding_started.get() {
            return;
        }
        let Some(result) = request_state.get() else {
            return;
        };
        decoding_started.set(true);
        match result {
            Err(error) => {
                raster_state.try_set(Some(Err(error)));
            }
            Ok(request) => {
                let cache_host = cache_host.clone();
                let cache_src = cache_src.clone();
                spawn(async move {
                    let result = decode_raster(request, Resolution::Thumbnail).await;
                    if let Ok(raster) = &result
                        && let Some(host) = &cache_host
                    {
                        host.cache_raster(&cache_src, raster.clone());
                    }
                    raster_state.try_set(Some(result));
                });
            }
        }
    });

    let alt_for_view = alt.clone();
    let src_for_view = src.clone();
    view()
        .key(key.clone())
        .max_w(nsh_core::geometry::relative(1.0))
        .child(dynamic(move || {
            raster_state.with(|result| match result {
                None => document_placeholder(&alt_for_view, &labels.get().loading, false),
                Some(Err(error)) => {
                    // A failed load must not look like an unfinished one: the
                    // placeholder keeps the alt text but states the failure, and
                    // leaves the raw reason in the accessibility hint.
                    let unavailable = labels.get().unavailable;
                    let label = if !alt_for_view.trim().is_empty() {
                        format!("{} · {unavailable}", alt_for_view.trim())
                    } else if let Some(name) = std::path::Path::new(&src_for_view)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.is_empty())
                    {
                        format!("[{name}] · {unavailable}")
                    } else {
                        unavailable
                    };
                    document_placeholder(&label, error, true)
                }
                Some(Ok(raster)) => render_document_raster(
                    format!("{key}-ready"),
                    raster,
                    &alt_for_view,
                    title.as_deref(),
                    requested_width,
                    requested_height,
                    labels,
                ),
            })
        }))
        .into_element()
}

fn document_placeholder(label: &str, detail: &str, failed: bool) -> AnyElement {
    let display = if label.trim().is_empty() {
        detail.to_owned()
    } else {
        label.to_owned()
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .px(px(space::SM))
        .py(px(space::XS))
        .rounded(px(shape::MEDIA))
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .bg(style::color(ColorRole::Inset))
        .hint(detail.to_owned())
        .child(
            style::icon(if failed { "alert-circle" } else { "image" })
                .w(px(space::MD))
                .h(px(space::MD))
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(
            text(display)
                .modern_type(typography::SECONDARY)
                .text_color(style::color(ColorRole::Muted))
                .number_of_lines(2u32),
        )
        .into_element()
}

fn document_image_dimensions(
    requested_width: Option<ImageLength>,
    requested_height: Option<ImageLength>,
    raster_w: u32,
    raster_h: u32,
) -> (Option<nsh_core::geometry::Length>, f32) {
    let nw = raster_w.max(1) as f32;
    let nh = raster_h.max(1) as f32;
    let ratio = nw / nh;
    match (requested_width, requested_height) {
        (Some(ImageLength::Fraction(frac)), _) => (
            Some(nsh_core::geometry::relative(frac.0.clamp(0.05, 1.0)).into()),
            ratio,
        ),
        (Some(ImageLength::Points(w)), Some(ImageLength::Points(h))) => {
            let w = w.0.max(1.0);
            let h = h.0.max(1.0);
            (Some(px(w).into()), w / h)
        }
        (Some(ImageLength::Points(w)), _) => (Some(px(w.0.max(1.0)).into()), ratio),
        (None, Some(ImageLength::Points(h))) => {
            let h = h.0.max(1.0);
            (Some(px(h * ratio).into()), ratio)
        }
        (None, Some(ImageLength::Fraction(_))) | (None, None) => {
            let scale = (MAX_DOCUMENT_IMAGE_HEIGHT / nh).min(1.0);
            (Some(px(nw * scale).into()), ratio)
        }
    }
}

fn render_document_raster(
    key: String,
    raster: &Arc<NativeRaster>,
    alt: &str,
    title: Option<&str>,
    requested_width: Option<ImageLength>,
    requested_height: Option<ImageLength>,
    labels: Memo<ImageLabels>,
) -> AnyElement {
    let lease = raster.clone();
    let status = signal(NativeStatus::Loading);
    let (width, ratio) = document_image_dimensions(
        requested_width,
        requested_height,
        raster.width,
        raster.height,
    );
    let el = image(raster.uri.clone())
        .w(nsh_core::geometry::relative(1.0))
        .aspect_ratio(ratio)
        .object_fit(ResizeMode::Contain)
        .label(SharedString::from(alt.to_owned()))
        .when_some(title.map(str::to_owned), |el, title| el.hint(title))
        .on_load(
            move |_: &nsh_core::Size<nsh_core::geometry::DevicePixels>| {
                let _ = &lease;
                status.set(NativeStatus::Ready);
            },
        )
        .on_error(move |error: &str| status.set(NativeStatus::Failed(error.to_owned())));
    let alt_owned = alt.to_owned();
    view()
        .key(key)
        .when_some(width, |v, width| v.w(width))
        .max_w(nsh_core::geometry::relative(1.0))
        .rounded(px(shape::MEDIA))
        .border(px(dimension::BORDER))
        .border_color(style::neutral(surface::MEDIA_EDGE))
        .overflow_hidden()
        .child(el)
        .child(when(
            move || matches!(status.get(), NativeStatus::Failed(_)),
            move || {
                let detail = match status.get() {
                    NativeStatus::Failed(error) => error,
                    _ => labels.get().unavailable,
                };
                document_placeholder(&alt_owned, &detail, true)
            },
        ))
        .into_element()
}

fn compact_thumbnail(
    request: ImageRequest,
    edge: f32,
    available: Option<ReadSignal<Option<f32>>>,
    labels: Memo<ImageLabels>,
) -> (
    AnyElement,
    impl Fn() -> String + Copy + 'static,
    Memo<(f32, f32)>,
) {
    let thumb = load(request, Resolution::Thumbnail);
    let transcript = available.is_some();
    let size = computed(move || {
        let Some(available) = available else {
            return (edge, edge);
        };
        let width = available.get().unwrap_or(edge * 2.0).clamp(0.0, edge * 2.0);
        thumb.with(|result| match result {
            Some(Ok(raster)) => transcript_tile_size(edge, width, raster.width, raster.height),
            _ => (width.min(edge), edge),
        })
    });
    let native_status = signal(NativeStatus::Loading);
    let diagnostic = move || {
        thumb.with(|result| match result {
            None => labels.get().loading,
            Some(Err(error)) => format!("{}: {error}", labels.get().unavailable),
            Some(Ok(_)) => match native_status.get() {
                NativeStatus::Loading => labels.get().loading,
                NativeStatus::Ready => String::new(),
                NativeStatus::Failed(error) => format!("{}: {error}", labels.get().unavailable),
            },
        })
    };
    let preview = view()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .relative()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(move || {
            if transcript {
                px(shape::MEDIA)
            } else {
                theme().radius
            }
        })
        .child(dynamic(move || {
            thumb.with(|result| match result {
                Some(Ok(raster)) => native_image(raster, size, native_status, transcript),
                _ => text(diagnostic())
                    .text_sm()
                    .number_of_lines(3u32)
                    .into_element(),
            })
        }))
        .child(
            text(diagnostic)
                .absolute()
                .w_full()
                .text_sm()
                .number_of_lines(3u32)
                .text_color(move || theme().destructive)
                .style_when(
                    move || {
                        thumb.with(|result| !matches!(result, Some(Ok(_))))
                            || matches!(native_status.get(), NativeStatus::Ready)
                    },
                    |s| s.hidden(),
                ),
        )
        .into_element();
    (preview, diagnostic, size)
}

fn transcript_tile_size(edge: f32, width: f32, raster_w: u32, raster_h: u32) -> (f32, f32) {
    // Keep a generous button target even for panoramas and skinny portraits.
    let target = edge * 0.625;
    let fit = (width / raster_w as f32).min(edge / raster_h as f32);
    (
        (raster_w as f32 * fit).max(target).min(width),
        (raster_h as f32 * fit).max(target),
    )
}

// Local image controls have one presentation owner, with semantic NSH button
// behavior and theme-derived pointer, keyboard-focus and pressed feedback.
fn action() -> nsh_base::ButtonElement {
    octarium_ui_kit::button::button(
        octarium_ui_kit::button::ButtonTone::Secondary,
        octarium_ui_kit::button::ButtonSize::Default,
    )
}

#[cfg(test)]
mod tests;

async fn decode_raster(
    request: ImageRequest,
    resolution: Resolution,
) -> Result<Arc<NativeRaster>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let permit = loop {
            if let Some(permit) = DecoderPermit::acquire() {
                break permit;
            }
            timer(Duration::from_millis(50)).await;
        };
        blocking(move || {
            // Hold the global permit through PNG transport preparation,
            // not only until the codec has returned its RGBA allocation.
            let result = decode_admitted(request.bytes(), resolution, &permit).and_then(encode);
            drop(permit);
            result
        })
        .await
        .map_err(|error| format!("Image worker failed: {error}"))
        .and_then(|result| result)
        .map(Arc::new)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (request, resolution);
        Err("Image decoding requires a native background executor".into())
    }
}

fn load(
    request: ImageRequest,
    resolution: Resolution,
) -> Signal<Option<Result<Arc<NativeRaster>, String>>> {
    let state = signal_with(
        None::<Result<Arc<NativeRaster>, String>>,
        SignalEquals::Never,
    );
    // The effect and its task belong to this branch's owner. Closing the modal
    // or unmounting the row cancels a pending 50 ms permit wait and drops source.
    effect(move || {
        let request = request.clone();
        spawn(async move {
            state.try_set(Some(decode_raster(request, resolution).await));
        });
    });
    state
}

fn native_image(
    raster: &Arc<NativeRaster>,
    size: Memo<(f32, f32)>,
    status: Signal<NativeStatus>,
    cover: bool,
) -> AnyElement {
    // The listener owns a separate Arc lease, even if the reactive state retires.
    let lease = raster.clone();
    let (w, h) = (raster.width as f32, raster.height as f32);
    let scale = move || {
        let (width, height) = size.get();
        ((width - 2.0).max(0.0) / w)
            .min((height - 2.0).max(0.0) / h)
            .min(1.)
    };
    image(raster.uri.clone())
        .w(move || {
            px(if cover {
                (size.get().0 - 2.0 * dimension::BORDER).max(0.0)
            } else {
                w * scale()
            })
        })
        .h(move || {
            px(if cover {
                (size.get().1 - 2.0 * dimension::BORDER).max(0.0)
            } else {
                h * scale()
            })
        })
        .object_fit(if cover {
            ResizeMode::Cover
        } else {
            ResizeMode::Contain
        })
        .on_load(
            move |_: &nsh_core::Size<nsh_core::geometry::DevicePixels>| {
                let _ = &lease;
                status.set(NativeStatus::Ready);
            },
        )
        .on_error(move |error: &str| status.set(NativeStatus::Failed(error.to_owned())))
        .into_element()
}

fn raster(request: ImageRequest, resolution: Resolution, labels: Memo<ImageLabels>) -> AnyElement {
    let status = signal(NativeStatus::Loading);
    let fallback = format!(
        "{} · {} · {} encoded bytes",
        request.label(),
        request.mime(),
        request.bytes().len()
    );
    let state = load(request, resolution);
    view()
        .gap_2()
        .child(dynamic(move || {
            state.with(|result| match result {
                None => text(move || labels.get().loading).into_element(),
                Some(Err(error)) => text(format!("{}: {error}", labels.get().unavailable))
                    .text_color(move || theme().destructive)
                    .into_element(),
                Some(Ok(raster)) => {
                    let edge = if matches!(resolution, Resolution::Thumbnail) {
                        512.
                    } else {
                        1024.
                    };
                    native_image(
                        raster,
                        computed(move || (edge + 2., edge + 2.)),
                        status,
                        false,
                    )
                }
            })
        }))
        .child(text(move || {
            state.with(|result| match result {
                Some(Err(_)) => String::new(),
                _ => match status.get() {
                    NativeStatus::Loading => labels.get().loading,
                    NativeStatus::Ready => String::new(),
                    NativeStatus::Failed(error) => format!("{}: {error}", labels.get().unavailable),
                },
            })
        }))
        .child(
            text(move || {
                state.with(|result| match result {
                    Some(Ok(raster)) => raster.metadata.clone(),
                    _ => fallback.clone(),
                })
            })
            .text_sm()
            .text_color(move || theme().muted_foreground),
        )
        .into_element()
}
