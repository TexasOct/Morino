//! Files-specific layout metrics.
//!
//! Shared semantic colors, base scales, and generic file-tree primitives live
//! in [`octarium_ui_kit`]; this module owns only Files-exclusive constants.

pub(crate) mod dimension {
    use octarium_ui_kit::style::dimension::BANNER_INSET_X;
    pub(crate) const FILE_TREE_HIDDEN_OPACITY: f32 = 0.50;
    pub(crate) const FILE_MODE_INSET_X: f32 = BANNER_INSET_X;
    pub(crate) const FILE_MODE_INSET_Y: f32 = 3.0;
    pub(crate) const FILE_MODE_GAP: f32 = 4.5;
    pub(crate) const FILE_SOURCE_INSET_Y: f32 = 22.5;
    pub(crate) const FILE_SOURCE_END: f32 = 30.0;
}
