//! Copy for file resource mutations that the feature owns.
use octarium_i18n::message::{MessageId, UiText};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceError {
    /// The tree moved or the target no longer matches the captured scope.
    Stale,
    /// The stored path is not valid UTF-8 for a single entry name.
    PathEncoding,
    /// Another naming interaction is still composing.
    FinishComposing,
}

impl ResourceError {
    pub fn message(self) -> UiText {
        UiText::message(match self {
            Self::Stale => MessageId::FileResourceStale,
            Self::PathEncoding => MessageId::FileResourcePathEncoding,
            Self::FinishComposing => MessageId::ShellFinishComposing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_resource_error_has_its_own_copy() {
        assert_ne!(
            ResourceError::Stale.message(),
            ResourceError::PathEncoding.message()
        );
        assert_eq!(
            ResourceError::FinishComposing.message(),
            UiText::message(MessageId::ShellFinishComposing)
        );
    }
}
