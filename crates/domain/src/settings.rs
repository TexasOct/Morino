//! Pure preference values shared across application boundaries.
//!
//! Everything in this module is a **client setting**: the client persists the
//! choice, the renderer only applies it. Categories, so a new appearance knob has
//! exactly one home:
//!
//! | Category | Module | What the client stores |
//! | --- | --- | --- |
//! | Appearance identities | [`appearance`] | [`appearance::AppearancePreference`] and [`appearance::ThemePreset`] (visual palettes live in `morino-ui-kit`) |
//! | Fonts | [`fonts`] | Optional per-target family overrides; missing values inherit |
//! | Shortcuts | [`shortcuts`] | Command identities, default strokes per platform, contexts and hints |
//! | Locale | [`locale`] | Locale preference |
//! | Syntax resources | [`syntax`] | Language/theme selections and resource patches |
//!
//! Boundaries: no renderer type, no widget state, no command execution. A renderer
//! adapter reads these values; it must not keep a second copy or a second default.
pub mod appearance;
pub mod file_tree;
pub mod fonts;
pub mod locale;
pub mod material;
pub mod notifications;
pub mod shortcuts;
pub mod syntax;
