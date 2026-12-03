//! Host guards and runtime adapter for the Files receipt controller.
use super::*;

impl Naming {
    pub(crate) fn check_visible(&self) -> Memo<bool> {
        self.receipts.check_visible()
    }

    pub(crate) fn check_enabled(&self) -> Memo<bool> {
        let receipts = self.receipts.clone();
        let report = self.report;
        let composing = self.composing;
        computed(move || {
            report.with(|r| receipts.check_enabled(composing.get(), r.execution.as_ref()))
        })
    }
}

impl ViewState {
    pub(crate) fn check_file_receipt(&self) {
        let Some(file) = self.file_naming.get_untracked() else {
            return;
        };
        if !file.visible.get_untracked() || self.navigation_blocked() {
            return;
        }
        let execution = file.report.with_untracked(|r| r.execution.clone());
        file.receipts.inspect(
            file.composing.get_untracked(),
            execution.as_ref(),
            |intent| {
                let connection = self.connection.as_ref().ok_or_else(|| {
                    BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
                })?;
                let ticket = connection.inspect_file_create(intent)?;
                Ok(Box::new(move || ticket.progress()))
            },
        );
    }
}
