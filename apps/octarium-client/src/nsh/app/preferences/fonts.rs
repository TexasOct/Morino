//! Platform inventory is copied on AppKit's main thread, then published on
//! NSH's engine. No main-thread-only object crosses the await boundary.
//!
//! AppKit is the only host whose family list the client reads; the iOS shell
//! (and a test without a host) keeps NSH's system families.
use octarium_ui_settings::view::panel::SettingsPanel;

pub(super) fn inject(panel: SettingsPanel) {
    nsh_core::element::spawn(async move {
        let result = nsh_core::element::run_on_main_thread(|| {
            use objc2::MainThreadMarker;
            let marker = MainThreadMarker::new()
                .ok_or_else(|| "Font inventory requires the main thread".to_owned())?;
            Ok(objc2_app_kit::NSFontManager::sharedFontManager(marker)
                .availableFontFamilies()
                .iter()
                .map(|family| family.to_string())
                .collect::<Vec<_>>())
        })
        .await;
        panel.set_font_catalog(result.unwrap_or_else(|error| Err(error.to_string())));
    });
}
