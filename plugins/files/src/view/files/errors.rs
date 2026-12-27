//! Copy for file resource mutations that the feature owns.
use morino_plugin_sdk::i18n::message::UiText;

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
        crate::i18n::register();
        match self {
            Self::Stale => UiText::from_ref(crate::i18n::FilesMessage::FileResourceStale),
            Self::PathEncoding => {
                UiText::from_ref(crate::i18n::FilesMessage::FileResourcePathEncoding)
            }
            Self::FinishComposing => {
                UiText::from_ref(crate::i18n::FilesMessage::ShellFinishComposing)
            }
        }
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
            UiText::from_ref(crate::i18n::FilesMessage::ShellFinishComposing)
        );
    }
}
