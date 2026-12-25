//! The Settings feature: application preference selection, its persistence
//! worker and the Settings NSH pages.
//!
//! [`SettingsState`] is the renderer-neutral selection (late hydration, explicit
//! System/inherit/reset intents). [`selection`] keeps one custody per persisted
//! category — submission, admitted revision, durable watermark, Flush receipt —
//! so a category's write never clears another's. [`preferences`] is the worker
//! over the one `ClientPreferenceCoordinator` writer: the client injects how the
//! store is opened and this crate never connects to a daemon itself.
//! [`view::panel::SettingsPanel`] is the mount entry and the read-only live
//! projection (theme preset, locale, fonts, syntax themes) the client fans out.
pub mod hybrid;
pub mod preferences;
pub mod selection;
mod state;
pub(crate) mod style;
pub mod surface;
pub mod view;

pub use hybrid::rust_plugin;
pub use state::{PreferenceChange, SettingsIntent, SettingsPreferences, SettingsState};
