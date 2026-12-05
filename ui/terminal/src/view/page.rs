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
    use MessageId as M;
    use TerminalPageText as T;
    let mut args = Vec::new();
    let id = match message {
        T::Title => M::TerminalTitle,
        T::NotStarted => M::TerminalNotStarted,
        T::Starting => M::TerminalStarting,
        T::Running => M::TerminalRunning,
        T::ProgramStatus(state) => {
            use crate::pty::ProgramState as S;
            match state {
                S::Idle => M::TerminalAgentReady,
                S::Working => M::TerminalAgentWorking,
                S::WaitingForInput => M::TerminalAgentWaitingForInput,
                S::WaitingForPermission => M::TerminalAgentWaitingForPermission,
                S::WaitingForAuth => M::TerminalProgramWaitingForAuth,
                S::Done => M::TerminalProgramDone,
                S::Error => M::TerminalProgramError,
            }
        }
        T::Exited(None) => M::TerminalExited,
        T::Exited(Some(code)) => {
            args.push(("code", UiValue::Unsigned(code.into())));
            M::TerminalExitedCode
        }
        T::Closing => M::TerminalClosing,
        T::Closed => M::TerminalClosed,
        T::CloseFailed => M::TerminalCloseFailed,
        T::Failed => M::TerminalObservationFailed,
        T::RestoreUnavailable => M::TerminalRestoreUnavailable,
        T::RestoreMissingSessionDetail => M::TerminalRestoreMissingSessionDetail,
        T::Start => M::TerminalStartAction,
        T::Attach => M::TerminalAttachAction,
        T::Resume => M::TerminalResumeAction,
        T::Close => M::TerminalCloseAction,
        T::Cancel => M::NoticeCancel,
        T::ConfirmCloseTitle => M::TerminalConfirmCloseTitle,
        T::ConfirmCloseDetail => M::TerminalConfirmCloseDetail,
        T::IdleDetail => M::TerminalIdleDetail,
        T::AttachDetail => M::TerminalAttachDetail,
        T::StartingDetail => M::TerminalStartingDetail,
        T::EndedDetail => M::TerminalEndedDetail,
        T::Unavailable => M::TerminalUnavailable,
        T::InputPaused => M::TerminalInputPaused,
        T::EscapeKey => M::TerminalKeyEscape,
        T::TabKey => M::TerminalKeyTab,
        T::ControlKey => M::TerminalKeyControl,
        T::UpKey => M::TerminalKeyUp,
        T::DownKey => M::TerminalKeyDown,
        T::LeftKey => M::TerminalKeyLeft,
        T::RightKey => M::TerminalKeyRight,
        T::PasteKey => M::TerminalKeyPaste,
        T::WaitingForInputOwner => M::TerminalWaitingForInputOwner,
        T::WaitingForInputOperation => M::TerminalWaitingForInputOperation,
        T::Error(reason) => {
            args.push(("reason", UiValue::Text(reason)));
            M::TerminalFailed
        }
        T::Receipt(receipt) => {
            let operation = match receipt.kind {
                TerminalReceiptKind::Launch => M::TerminalReceiptLaunch,
                TerminalReceiptKind::Attach => M::TerminalReceiptAttach,
                TerminalReceiptKind::Close => M::TerminalReceiptClose,
            };
            args.push(("operation", UiValue::Text(copy.tr(operation, &[]))));
            args.push(("request", UiValue::Unsigned(receipt.request)));
            args.push(("generation", UiValue::Unsigned(receipt.generation)));
            match receipt.result {
                Ok(()) => M::TerminalReceiptAccepted,
                Err(reason) => {
                    args.push(("reason", UiValue::Text(reason)));
                    M::TerminalReceiptRejected
                }
            }
        }
    };
    copy.tr(id, &args)
}

#[cfg(test)]
mod tests;
