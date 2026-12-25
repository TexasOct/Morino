//! Small AppKit services the app asks its host for.
//!
//! Both desktop hosts run inside AppKit's process, so these helpers are shared
//! by the AppKit and GPUI runners while callers stay free of `objc2` imports.

use std::sync::{Mutex, OnceLock};

use morino_ui_settings::view::panel::SettingsPanel;
use objc2::MainThreadMarker;

/// The family names AppKit exposes to the font picker.
pub(crate) fn font_families() -> Result<Vec<String>, String> {
    let marker = MainThreadMarker::new()
        .ok_or_else(|| "Font inventory requires the main thread".to_owned())?;
    Ok(objc2_app_kit::NSFontManager::sharedFontManager(marker)
        .availableFontFamilies()
        .iter()
        .map(|family| family.to_string())
        .collect())
}

type FontCache = Mutex<Option<Result<Vec<String>, String>>>;

fn font_cache() -> &'static FontCache {
    static CACHE: OnceLock<FontCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Reads the font inventory on the main thread once and shares the cached result.
pub(crate) async fn cached_font_families() -> Result<Vec<String>, String> {
    if let Ok(guard) = font_cache().lock()
        && let Some(cached) = guard.clone()
    {
        return cached;
    }
    let result = nsh_core::element::run_on_main_thread(font_families)
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
    if let Ok(mut guard) = font_cache().lock() {
        *guard = Some(result.clone());
    }
    result
}

/// Primes one Settings panel's font picker with the shared cached inventory.
pub(crate) fn prime_font_catalog(panel: SettingsPanel) {
    nsh_core::element::spawn(async move {
        let result = cached_font_families().await;
        panel.set_font_catalog(result);
    });
}

/// The user's preferred language tags, most preferred first.
pub(crate) fn preferred_languages() -> Vec<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .iter()
        .map(|language| language.to_string())
        .collect()
}

/// AppKit's Reduce Transparency setting. A background caller fails closed, the
/// same as a settings read that has not arrived yet.
pub(crate) fn reduce_transparency() -> bool {
    if MainThreadMarker::new().is_none() {
        return true;
    }
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}
