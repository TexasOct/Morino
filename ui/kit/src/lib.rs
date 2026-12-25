//! Shared product design tokens, NSH style adapter, component primitives,
//! and cross-feature file-link contracts.

pub mod badge;
pub mod brand;
pub mod button;
pub mod control;
pub mod design;
pub mod dialog;
pub mod exports;
pub mod file_icons;
pub mod file_links;
pub mod fonts;
pub mod icons;
pub mod input;
pub mod menu;
pub mod native;
pub mod occlusion;
pub mod row;
pub mod scope;
pub mod style;
pub mod surface;
pub mod viewport;

/// Shared design tokens, material policy, and icon registry exported as `morino-ui-kit/native`.
#[nsh_core::prelude::native_module("morino-ui-kit/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    exports::register(registry);
}
