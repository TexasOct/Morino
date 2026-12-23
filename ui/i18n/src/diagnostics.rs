//! Sanitized catalog diagnostics. Only static message identifiers are retained.

use std::{collections::HashSet, sync::Mutex};

use octarium_domain::settings::locale::SupportedLocale;
use octarium_logging::{EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext, Logger};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagnosticKind {
    Parse,
    AddResource,
    MissingKey,
    Format,
    TimeZone,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub locale: SupportedLocale,
    pub key: &'static str,
    pub kind: DiagnosticKind,
}

pub struct Diagnostics {
    logger: Option<Logger>,
    seen: HashSet<Diagnostic>,
    entries: Vec<Diagnostic>,
}

static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);
/// Replace the clone-only handle for subsequently constructed catalogs.
/// Existing instances retain their handle. None disables future capture; no initialization occurs.
pub fn install_logger(logger: Option<Logger>) {
    *LOGGER.lock().unwrap_or_else(|p| p.into_inner()) = logger;
}
impl Default for Diagnostics {
    fn default() -> Self {
        Self::with_logger(LOGGER.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }
}
pub static DIAGNOSTIC: EventSpec = EventSpec::new(
    "octarium::ui::i18n",
    Level::Warn,
    "i18n.diagnostic",
    "Localization fallback diagnostic",
    &[
        FieldSpec::new("locale", FieldKind::Label(&["en_us", "zh_cn"])),
        FieldSpec::new(
            "kind",
            FieldKind::Label(&[
                "parse",
                "add_resource",
                "missing_key",
                "format",
                "time_zone",
            ]),
        ),
        FieldSpec::new("key_ref", FieldKind::Reference),
    ],
)
.with_advisory_limit();
pub static INVENTORY: &[&EventSpec] = &[&DIAGNOSTIC];
impl Diagnostics {
    pub fn with_logger(logger: Option<Logger>) -> Self {
        Self {
            logger,
            seen: HashSet::new(),
            entries: Vec::new(),
        }
    }
    pub fn record(&mut self, locale: SupportedLocale, key: &'static str, kind: DiagnosticKind) {
        let entry = Diagnostic { locale, key, kind };
        if self.seen.insert(entry.clone()) {
            if let Some(logger) = &self.logger {
                logger.emit(&DIAGNOSTIC, &LogContext::new(), |f| {
                    f.label(
                        "locale",
                        match locale {
                            SupportedLocale::EnUs => "en_us",
                            SupportedLocale::ZhCn => "zh_cn",
                        },
                    );
                    f.label(
                        "kind",
                        match kind {
                            DiagnosticKind::Parse => "parse",
                            DiagnosticKind::AddResource => "add_resource",
                            DiagnosticKind::MissingKey => "missing_key",
                            DiagnosticKind::Format => "format",
                            DiagnosticKind::TimeZone => "time_zone",
                        },
                    );
                    if let Some(reference) = logger.reference(IdentityKind::Operation, None, key) {
                        f.reference("key_ref", &reference);
                    }
                });
            }
            self.entries.push(entry);
        }
    }

    pub fn entries(&self) -> &[Diagnostic] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use octarium_logging::LoggingOptions;
    use serde_json::Value;

    use super::*;
    #[test]
    fn absent_injection_preserves_entries_without_initializing_a_writer() {
        let mut d = Diagnostics::with_logger(None);
        for _ in 0..10 {
            d.record(
                SupportedLocale::EnUs,
                "PRIVATE_KEY_SENTINEL",
                DiagnosticKind::Format,
            );
        }
        assert_eq!(d.entries().len(), 1);
        assert!(d.logger.is_none());
        octarium_logging::validate_inventory(INVENTORY).unwrap();
    }
    #[test]
    fn injected_diagnostic_dedup_and_privacy() {
        let root = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            LoggingOptions::new()
                .with_directory(root.path())
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        let mut d = Diagnostics::with_logger(Some(logger.clone()));
        for _ in 0..100 {
            d.record(
                SupportedLocale::ZhCn,
                "PRIVATE_KEY_SENTINEL",
                DiagnosticKind::Format,
            );
        }
        assert_eq!(d.entries().len(), 1);
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(
            guard
                .shutdown(std::time::Duration::from_millis(500))
                .is_completed()
        );
        let mut count = 0;
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains("PRIVATE_KEY_SENTINEL"));
                if path.extension().unwrap() == "jsonl" {
                    count += text
                        .lines()
                        .filter(|line| {
                            serde_json::from_str::<Value>(line).unwrap()["event"]
                                == "i18n.diagnostic"
                        })
                        .count();
                }
            }
        }
        assert_eq!(count, 1);
    }
}
