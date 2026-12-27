//! Minimal composer layout metrics shared with the native macOS composer host
//! (`apps/morino-client/src/platform/native/composer.rs`).
//!
//! All Sessions UI recipes now live in TSX under `plugins/sessions/views/`.

pub mod typography {
    use morino_ui_kit::style::TypeRole;

    pub const COMPOSER: TypeRole = TypeRole::new(14.0, 22.0);
}

pub mod dimension {
    pub const COMPOSER_INSET_X: f32 = 14.0;
    pub const COMPOSER_INSET_BOTTOM: f32 = 11.0;
}
