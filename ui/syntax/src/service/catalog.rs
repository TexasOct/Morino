//! The accepted catalog a consumer reads: the exact snapshot, its generation,
//! the language/theme summaries and the theme-only projection gate.
use std::{ops::Range, path::Path, sync::Arc};

use super::acceptance::{AcceptedHighlight, SyntaxGeneration};
use crate::{
    highlight::Highlight,
    registry::{LanguageInfo, ResourceStatus, Snapshot, ThemeInfo},
};

/// The accepted resource catalogs and the exact snapshot that produced them. A
/// clone is cheap and holds no lock; `None` until the worker accepted the
/// bundled resources.
#[derive(Clone)]
pub struct CatalogSnapshot {
    snapshot: Arc<Snapshot>,
    generation: SyntaxGeneration,
    languages: Arc<[LanguageInfo]>,
    themes: Arc<[ThemeInfo]>,
    status: ResourceStatus,
}

impl CatalogSnapshot {
    /// The accepted catalog exactly as the worker published it.
    pub(super) fn new(
        snapshot: Arc<Snapshot>,
        languages: Arc<[LanguageInfo]>,
        themes: Arc<[ThemeInfo]>,
        status: ResourceStatus,
    ) -> Self {
        let generation = generation(&snapshot);
        Self {
            snapshot,
            generation,
            languages,
            themes,
            status,
        }
    }

    pub fn status(&self) -> &ResourceStatus {
        &self.status
    }

    pub fn languages(&self) -> &[LanguageInfo] {
        &self.languages
    }

    pub fn themes(&self) -> &[ThemeInfo] {
        &self.themes
    }

    /// The accepted grammar allocation/revision. Theme-only adoption changes
    /// `status().theme_revision` but not this generation.
    pub fn generation(&self) -> SyntaxGeneration {
        self.generation
    }

    /// The canonical language ID for this accepted grammar allocation. Pure; the
    /// path and first line come from the owning file resource and admission of a
    /// language ID stays with Files.
    pub fn detect(&self, path: &Path, first_line: &str) -> String {
        self.snapshot.detect(path, first_line)
    }

    /// Name of the theme actually used, including the registry's fallback.
    pub fn theme_name(&self, appearance: &SyntaxAppearance) -> Option<String> {
        self.snapshot
            .theme(appearance.dark, appearance.theme.as_deref())
            .0
            .name
            .clone()
    }

    /// The accepted theme's canvas color, resolved with the same missing-ID
    /// fallback as token projection. Read-only previews need an honest light or
    /// dark canvas even when the surrounding application has the opposite mode.
    pub fn theme_background(
        &self,
        appearance: &SyntaxAppearance,
    ) -> Option<crate::highlight::Rgba> {
        let (theme, _) = self
            .snapshot
            .theme(appearance.dark, appearance.theme.as_deref());
        theme
            .settings
            .background
            .map(|color| crate::highlight::Rgba {
                r: color.r,
                g: color.g,
                b: color.b,
                a: color.a,
            })
    }

    /// Theme projection only; the caller must have validated the acceptance
    /// against a live binding first ([`crate::service::SyntaxBinding::paint`] is
    /// that gate).
    pub(super) fn project(
        &self,
        accepted: &AcceptedHighlight,
        appearance: &SyntaxAppearance,
        range: &Range<usize>,
    ) -> Highlight {
        crate::highlight::project(
            &accepted.document,
            &self.snapshot,
            appearance.dark,
            appearance.theme.as_deref(),
            range,
        )
    }
}

/// What the service can say about the accepted catalog right now. A busy
/// mailbox and a bootstrap that has not published yet are both `Pending`, never
/// terminal: a consumer must keep its request pending instead of reporting the
/// range current.
#[derive(Clone)]
pub enum CatalogRead {
    Ready(CatalogSnapshot),
    Pending,
    Unavailable,
}

/// The theme selection a paint uses. Settings owns the persisted choice; the
/// adapter only resolves it against accepted resources.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyntaxAppearance {
    pub dark: bool,
    pub theme: Option<String>,
}

/// The grammar allocation/revision of exactly `snapshot`.
pub(super) fn generation(snapshot: &Snapshot) -> SyntaxGeneration {
    SyntaxGeneration {
        revision: snapshot.syntax_revision,
        allocation: Arc::as_ptr(&snapshot.syntaxes) as usize,
    }
}
