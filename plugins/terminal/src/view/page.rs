//! Typed semantic copy requests shared by the body and application shell.
use std::rc::Rc;

use morino_plugin_sdk::i18n::{I18n, message::UiValue};

use crate::controller::{TerminalReceipt, TerminalReceiptKind, TerminalState};
#[derive(Clone, Debug)]
pub enum TerminalPageText {
    Title,
    NotStarted,
    Starting,
    Running,
    ProgramStatus(crate::pty::ProgramState),
    Exited(Option<u32>),
    Closing,
    Closed,
    CloseFailed,
    Failed,
    RestoreUnavailable,
    RestoreMissingSessionDetail,
    Start,
    Attach,
    Resume,
    Close,
    Cancel,
    ConfirmCloseTitle,
    ConfirmCloseDetail,
    IdleDetail,
    AttachDetail,
    StartingDetail,
    EndedDetail,
    Unavailable,
    InputPaused,
    EscapeKey,
    TabKey,
    ControlKey,
    UpKey,
    DownKey,
    LeftKey,
    RightKey,
    PasteKey,
    WaitingForInputOwner,
    WaitingForInputOperation,
    FocusTitle,
    FocusDetail,
    FocusAction,
    FocusSwitching,
    Error(String),
    Receipt(TerminalReceipt),
}
pub type TerminalPageCopy = Rc<dyn Fn(TerminalPageText) -> String>;
pub(super) fn state_copy(state: TerminalState, exit: Option<u32>) -> TerminalPageText {
    match state {
        TerminalState::Idle => TerminalPageText::NotStarted,
        TerminalState::Launching => TerminalPageText::Starting,
        TerminalState::Running => TerminalPageText::Running,
        TerminalState::Exited => TerminalPageText::Exited(exit),
        TerminalState::Closing => TerminalPageText::Closing,
        TerminalState::Closed => TerminalPageText::Closed,
        TerminalState::CloseFailed => TerminalPageText::CloseFailed,
        TerminalState::Failed => TerminalPageText::Failed,
    }
}
pub fn localize_terminal_page_text(copy: &mut I18n, message: TerminalPageText) -> String {
    let mut args = Vec::new();
    let id = match message {
        TerminalPageText::Title => crate::i18n::TerminalMessage::TerminalTitle,
        TerminalPageText::NotStarted => crate::i18n::TerminalMessage::TerminalNotStarted,
        TerminalPageText::Starting => crate::i18n::TerminalMessage::TerminalStarting,
        TerminalPageText::Running => crate::i18n::TerminalMessage::TerminalRunning,
        TerminalPageText::ProgramStatus(state) => {
            use crate::pty::ProgramState;
            match state {
                ProgramState::Idle => crate::i18n::TerminalMessage::TerminalAgentReady,
                ProgramState::Working => crate::i18n::TerminalMessage::TerminalAgentWorking,
                ProgramState::WaitingForInput => {
                    crate::i18n::TerminalMessage::TerminalAgentWaitingForInput
                }
                ProgramState::WaitingForPermission => {
                    crate::i18n::TerminalMessage::TerminalAgentWaitingForPermission
                }
                ProgramState::WaitingForAuth => {
                    crate::i18n::TerminalMessage::TerminalProgramWaitingForAuth
                }
                ProgramState::Done => crate::i18n::TerminalMessage::TerminalProgramDone,
                ProgramState::Error => crate::i18n::TerminalMessage::TerminalProgramError,
            }
        }
        TerminalPageText::Exited(None) => crate::i18n::TerminalMessage::TerminalExited,
        TerminalPageText::Exited(Some(code)) => {
            args.push(("code", UiValue::Unsigned(code.into())));
            crate::i18n::TerminalMessage::TerminalExitedCode
        }
        TerminalPageText::Closing => crate::i18n::TerminalMessage::TerminalClosing,
        TerminalPageText::Closed => crate::i18n::TerminalMessage::TerminalClosed,
        TerminalPageText::CloseFailed => crate::i18n::TerminalMessage::TerminalCloseFailed,
        TerminalPageText::Failed => crate::i18n::TerminalMessage::TerminalObservationFailed,
        TerminalPageText::RestoreUnavailable => {
            crate::i18n::TerminalMessage::TerminalRestoreUnavailable
        }
        TerminalPageText::RestoreMissingSessionDetail => {
            crate::i18n::TerminalMessage::TerminalRestoreMissingSessionDetail
        }
        TerminalPageText::Start => crate::i18n::TerminalMessage::TerminalStartAction,
        TerminalPageText::Attach => crate::i18n::TerminalMessage::TerminalAttachAction,
        TerminalPageText::Resume => crate::i18n::TerminalMessage::TerminalResumeAction,
        TerminalPageText::Close => crate::i18n::TerminalMessage::TerminalCloseAction,
        TerminalPageText::Cancel => crate::i18n::TerminalMessage::NoticeCancel,
        TerminalPageText::ConfirmCloseTitle => {
            crate::i18n::TerminalMessage::TerminalConfirmCloseTitle
        }
        TerminalPageText::ConfirmCloseDetail => {
            crate::i18n::TerminalMessage::TerminalConfirmCloseDetail
        }
        TerminalPageText::IdleDetail => crate::i18n::TerminalMessage::TerminalIdleDetail,
        TerminalPageText::AttachDetail => crate::i18n::TerminalMessage::TerminalAttachDetail,
        TerminalPageText::StartingDetail => crate::i18n::TerminalMessage::TerminalStartingDetail,
        TerminalPageText::EndedDetail => crate::i18n::TerminalMessage::TerminalEndedDetail,
        TerminalPageText::Unavailable => crate::i18n::TerminalMessage::TerminalUnavailable,
        TerminalPageText::InputPaused => crate::i18n::TerminalMessage::TerminalInputPaused,
        TerminalPageText::EscapeKey => crate::i18n::TerminalMessage::TerminalKeyEscape,
        TerminalPageText::TabKey => crate::i18n::TerminalMessage::TerminalKeyTab,
        TerminalPageText::ControlKey => crate::i18n::TerminalMessage::TerminalKeyControl,
        TerminalPageText::UpKey => crate::i18n::TerminalMessage::TerminalKeyUp,
        TerminalPageText::DownKey => crate::i18n::TerminalMessage::TerminalKeyDown,
        TerminalPageText::LeftKey => crate::i18n::TerminalMessage::TerminalKeyLeft,
        TerminalPageText::RightKey => crate::i18n::TerminalMessage::TerminalKeyRight,
        TerminalPageText::PasteKey => crate::i18n::TerminalMessage::TerminalKeyPaste,
        TerminalPageText::WaitingForInputOwner => {
            crate::i18n::TerminalMessage::TerminalWaitingForInputOwner
        }
        TerminalPageText::WaitingForInputOperation => {
            crate::i18n::TerminalMessage::TerminalWaitingForInputOperation
        }
        TerminalPageText::FocusTitle => crate::i18n::TerminalMessage::TerminalFocusTitle,
        TerminalPageText::FocusDetail => crate::i18n::TerminalMessage::TerminalFocusDetail,
        TerminalPageText::FocusAction => crate::i18n::TerminalMessage::TerminalFocusAction,
        TerminalPageText::FocusSwitching => crate::i18n::TerminalMessage::TerminalFocusSwitching,
        TerminalPageText::Error(reason) => {
            args.push(("reason", UiValue::Text(reason)));
            crate::i18n::TerminalMessage::TerminalFailed
        }
        TerminalPageText::Receipt(receipt) => {
            let operation = match receipt.kind {
                TerminalReceiptKind::Launch => crate::i18n::TerminalMessage::TerminalReceiptLaunch,
                TerminalReceiptKind::Attach => crate::i18n::TerminalMessage::TerminalReceiptAttach,
                TerminalReceiptKind::Close => crate::i18n::TerminalMessage::TerminalReceiptClose,
            };
            args.push((
                "operation",
                UiValue::Text(crate::i18n::tr(copy, operation, &[])),
            ));
            args.push(("request", UiValue::Unsigned(receipt.request)));
            args.push(("generation", UiValue::Unsigned(receipt.generation)));
            match receipt.result {
                Ok(()) => crate::i18n::TerminalMessage::TerminalReceiptAccepted,
                Err(reason) => {
                    args.push(("reason", UiValue::Text(reason)));
                    crate::i18n::TerminalMessage::TerminalReceiptRejected
                }
            }
        }
    };
    crate::i18n::tr(copy, id, &args)
}

#[cfg(test)]
mod tests {
    use morino_domain::settings::locale::SupportedLocale;

    use super::*;

    #[test]
    fn exit_and_unknown_close_are_not_presented_as_running_or_closed() {
        assert!(matches!(
            state_copy(TerminalState::Exited, Some(7)),
            TerminalPageText::Exited(Some(7))
        ));
        assert!(matches!(
            state_copy(TerminalState::CloseFailed, None),
            TerminalPageText::CloseFailed
        ));
        assert!(matches!(
            state_copy(TerminalState::Launching, None),
            TerminalPageText::Starting
        ));
    }

    #[test]
    fn terminal_copy_follows_locale_without_changing_external_payloads() {
        let mut copy = I18n::new(SupportedLocale::EnUs);
        let english = localize_terminal_page_text(&mut copy, TerminalPageText::Title);
        copy.set_locale(SupportedLocale::ZhCn);
        assert_ne!(
            english,
            localize_terminal_page_text(&mut copy, TerminalPageText::Title)
        );
        let message = localize_terminal_page_text(
            &mut copy,
            TerminalPageText::Receipt(TerminalReceipt {
                kind: TerminalReceiptKind::Launch,
                request: 123,
                generation: 456,
                result: Err("verbatim daemon payload".into()),
            }),
        );
        assert!(message.contains("123"));
        assert!(message.contains("456"));
        assert!(message.contains("verbatim daemon payload"));
    }
}
