//! Reading admission for the session created to receive a first prompt.
use octarium_api::SessionKey;
use octarium_ui_message::rows::RowPresentation;

use crate::row::SessionRow;

#[derive(Clone)]
pub struct FirstPromptReading {
    pub session: SessionKey,
    pub incarnation: Option<u64>,
}

impl FirstPromptReading {
    pub fn observed<'a>(&self, rows: &'a [SessionRow]) -> Option<&'a SessionRow> {
        rows.iter()
            .find(|row| row.key == self.session && row.incarnation == self.incarnation)
    }

    /// A user row in this newly created session establishes reading readiness.
    /// It does not correlate a delivery receipt with an individual row.
    pub fn ready(&self, rows: &[SessionRow], history_attached: bool) -> bool {
        history_attached
            && self.observed(rows).is_some_and(|row| {
                row.transcript
                    .iter()
                    .any(|row| row.presentation == RowPresentation::User)
            })
    }
}
