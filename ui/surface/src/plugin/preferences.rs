//! Client-global preference projections exposed to feature plugins via `FrameServices`.

use nsh_core::prelude::Memo;
use octarium_domain::settings::{fonts::TerminalLineHeight, shortcuts::ShortcutPreferences};

/// Reactive client typography and shortcut preferences registered by the settings plugin.
#[derive(Clone, Copy)]
pub struct ClientPreferencesService {
    pub ui_font_family: Memo<String>,
    pub resolved_ui_font_family: Memo<Option<String>>,
    pub editor_font_family: Memo<String>,
    pub mono_font_family: Memo<String>,
    pub mono_typography: Memo<(u8, TerminalLineHeight)>,
    pub shortcuts: Memo<ShortcutPreferences>,
}
