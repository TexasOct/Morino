//! Locale identities and user preference, with no OS or rendering dependency.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SupportedLocale {
    #[default]
    EnUs,
    ZhCn,
}

impl SupportedLocale {
    pub const ALL: [Self; 2] = [Self::EnUs, Self::ZhCn];

    pub const fn tag(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::ZhCn => "zh-CN",
        }
    }

    /// Accept a compatible OS language tag. Unknown or traditional Chinese tags
    /// deliberately have no match, allowing the next candidate to be considered.
    pub fn from_candidate(candidate: &str) -> Option<Self> {
        let normalized = candidate.trim().replace('_', "-").to_ascii_lowercase();
        let mut subtags = normalized.split('-');
        let language = subtags.next()?;
        let rest: Vec<_> = subtags.collect();
        if !language.bytes().all(|b| b.is_ascii_alphabetic())
            || rest
                .iter()
                .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return None;
        }
        match language {
            "en" => Some(Self::EnUs),
            "zh" if rest
                .iter()
                .any(|part| matches!(*part, "hant" | "tw" | "hk" | "mo")) =>
            {
                None
            }
            "zh" if rest.is_empty()
                || rest.first() == Some(&"cn")
                || rest.first() == Some(&"sg")
                || rest.first() == Some(&"hans") =>
            {
                Some(Self::ZhCn)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalePreference {
    #[default]
    System,
    Explicit(SupportedLocale),
}

impl LocalePreference {
    /// Interpret a persisted override using the same compatibility policy as
    /// OS candidates. Invalid values fall through without changing other settings.
    pub fn from_persisted(override_tag: Option<&str>) -> Self {
        match override_tag.and_then(SupportedLocale::from_candidate) {
            Some(locale) => Self::Explicit(locale),
            None => Self::System,
        }
    }

    pub const fn persisted_override(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Explicit(locale) => Some(locale.tag()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LocalePreference, SupportedLocale};

    #[test]
    fn candidates_are_narrow_and_case_insensitive() {
        for candidate in ["en", "EN_us", "en-GB", "zh", "ZH_cn", "zh-SG", "zh-Hans-CN"] {
            assert!(
                SupportedLocale::from_candidate(candidate).is_some(),
                "{candidate}"
            );
        }
        for candidate in [
            "zh-TW",
            "zh-HK",
            "zh-MO",
            "zh-Hant",
            "zh-Hant-TW",
            "zh-Latn",
            "fr",
            "zh--CN",
            "zh_CN.UTF-8",
        ] {
            assert_eq!(
                SupportedLocale::from_candidate(candidate),
                None,
                "{candidate}"
            );
        }
        assert_eq!(
            SupportedLocale::from_candidate("en-GB"),
            Some(SupportedLocale::EnUs)
        );
        assert_eq!(SupportedLocale::from_candidate("zh-Hans-TW"), None);
    }

    #[test]
    fn invalid_override_is_system_without_mutating_source() {
        assert_eq!(
            LocalePreference::from_persisted(Some("future-Latn")),
            LocalePreference::System
        );
        assert_eq!(
            LocalePreference::Explicit(SupportedLocale::ZhCn).persisted_override(),
            Some("zh-CN")
        );
    }
}
