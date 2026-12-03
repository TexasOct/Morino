//! Correlate the original Execute result before treating creation as successful.
use octarium_api::{
    BackendError,
    files::operations::{FileCreateObservation, FileOperationIntent, FileOperationStatus},
};

#[cfg(test)]
mod tests;

/// Completion of an executor is not evidence of filesystem success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub finished: bool,
    pub original: Option<FileOperationIntent>,
    pub observation: Option<FileCreateObservation>,
    pub error: Option<BackendError>,
}

pub(crate) enum Settlement<'a> {
    Succeeded,
    Refused(&'a str),
    Unconfirmed,
}

impl Progress {
    pub(crate) fn settlement(&self) -> Option<Settlement<'_>> {
        let original = self.original.as_ref()?;
        if !self.finished {
            return None;
        }
        if let Some(FileCreateObservation::Record { record }) = &self.observation
            && original == &record.intent
            && record.validate().is_ok()
        {
            match &record.status {
                FileOperationStatus::Completed { .. } => return Some(Settlement::Succeeded),
                FileOperationStatus::Refused { detail, .. } => {
                    return Some(Settlement::Refused(detail));
                }
                _ => {}
            }
        }
        Some(Settlement::Unconfirmed)
    }
}
