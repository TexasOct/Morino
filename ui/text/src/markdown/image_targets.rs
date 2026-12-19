//! Cross-daemon Markdown image host, `data:` URI decoding, and per-scope caching.
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
};

use base64::Engine as _;
use nsh_core::prelude::*;

use crate::image::{ImageRequest, MAX_ENCODED_BYTES, native::NativeRaster};

/// Bounded per-host encoded-byte cache so streaming redraws never refetch images.
const MAX_HOST_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_HOST_RASTERS: usize = 24;
const MAX_HOST_RASTER_BYTES: usize = 32 * 1024 * 1024;

pub type ImageLoadFuture = Pin<Box<dyn Future<Output = Result<ImageRequest, String>>>>;
pub type ImageLoadSink = Rc<dyn Fn(&str, &str) -> ImageLoadFuture>;
pub type ImageScopeFn = Rc<dyn Fn() -> SharedString>;

#[derive(Clone)]
pub struct ImageSourceHost {
    pub scope: SharedString,
    scope_fn: Option<ImageScopeFn>,
    pub load: ImageLoadSink,
    cache: Rc<RefCell<ImageCache>>,
}

impl ImageSourceHost {
    pub fn new(scope: impl Into<SharedString>, load: ImageLoadSink) -> Self {
        Self {
            scope: scope.into(),
            scope_fn: None,
            load,
            cache: Rc::new(RefCell::new(ImageCache::default())),
        }
    }

    pub fn with_dynamic_scope(
        initial_scope: impl Into<SharedString>,
        scope_fn: ImageScopeFn,
        load: ImageLoadSink,
    ) -> Self {
        Self {
            scope: initial_scope.into(),
            scope_fn: Some(scope_fn),
            load,
            cache: Rc::new(RefCell::new(ImageCache::default())),
        }
    }

    fn cache_key(&self, src: &str) -> String {
        let scope = self
            .scope_fn
            .as_ref()
            .map_or_else(|| self.scope.clone(), |f| f());
        format!("{scope}\0{src}")
    }

    pub fn cached_request(&self, src: &str, alt: &str) -> Option<ImageRequest> {
        if let Some(Ok(request)) = decode_data_image_uri(src, alt) {
            return Some(request);
        }
        let cache_key = self.cache_key(src);
        let cache = self.cache.borrow();
        match cache.requests.get(&cache_key) {
            Some(RequestEntry::Ready(Ok(request))) => Some(request.clone()),
            _ => None,
        }
    }

    pub(crate) fn cached_raster(&self, src: &str) -> Option<Arc<NativeRaster>> {
        let cache_key = self.cache_key(src);
        self.cache.borrow().rasters.get(&cache_key).cloned()
    }

    pub(crate) fn cache_raster(&self, src: &str, raster: Arc<NativeRaster>) {
        let cache_key = self.cache_key(src);
        let mut cache = self.cache.borrow_mut();
        cache.insert_raster_within(cache_key, raster, MAX_HOST_RASTERS, MAX_HOST_RASTER_BYTES);
    }

    /// Resolve a non-`data:` target once per `(host, scope, src)`, deduplicating in-flight fetches.
    pub(crate) fn request_cached(
        &self,
        src: &str,
        alt: &str,
        waiter: Signal<Option<Result<ImageRequest, String>>>,
    ) {
        if let Some(result) = decode_data_image_uri(src, alt) {
            waiter.try_set(Some(result));
            return;
        }
        if is_external_image_url(src) {
            waiter.try_set(Some(Err(
                "External image URLs are not loaded automatically".to_owned(),
            )));
            return;
        }
        let key = self.cache_key(src);
        let mut cache = self.cache.borrow_mut();
        match cache.requests.get_mut(&key) {
            Some(RequestEntry::Ready(result)) => {
                let result = result.clone();
                drop(cache);
                waiter.try_set(Some(result));
                return;
            }
            Some(RequestEntry::Loading(waiters)) => {
                waiters.push(waiter);
                return;
            }
            None => {}
        }
        cache
            .requests
            .insert(key.clone(), RequestEntry::Loading(vec![waiter]));
        drop(cache);

        let cache_ref = self.cache.clone();
        let future = (self.load)(src, alt);
        spawn(async move {
            let result = future.await;
            let waiters = {
                let mut cache = cache_ref.borrow_mut();
                let waiters = match cache.requests.remove(&key) {
                    Some(RequestEntry::Loading(waiters)) => waiters,
                    _ => Vec::new(),
                };
                cache.insert_ready(key, result.clone());
                waiters
            };
            for waiter in waiters {
                waiter.try_set(Some(result.clone()));
            }
        });
    }
}

enum RequestEntry {
    Loading(Vec<Signal<Option<Result<ImageRequest, String>>>>),
    Ready(Result<ImageRequest, String>),
}

#[derive(Default)]
struct ImageCache {
    requests: HashMap<String, RequestEntry>,
    request_order: VecDeque<(String, usize)>,
    total_bytes: usize,
    rasters: HashMap<String, Arc<NativeRaster>>,
    raster_order: VecDeque<String>,
    raster_bytes: usize,
}

impl ImageCache {
    fn insert_ready(&mut self, key: String, result: Result<ImageRequest, String>) {
        let weight = result.as_ref().map_or(0, |req| req.bytes().len());
        self.total_bytes = self.total_bytes.saturating_add(weight);
        self.request_order.push_back((key.clone(), weight));
        self.requests.insert(key, RequestEntry::Ready(result));
        while self.total_bytes > MAX_HOST_CACHE_BYTES && self.request_order.len() > 1 {
            if let Some((evict, evict_weight)) = self.request_order.pop_front()
                && matches!(self.requests.get(&evict), Some(RequestEntry::Ready(_)))
            {
                self.requests.remove(&evict);
                self.total_bytes = self.total_bytes.saturating_sub(evict_weight);
            }
        }
    }

    fn insert_raster_within(
        &mut self,
        cache_key: String,
        raster: Arc<NativeRaster>,
        max_count: usize,
        max_bytes: usize,
    ) {
        let weight = raster.encoded_bytes();
        if let Some(previous) = self.rasters.insert(cache_key.clone(), raster) {
            self.raster_bytes = self.raster_bytes.saturating_sub(previous.encoded_bytes());
        } else {
            self.raster_order.push_back(cache_key);
        }
        self.raster_bytes = self.raster_bytes.saturating_add(weight);
        while (self.raster_order.len() > max_count || self.raster_bytes > max_bytes)
            && self.raster_order.len() > 1
        {
            if let Some(oldest) = self.raster_order.pop_front()
                && let Some(removed) = self.rasters.remove(&oldest)
            {
                self.raster_bytes = self.raster_bytes.saturating_sub(removed.encoded_bytes());
            }
        }
    }
}

pub fn is_external_image_url(src: &str) -> bool {
    matches!(
        octarium_ui_kit::file_links::classify_link(src.trim()),
        octarium_ui_kit::file_links::LinkTarget::External(_)
    )
}

/// Decode an inline `data:image/...;base64,...` URI with the 32 MiB byte bound.
/// Non-`data:` sources return `None` so callers fall through to daemon or URL handling.
pub fn decode_data_image_uri(src: &str, alt: &str) -> Option<Result<ImageRequest, String>> {
    let trimmed = src.trim();
    let rest = trimmed
        .strip_prefix("data:")
        .or_else(|| trimmed.strip_prefix("DATA:"))?;
    let (meta, payload) = match rest.split_once(',') {
        Some(parts) => parts,
        None => return Some(Err("Malformed data image URI".to_owned())),
    };
    let mut parts = meta.split(';');
    let mime = parts.next().unwrap_or("").trim();
    let is_base64 = parts.any(|param| param.trim().eq_ignore_ascii_case("base64"));
    if !is_base64 || !mime.to_ascii_lowercase().starts_with("image/") {
        return Some(Err("Unsupported data image URI encoding".to_owned()));
    }
    let compact: String = payload
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    if compact.len() > MAX_ENCODED_BYTES.div_ceil(3) * 4 {
        return Some(Err("Image exceeds the 32 MiB encoded byte limit".to_owned()));
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(compact.as_bytes()) {
        Ok(bytes) => bytes,
        Err(error) => return Some(Err(format!("Invalid base64 image data: {error}"))),
    };
    if bytes.len() > MAX_ENCODED_BYTES {
        return Some(Err("Image exceeds the 32 MiB encoded byte limit".to_owned()));
    }
    Some(Ok(ImageRequest::new(
        Arc::from(bytes),
        mime.to_ascii_lowercase(),
        alt,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_raster_cache_evicts_oldest_entries_beyond_byte_budget() {
        let mut cache = ImageCache::default();
        let make = |len: usize| Arc::new(NativeRaster::test_stub(len));
        cache.insert_raster_within("first".into(), make(60), 10, 100);
        cache.insert_raster_within("second".into(), make(50), 10, 100);
        assert!(!cache.rasters.contains_key("first"));
        assert!(cache.rasters.contains_key("second"));
        assert_eq!(cache.raster_bytes, 50);

        // A single raster exceeding budget still remains cached instead of thrashing.
        cache.insert_raster_within("huge".into(), make(150), 10, 100);
        assert!(!cache.rasters.contains_key("second"));
        assert!(cache.rasters.contains_key("huge"));
        assert_eq!(cache.raster_bytes, 150);
    }
}
