//! Accepted resource catalogs, independent syntax/theme revisions and the
//! candidate acceptance that swaps them. Reads are bounded and happen on the
//! worker; this module owns only the accepted state and its transitions.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use octarium_sync::RwLockExt;
use syntect::{highlighting::Theme, parsing::SyntaxSet};

mod build;
mod catalog;
mod io;
#[cfg(test)]
mod tests;

pub use self::catalog::{
    LanguageInfo, ResourceDiagnostic, ResourceKind, ResourceStatus, Snapshot, ThemeInfo,
};
pub(crate) use self::io::import_file;
use self::{
    build::{build_syntaxes, build_themes},
    io::discover,
};

type Sources = BTreeMap<PathBuf, String>;
struct Accepted {
    snapshot: Arc<Snapshot>,
    syntax_sources: Option<Sources>,
    theme_sources: Option<Sources>,
    diagnostics: Vec<ResourceDiagnostic>,
}

/// Cheap thread-safe handle. Candidate I/O/parsing is explicitly background work;
/// acceptance swaps an Arc and is safe on the foreground thread.
#[derive(Clone)]
pub struct ResourceRegistry(Arc<RwLock<Accepted>>);

pub struct ReloadCandidate {
    base: (u64, u64),
    syntax: Option<Result<Arc<SyntaxSet>, String>>,
    themes: Option<Result<BTreeMap<String, Arc<Theme>>, String>>,
    syntax_sources: Option<Sources>,
    theme_sources: Option<Sources>,
    diagnostics: Vec<ResourceDiagnostic>,
}

impl ResourceRegistry {
    /// Call on a background executor at startup, then construct SyntaxResources.
    pub fn bundled() -> Result<Self, String> {
        let syntaxes = build_syntaxes(&Sources::new())?;
        let themes = build_themes(&Sources::new())?;
        Ok(Self(Arc::new(RwLock::new(Accepted {
            snapshot: Arc::new(Snapshot {
                syntaxes: Arc::new(syntaxes),
                themes,
                syntax_revision: 1,
                theme_revision: 1,
            }),
            // Bundled resources were already built from this empty user-source
            // baseline. A missing/empty import directory is not a new revision.
            syntax_sources: Some(Sources::new()),
            theme_sources: Some(Sources::new()),
            diagnostics: Vec::new(),
        }))))
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.0.read_or_recover().snapshot.clone()
    }

    pub fn status(&self) -> ResourceStatus {
        let state = self.0.read_or_recover();
        ResourceStatus {
            syntax_revision: state.snapshot.syntax_revision,
            theme_revision: state.snapshot.theme_revision,
            diagnostics: state.diagnostics.clone(),
        }
    }

    /// Observe accepted parser/theme allocations without exposing mutable state.
    #[cfg(test)]
    pub fn accepted_resource_identity(&self) -> Vec<usize> {
        let snapshot = self.snapshot();
        std::iter::once(Arc::as_ptr(&snapshot.syntaxes) as usize)
            .chain(
                snapshot
                    .themes
                    .values()
                    .map(|theme| Arc::as_ptr(theme) as usize),
            )
            .collect()
    }

    pub fn languages(&self) -> Vec<LanguageInfo> {
        let snapshot = self.snapshot();
        let mut by_id = BTreeMap::new();
        for syntax in snapshot.syntaxes.syntaxes().iter().filter(|s| !s.hidden) {
            let id = syntax.scope.to_string();
            by_id.insert(
                id.clone(),
                LanguageInfo {
                    id,
                    name: syntax.name.clone(),
                    extensions: syntax.file_extensions.clone(),
                },
            );
        }
        let mut languages: Vec<_> = by_id.into_values().collect();
        languages.push(LanguageInfo {
            id: "source.jsx".into(),
            name: "JavaScript (JSX)".into(),
            extensions: vec!["jsx".into()],
        });
        languages.sort_by(|a, b| a.name.cmp(&b.name));
        languages
    }

    pub fn themes(&self) -> Vec<ThemeInfo> {
        self.snapshot()
            .themes
            .iter()
            .map(|(id, theme)| ThemeInfo {
                id: id.clone(),
                name: theme.name.clone().unwrap_or_else(|| id.clone()),
            })
            .collect()
    }

    /// Does no I/O. The path is supplied by the existing canonical file owner.
    pub fn detect(&self, path: &Path, first_line: &str) -> String {
        self.snapshot().detect(path, first_line)
    }

    pub fn prepare_reload(&self, directory: &Path, force: bool) -> ReloadCandidate {
        let state = self.0.read_or_recover();
        let base = (
            state.snapshot.syntax_revision,
            state.snapshot.theme_revision,
        );
        let old_syntax = state.syntax_sources.clone();
        let old_themes = state.theme_sources.clone();
        let retry_syntax = force
            && state
                .diagnostics
                .iter()
                .any(|d| d.kind == ResourceKind::Syntax);
        let retry_themes = force
            && state
                .diagnostics
                .iter()
                .any(|d| d.kind == ResourceKind::Theme);
        drop(state);
        let mut candidate = ReloadCandidate {
            base,
            syntax: None,
            themes: None,
            syntax_sources: None,
            theme_sources: None,
            diagnostics: Vec::new(),
        };
        let (syntax_sources, theme_sources) = match discover(directory) {
            Ok(sources) => sources,
            Err(error) => {
                candidate.diagnostics.push(ResourceDiagnostic {
                    kind: ResourceKind::Directory,
                    path: Some(directory.to_owned()),
                    message: error,
                });
                return candidate;
            }
        };
        if retry_syntax || old_syntax.as_ref() != Some(&syntax_sources) {
            candidate.syntax = Some(build_syntaxes(&syntax_sources).map(Arc::new));
            candidate.syntax_sources = Some(syntax_sources);
        }
        if retry_themes || old_themes.as_ref() != Some(&theme_sources) {
            candidate.themes = Some(build_themes(&theme_sources));
            candidate.theme_sources = Some(theme_sources);
        }
        candidate
    }

    /// Reject candidates prepared against replaced resources. Each resource kind
    /// adopts independently; an invalid syntax cannot suppress a valid theme.
    pub fn accept(&self, candidate: ReloadCandidate) -> bool {
        let mut state = self.0.write_or_recover();
        let old = state.snapshot.clone();
        if candidate.base != (old.syntax_revision, old.theme_revision) {
            return false;
        }
        let mut diagnostics = state.diagnostics.clone();
        diagnostics.retain(|d| d.kind != ResourceKind::Directory);
        diagnostics.extend(candidate.diagnostics);
        let mut syntaxes = old.syntaxes.clone();
        let mut themes = old.themes.clone();
        let mut syntax_revision = old.syntax_revision;
        let mut theme_revision = old.theme_revision;
        if let Some(result) = candidate.syntax {
            diagnostics.retain(|d| d.kind != ResourceKind::Syntax);
            state.syntax_sources = candidate.syntax_sources;
            match result {
                Ok(set) => {
                    syntaxes = set;
                    syntax_revision += 1;
                }
                Err(message) => diagnostics.push(ResourceDiagnostic {
                    kind: ResourceKind::Syntax,
                    path: None,
                    message,
                }),
            }
        }
        if let Some(result) = candidate.themes {
            diagnostics.retain(|d| d.kind != ResourceKind::Theme);
            state.theme_sources = candidate.theme_sources;
            match result {
                Ok(set) => {
                    themes = set;
                    theme_revision += 1;
                }
                Err(message) => diagnostics.push(ResourceDiagnostic {
                    kind: ResourceKind::Theme,
                    path: None,
                    message,
                }),
            }
        }
        let changed = syntax_revision != old.syntax_revision
            || theme_revision != old.theme_revision
            || diagnostics != state.diagnostics;
        state.snapshot = Arc::new(Snapshot {
            syntaxes,
            themes,
            syntax_revision,
            theme_revision,
        });
        state.diagnostics = diagnostics;
        changed
    }
}
