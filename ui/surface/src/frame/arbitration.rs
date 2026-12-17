//! Escape and navigation arbitration.
//!
//! One priority list decides who consumes a key: a window close dialog, a tab
//! close dialog, an input guard (IME composition or modal), then an active
//! overlay. Booleans for the dialogs and overlays belong to the caller; the
//! guards belong to the frame.

use crate::plugin::{GuardArbitrator, GuardKind};

/// Caller-owned state that participates in the Escape order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EscapeSignals {
    pub window_close_confirm: bool,
    pub tab_close_confirm: bool,
    pub popup_open: bool,
    pub overlay_open: bool,
}

/// Who consumed Escape.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscapeAction {
    DismissWindowClose,
    DismissTabClose,
    CancelImeComposition,
    DismissModal,
    DismissPopup,
    CloseOverlay,
    Ignored,
}

impl EscapeAction {
    pub fn is_handled(self) -> bool {
        self != Self::Ignored
    }
}

/// The single Escape priority list.
pub fn escape(guards: &GuardArbitrator, signals: EscapeSignals) -> EscapeAction {
    if signals.window_close_confirm {
        return EscapeAction::DismissWindowClose;
    }
    if signals.tab_close_confirm {
        return EscapeAction::DismissTabClose;
    }
    if guards.is_active(GuardKind::ImeComposition) {
        return EscapeAction::CancelImeComposition;
    }
    if guards.is_active(GuardKind::ModalConfirm) {
        return EscapeAction::DismissModal;
    }
    if signals.popup_open {
        return EscapeAction::DismissPopup;
    }
    if signals.overlay_open {
        return EscapeAction::CloseOverlay;
    }
    EscapeAction::Ignored
}

/// Whether navigation keys must be swallowed right now.
pub fn navigation_blocked(guards: &GuardArbitrator) -> bool {
    guards.is_active(GuardKind::NavigationBlock)
        || guards.is_active(GuardKind::ModalConfirm)
        || guards.is_active(GuardKind::ImeComposition)
}
