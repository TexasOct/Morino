use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize, de::value::StrDeserializer};

use crate::{
    color::ColorChoice,
    diagnostic::{DiagnosticOptions, DiagnosticScope},
    event::{Level, is_valid_version, valid_identifier},
};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;
const TIB: u64 = 1024 * GIB;
const SECONDS_PER_DAY: u64 = 86_400;
/// Room for `retained run` to hold a segment plus its previous copy.
const RUN_SEGMENT_FACTOR: u64 = 2;
const DAILY_RUN_BYTES: u64 = 40 * MIB;
const DAILY_ROOT_BYTES: u64 = 200 * MIB;
const DAILY_MAX_AGE_DAYS: u64 = 7;
const DEVELOPMENT_RUN_BYTES: u64 = 100 * MIB;
const DEVELOPMENT_ROOT_BYTES: u64 = 300 * MIB;
const DEVELOPMENT_MAX_AGE_DAYS: u64 = 3;
const SEGMENT_BYTES: u64 = 10 * MIB;
const MIN_SEGMENT_BYTES: u64 = 16 * KIB;
const MAX_SEGMENT_BYTES: u64 = GIB;
const MAX_RUN_BYTES: u64 = 16 * GIB;
const MAX_ROOT_BYTES: u64 = TIB;
const MIN_COMMIT_CHARS: usize = 7;
const MAX_COMMIT_CHARS: usize = 64;
const MAX_FILTER_BYTES: usize = 2048;
const MAX_DIRECTIVES: usize = 32;
const MAX_PROFILE_NAME_BYTES: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    Daily,
    Development,
}

/// Which executable owns the logging instance. Recorded in every JSONL envelope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessRole {
    #[default]
    Client,
    Daemon,
}

impl ProcessRole {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Daemon => "daemon",
        }
    }
}

impl Profile {
    pub(crate) fn directory(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Development => "development",
        }
    }
}

/// Total retained content includes both renderings and the run manifest.
#[derive(Clone, Debug)]
pub struct Retention {
    pub(crate) run_bytes: u64,
    pub(crate) segment_bytes: u64,
    pub(crate) root_bytes: u64,
    pub(crate) max_age: Duration,
}

impl Retention {
    pub fn new(
        run_bytes: u64,
        segment_bytes: u64,
        root_bytes: u64,
        max_age: Duration,
    ) -> Result<Self, OptionsError> {
        if !(MIN_SEGMENT_BYTES..=MAX_SEGMENT_BYTES).contains(&segment_bytes)
            || run_bytes < segment_bytes.saturating_mul(RUN_SEGMENT_FACTOR)
            || run_bytes > MAX_RUN_BYTES
            || root_bytes < run_bytes
            || root_bytes > MAX_ROOT_BYTES
        {
            return Err(OptionsError::InvalidRetention);
        }
        Ok(Self {
            run_bytes,
            segment_bytes,
            root_bytes,
            max_age,
        })
    }

    pub fn for_profile(profile: Profile) -> Self {
        let (run_bytes, root_bytes, days) = match profile {
            Profile::Daily => (DAILY_RUN_BYTES, DAILY_ROOT_BYTES, DAILY_MAX_AGE_DAYS),
            Profile::Development => (
                DEVELOPMENT_RUN_BYTES,
                DEVELOPMENT_ROOT_BYTES,
                DEVELOPMENT_MAX_AGE_DAYS,
            ),
        };
        Self {
            run_bytes,
            segment_bytes: SEGMENT_BYTES,
            root_bytes,
            max_age: Duration::from_secs(days * SECONDS_PER_DAY),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Compilation {
    Unknown,
    Debug,
    Release,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Distribution {
    Unknown,
    Local,
    Internal,
    Formal,
}

/// Build provenance supplied by the executable's controlled build process.
#[derive(Clone, Debug, Serialize)]
pub struct BuildInfo {
    version: String,
    commit: Option<String>,
    dirty: Option<bool>,
    distribution: Distribution,
    compilation: Compilation,
    os: &'static str,
    arch: &'static str,
}

impl Default for BuildInfo {
    fn default() -> Self {
        Self::new("unknown").expect("valid static version")
    }
}

impl BuildInfo {
    pub fn new(version: &str) -> Result<Self, OptionsError> {
        if !is_valid_version(version) {
            return Err(OptionsError::InvalidBuildInfo);
        }
        Ok(Self {
            version: version.into(),
            commit: None,
            dirty: None,
            distribution: Distribution::Unknown,
            compilation: Compilation::Unknown,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        })
    }

    pub fn with_source(mut self, commit: &str, dirty: bool) -> Result<Self, OptionsError> {
        if !(MIN_COMMIT_CHARS..=MAX_COMMIT_CHARS).contains(&commit.len())
            || !commit.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(OptionsError::InvalidBuildInfo);
        }
        self.commit = Some(commit.into());
        self.dirty = Some(dirty);
        Ok(self)
    }

    pub fn with_compilation(mut self, compilation: Compilation) -> Self {
        self.compilation = compilation;
        self
    }

    pub fn with_distribution(mut self, distribution: Distribution) -> Self {
        self.distribution = distribution;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionsError {
    InvalidFilter,
    InvalidDirectory,
    InvalidRetention,
    InvalidBuildInfo,
}

impl std::fmt::Display for OptionsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for OptionsError {}

#[derive(Clone, Debug)]
pub(crate) struct Filter(Vec<(String, Option<Level>)>);

impl Filter {
    pub(crate) fn parse(input: &str) -> Result<Self, OptionsError> {
        if input.len() > MAX_FILTER_BYTES || input.is_empty() {
            return Err(OptionsError::InvalidFilter);
        }
        let mut directives = Vec::new();
        for item in input.split(',') {
            if directives.len() == MAX_DIRECTIVES {
                return Err(OptionsError::InvalidFilter);
            }
            let (target, level) = item.split_once('=').unwrap_or(("", item));
            if (!target.is_empty() && !valid_identifier(target, true)) || level.contains('=') {
                return Err(OptionsError::InvalidFilter);
            }
            let level = Level::parse(level).ok_or(OptionsError::InvalidFilter)?;
            // TRACE is a timed diagnostic overlay, never an indefinite base setting.
            if level == Some(Level::Trace) {
                return Err(OptionsError::InvalidFilter);
            }
            directives.push((target.to_owned(), level));
        }
        Ok(Self(directives))
    }

    /// Persist only known target families, not arbitrary environment substrings.
    pub(crate) fn summary(&self) -> Vec<(String, Option<Level>)> {
        const TARGETS: &[&str] = &[
            "",
            "octarium",
            "octarium::logging",
            "octarium::daemon",
            "octarium::client",
            "octarium::app",
            "octarium::workspace",
            "octarium::runtime",
            "octarium::runtime::wire",
            "octarium::persistence",
            "octarium::files",
            "octarium::terminal",
            "octarium::ui",
            "octarium::i18n",
        ];
        self.0
            .iter()
            .filter(|(target, _)| TARGETS.contains(&target.as_str()))
            .cloned()
            .collect()
    }

    pub(crate) fn enabled(&self, target: &str, level: Level) -> bool {
        self.0
            .iter()
            .enumerate()
            .filter(|(_, (prefix, _))| target.starts_with(prefix.as_str()))
            .max_by_key(|(ix, (prefix, _))| (prefix.len(), *ix))
            .and_then(|(_, (_, threshold))| *threshold)
            .is_some_and(|threshold| level <= threshold)
    }
}

/// Construction captures no environment. Call `from_environment` explicitly at bootstrap.
#[derive(Clone, Debug)]
pub struct LoggingOptions {
    pub(crate) profile: Profile,
    pub(crate) filter: Option<Filter>,
    pub(crate) filter_text: Option<String>,
    pub(crate) directory: Option<PathBuf>,
    pub(crate) stderr: bool,
    pub(crate) color: ColorChoice,
    pub(crate) files: bool,
    pub(crate) retention: Option<Retention>,
    pub(crate) build: BuildInfo,
    pub(crate) process_role: ProcessRole,
    pub(crate) diagnostic: Option<DiagnosticOptions>,
    pub(crate) invalid_options: u64,
}

impl Default for LoggingOptions {
    fn default() -> Self {
        Self {
            profile: Profile::Daily,
            filter: None,
            filter_text: None,
            directory: None,
            stderr: true,
            color: ColorChoice::Auto,
            files: true,
            retention: None,
            build: BuildInfo::default(),
            process_role: ProcessRole::Client,
            diagnostic: None,
            invalid_options: 0,
        }
    }
}

impl LoggingOptions {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_profile(mut self, profile: Profile) -> Self {
        self.profile = profile;
        self
    }
    /// Stderr only; TTY is required. NO_COLOR and TERM=dumb disable all styling.
    pub fn with_color(mut self, color: ColorChoice) -> Self {
        self.color = color;
        self
    }
    pub fn with_stderr(mut self, enabled: bool) -> Self {
        self.stderr = enabled;
        self
    }
    pub fn with_files(mut self, enabled: bool) -> Self {
        self.files = enabled;
        self
    }
    pub fn with_build(mut self, build: BuildInfo) -> Self {
        self.build = build;
        self
    }
    pub fn with_process_role(mut self, process_role: ProcessRole) -> Self {
        self.process_role = process_role;
        self
    }
    pub fn with_diagnostic(mut self, diagnostic: DiagnosticOptions) -> Self {
        self.diagnostic = Some(diagnostic);
        self
    }

    pub fn with_retention(mut self, retention: Retention) -> Self {
        self.retention = Some(retention);
        self
    }
    pub fn with_directory(mut self, directory: impl Into<PathBuf>) -> Result<Self, OptionsError> {
        let directory = directory.into();
        if !directory.is_absolute() {
            return Err(OptionsError::InvalidDirectory);
        }
        self.directory = Some(directory);
        Ok(self)
    }
    pub fn with_filter(mut self, filter: &str) -> Result<Self, OptionsError> {
        self.filter = Some(Filter::parse(filter)?);
        self.filter_text = Some(filter.to_owned());
        Ok(self)
    }

    pub fn from_environment() -> Self {
        Self::from_lookup(|key| std::env::var_os(key))
    }

    pub(crate) fn from_lookup(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let mut options = Self::default();
        if let Some(value) = get("OCTARIUM_LOG_PROFILE") {
            if let Some(profile) = value
                .to_str()
                .filter(|value| value.len() <= MAX_PROFILE_NAME_BYTES)
                .and_then(|value| {
                    Profile::deserialize(StrDeserializer::<serde::de::value::Error>::new(value))
                        .ok()
                })
            {
                options.profile = profile;
            } else {
                options.invalid_options += 1;
            }
        }
        if let Some(value) = get("OCTARIUM_LOG") {
            if let Some(value) = value
                .to_str()
                .filter(|value| value.len() <= MAX_FILTER_BYTES)
                && let Ok(filter) = Filter::parse(value)
            {
                options.filter = Some(filter);
                options.filter_text = Some(value.into());
            } else {
                options.invalid_options += 1;
            }
        }
        if let Some(value) = get("OCTARIUM_LOG_DIR") {
            let directory = PathBuf::from(value);
            if directory.is_absolute() {
                options.directory = Some(directory);
            } else {
                options.invalid_options += 1;
            }
        }
        if let Some(value) = get("OCTARIUM_LOG_STDERR") {
            match value.to_str() {
                Some("on") => {}
                Some("off") => options.stderr = false,
                _ => options.invalid_options += 1,
            }
        }
        if let Some(value) = get("OCTARIUM_LOG_DIAGNOSTIC") {
            let parsed = (|| {
                let value = value.to_str().filter(|value| value.len() <= 128)?;
                let mut scopes = Vec::new();
                for value in value.split(',') {
                    scopes.push(
                        DiagnosticScope::deserialize(
                            StrDeserializer::<serde::de::value::Error>::new(value),
                        )
                        .ok()?,
                    );
                }
                let mut diagnostic = DiagnosticOptions::new(&scopes).ok()?;
                if let Some(level) = get("OCTARIUM_LOG_DIAGNOSTIC_LEVEL") {
                    let level = level.to_str().filter(|value| value.len() <= 5)?;
                    diagnostic = diagnostic.with_level(Level::parse(level)??).ok()?;
                }
                if let Some(seconds) = get("OCTARIUM_LOG_DIAGNOSTIC_SECONDS") {
                    let text = seconds.to_str().filter(|value| value.len() <= 4)?;
                    diagnostic = diagnostic
                        .with_duration(Duration::from_secs(text.parse().ok()?))
                        .ok()?;
                }
                Some(diagnostic)
            })();
            if let Some(diagnostic) = parsed {
                options.diagnostic = Some(diagnostic);
            } else {
                options.invalid_options += 1;
            }
        }
        options
    }

    pub(crate) fn effective_filter(&self) -> Filter {
        self.filter.clone().unwrap_or_else(|| {
            Filter::parse(match self.profile {
                Profile::Daily => "warn,octarium=info",
                Profile::Development => "warn,octarium=debug",
            })
            .expect("static filter")
        })
    }

    pub(crate) fn effective_filter_text(&self) -> &str {
        self.filter_text.as_deref().unwrap_or(match self.profile {
            Profile::Daily => "warn,octarium=info",
            Profile::Development => "warn,octarium=debug",
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, ffi::OsString, time::Duration};

    use super::{Filter, LoggingOptions, Profile};
    use crate::{diagnostic::DiagnosticScope, event::Level};

    #[test]
    fn profile_is_explicit_and_invalid_environment_is_not_echoed() {
        let env: HashMap<_, _> = [
            ("OCTARIUM_LOG_PROFILE", "development"),
            ("OCTARIUM_LOG", "SECRET=[raw]"),
            ("OCTARIUM_LOG_DIR", "relative/SECRET"),
            ("OCTARIUM_LOG_STDERR", "SECRET"),
        ]
        .into_iter()
        .collect();
        let options = LoggingOptions::from_lookup(|key| env.get(key).map(OsString::from));
        assert_eq!(options.profile, Profile::Development);
        assert_eq!(options.invalid_options, 3);
        assert_eq!(options.effective_filter_text(), "warn,octarium=debug");
        assert!(options.directory.is_none());
    }

    #[test]
    fn filters_are_bounded_target_levels_not_field_or_regex_expressions() {
        let filter =
            Filter::parse("off,octarium=info,octarium::runtime=debug,octarium::runtime::wire=off")
                .unwrap();
        assert!(filter.enabled("octarium::runtime", Level::Debug));
        assert!(!filter.enabled("octarium::runtime::wire", Level::Error));
        assert!(!filter.enabled("third_party", Level::Error));
        for value in [
            "",
            "info,[span{key=value}]=trace",
            "octarium=verbose",
            "a==info",
            "octarium=trace",
        ] {
            assert!(Filter::parse(value).is_err());
        }
        assert!(Filter::parse(&"a".repeat(2049)).is_err());
    }

    #[test]
    fn environment_trace_is_timed_and_scope_values_are_finite() {
        let env: HashMap<_, _> = [
            ("OCTARIUM_LOG_DIAGNOSTIC", "wire"),
            ("OCTARIUM_LOG_DIAGNOSTIC_LEVEL", "trace"),
            ("OCTARIUM_LOG_DIAGNOSTIC_SECONDS", "120"),
        ]
        .into_iter()
        .collect();
        let options = LoggingOptions::from_lookup(|key| env.get(key).map(OsString::from));
        let diagnostic = options.diagnostic.unwrap();
        assert_eq!(diagnostic.level, Level::Trace);
        assert_eq!(diagnostic.duration, Duration::from_secs(120));
        assert_eq!(options.invalid_options, 0);
    }

    #[test]
    fn serde_enum_parsing_keeps_existing_json_and_environment_spellings() {
        let scopes = [
            ("startup", DiagnosticScope::Startup, "startup"),
            ("sessions", DiagnosticScope::Sessions, "sessions"),
            ("wire", DiagnosticScope::Wire, "wire"),
            ("workspace", DiagnosticScope::Workspace, "workspace"),
            (
                "files_terminal",
                DiagnosticScope::FilesAndTerminal,
                "files_and_terminal",
            ),
            (
                "ui_performance",
                DiagnosticScope::UiPerformance,
                "ui_performance",
            ),
        ];
        for (input, scope, json) in scopes {
            let options = LoggingOptions::from_lookup(|key| {
                (key == "OCTARIUM_LOG_DIAGNOSTIC").then(|| OsString::from(input))
            });
            assert_eq!(options.diagnostic.unwrap().scopes, vec![scope]);
            assert_eq!(serde_json::to_value(scope).unwrap(), json);
        }
        for (input, level) in [
            ("error", Level::Error),
            ("warn", Level::Warn),
            ("info", Level::Info),
            ("debug", Level::Debug),
            ("trace", Level::Trace),
        ] {
            assert_eq!(Level::parse(input), Some(Some(level)));
            assert_eq!(
                serde_json::to_value(level).unwrap(),
                input.to_ascii_uppercase()
            );
        }
        assert_eq!(Level::parse("off"), Some(None));
        assert_eq!(Level::parse("INFO"), None);
        for invalid in ["SECRET", "files_and_terminal", "wire\ntrace"] {
            let options = LoggingOptions::from_lookup(|key| {
                (key == "OCTARIUM_LOG_DIAGNOSTIC").then(|| OsString::from(invalid))
            });
            assert!(options.diagnostic.is_none());
            assert_eq!(options.invalid_options, 1);
        }
    }
}
