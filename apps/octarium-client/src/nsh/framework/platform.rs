//! Small AppKit services the app asks its host for.
//!
//! Both desktop hosts run inside AppKit's process, so these helpers are shared
//! by the AppKit and GPUI runners while callers stay free of `objc2` imports.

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

/// AppKit's Reduce Transparency setting. A background caller fails closed, the
/// same as a settings read that has not arrived yet.
pub(crate) fn reduce_transparency() -> bool {
    if MainThreadMarker::new().is_none() {
        return true;
    }
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}
