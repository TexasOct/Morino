//! Platform inventory is copied on AppKit's main thread, then published on
//! NSH's engine. No main-thread-only object crosses the await boundary.
//!
//! AppKit is the only host whose family list the client reads; the iOS shell
//! (and a test without a host) keeps NSH's system families.
use octarium_ui_settings::view::panel::SettingsPanel;

pub(super) fn inject(panel: SettingsPanel) {
    nsh_core::element::spawn(async move {
        let result =
            nsh_core::element::run_on_main_thread(crate::nsh::framework::platform::font_families)
                .await;
        panel.set_font_catalog(result.unwrap_or_else(|error| Err(error.to_string())));
    });
}
