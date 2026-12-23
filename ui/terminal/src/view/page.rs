//! Typed semantic copy requests shared by the body and application shell.
use std::rc::Rc;

use octarium_i18n::{
    I18n,
    message::{MessageId, UiValue},
};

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
        TerminalPageText::Title => MessageId::TerminalTitle,
        TerminalPageText::NotStarted => MessageId::TerminalNotStarted,
        TerminalPageText::Starting => MessageId::TerminalStarting,
        TerminalPageText::Running => MessageId::TerminalRunning,
        TerminalPageText::ProgramStatus(state) => {
            use crate::pty::ProgramState;
            match state {
                ProgramState::Idle => MessageId::TerminalAgentReady,
                ProgramState::Working => MessageId::TerminalAgentWorking,
                ProgramState::WaitingForInput => MessageId::TerminalAgentWaitingForInput,
                ProgramState::WaitingForPermission => MessageId::TerminalAgentWaitingForPermission,
                ProgramState::WaitingForAuth => MessageId::TerminalProgramWaitingForAuth,
                ProgramState::Done => MessageId::TerminalProgramDone,
                ProgramState::Error => MessageId::TerminalProgramError,
            }
        }
        TerminalPageText::Exited(None) => MessageId::TerminalExited,
        TerminalPageText::Exited(Some(code)) => {
            args.push(("code", UiValue::Unsigned(code.into())));
            MessageId::TerminalExitedCode
        }
        TerminalPageText::Closing => MessageId::TerminalClosing,
        TerminalPageText::Closed => MessageId::TerminalClosed,
        TerminalPageText::CloseFailed => MessageId::TerminalCloseFailed,
        TerminalPageText::Failed => MessageId::TerminalObservationFailed,
        TerminalPageText::RestoreUnavailable => MessageId::TerminalRestoreUnavailable,
        TerminalPageText::RestoreMissingSessionDetail => {
            MessageId::TerminalRestoreMissingSessionDetail
        }
        TerminalPageText::Start => MessageId::TerminalStartAction,
        TerminalPageText::Attach => MessageId::TerminalAttachAction,
        TerminalPageText::Resume => MessageId::TerminalResumeAction,
        TerminalPageText::Close => MessageId::TerminalCloseAction,
        TerminalPageText::Cancel => MessageId::NoticeCancel,
        TerminalPageText::ConfirmCloseTitle => MessageId::TerminalConfirmCloseTitle,
        TerminalPageText::ConfirmCloseDetail => MessageId::TerminalConfirmCloseDetail,
        TerminalPageText::IdleDetail => MessageId::TerminalIdleDetail,
        TerminalPageText::AttachDetail => MessageId::TerminalAttachDetail,
        TerminalPageText::StartingDetail => MessageId::TerminalStartingDetail,
        TerminalPageText::EndedDetail => MessageId::TerminalEndedDetail,
        TerminalPageText::Unavailable => MessageId::TerminalUnavailable,
        TerminalPageText::InputPaused => MessageId::TerminalInputPaused,
        TerminalPageText::EscapeKey => MessageId::TerminalKeyEscape,
        TerminalPageText::TabKey => MessageId::TerminalKeyTab,
        TerminalPageText::ControlKey => MessageId::TerminalKeyControl,
        TerminalPageText::UpKey => MessageId::TerminalKeyUp,
        TerminalPageText::DownKey => MessageId::TerminalKeyDown,
        TerminalPageText::LeftKey => MessageId::TerminalKeyLeft,
        TerminalPageText::RightKey => MessageId::TerminalKeyRight,
        TerminalPageText::PasteKey => MessageId::TerminalKeyPaste,
        TerminalPageText::WaitingForInputOwner => MessageId::TerminalWaitingForInputOwner,
        TerminalPageText::WaitingForInputOperation => MessageId::TerminalWaitingForInputOperation,
        TerminalPageText::Error(reason) => {
            args.push(("reason", UiValue::Text(reason)));
            MessageId::TerminalFailed
        }
        TerminalPageText::Receipt(receipt) => {
            let operation = match receipt.kind {
                TerminalReceiptKind::Launch => MessageId::TerminalReceiptLaunch,
                TerminalReceiptKind::Attach => MessageId::TerminalReceiptAttach,
                TerminalReceiptKind::Close => MessageId::TerminalReceiptClose,
            };
            args.push(("operation", UiValue::Text(copy.tr(operation, &[]))));
            args.push(("request", UiValue::Unsigned(receipt.request)));
            args.push(("generation", UiValue::Unsigned(receipt.generation)));
            match receipt.result {
                Ok(()) => MessageId::TerminalReceiptAccepted,
                Err(reason) => {
                    args.push(("reason", UiValue::Text(reason)));
                    MessageId::TerminalReceiptRejected
                }
            }
        }
    };
    copy.tr(id, &args)
}

#[cfg(test)]
mod tests {
    use octarium_domain::settings::locale::SupportedLocale;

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
