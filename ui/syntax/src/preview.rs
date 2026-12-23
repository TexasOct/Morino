//! Fixed source, live accepted scopes and theme-only reprojection. No parsing
//! or resource IO runs on the UI thread.
use std::path::Path;

use crate::{
    highlight::{Rgba, TextStyle},
    parsing::SourceText,
    service::{
        AcceptedUpdate, CatalogSnapshot, SourceKey, SyntaxAppearance, SyntaxBinding, SyntaxService,
    },
};

pub const SOURCE: &str = "// Syntax theme preview\nfn main() {\n    let message = \"Hello, Morino\";\n    let count = 42;\n    println!(\"{message}: {count}\");\n}\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: TextStyle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewPaint {
    pub runs: Vec<Run>,
    pub background: Option<Rgba>,
    pub diagnostic: Option<String>,
}

pub struct Preview {
    service: SyntaxService,
    binding: Option<SyntaxBinding>,
    language: Option<String>,
}

impl Preview {
    pub fn new(service: SyntaxService) -> Self {
        Self {
            service,
            binding: None,
            language: None,
        }
    }

    pub fn paint(
        &mut self,
        catalog: &CatalogSnapshot,
        appearances: &[SyntaxAppearance; 2],
    ) -> [PreviewPaint; 2] {
        let language = catalog.detect(
            Path::new("preview.rs"),
            SOURCE.lines().next().unwrap_or_default(),
        );
        if self.language.as_ref() != Some(&language) {
            self.binding = None;
            self.language = None;
            match self
                .service
                .open(SourceKey::new("settings:syntax-preview"), language.clone())
            {
                Ok(mut binding) => match binding.submit(SourceText::from(SOURCE)) {
                    Ok(_) => {
                        self.language = Some(language);
                        self.binding = Some(binding);
                    }
                    Err(error) => return self.failure(error.to_string()),
                },
                Err(error) => return self.failure(error.to_string()),
            }
        }
        let Some(binding) = self.binding.as_ref() else {
            return Default::default();
        };
        let accepted = binding
            .poll_current(Some(catalog.generation()))
            .and_then(|update| binding.accept(update, Some(catalog)).ok());
        let scopes = match accepted {
            Some(AcceptedUpdate::Scopes(scopes)) => scopes,
            Some(AcceptedUpdate::Failed(failure)) => return self.failure(failure.error),
            Some(AcceptedUpdate::WorkerLost(_)) => {
                return self.failure("Syntax preview worker stopped".into());
            }
            None => return Default::default(),
        };
        std::array::from_fn(|side| {
            let appearance = &appearances[side];
            match binding.paint(&scopes, catalog, appearance, 0..SOURCE.len()) {
                Ok(highlight) => PreviewPaint {
                    background: catalog.theme_background(appearance),
                    runs: highlight
                        .spans
                        .into_iter()
                        .map(|span| Run {
                            text: SOURCE[span.range].to_owned(),
                            style: span.style,
                        })
                        .collect(),
                    diagnostic: highlight.diagnostic,
                },
                Err(error) => PreviewPaint {
                    diagnostic: Some(error.to_string()),
                    ..Default::default()
                },
            }
        })
    }

    fn failure(&self, error: String) -> [PreviewPaint; 2] {
        std::array::from_fn(|_| PreviewPaint {
            diagnostic: Some(error.clone()),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        thread,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::service::CatalogRead;

    fn catalog(service: &SyntaxService) -> CatalogSnapshot {
        // Bootstrap links the real grammar closure on a worker; use the same
        // loaded-machine allowance as the service integration tests.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match service.catalog_state() {
                CatalogRead::Ready(catalog) => return catalog,
                CatalogRead::Unavailable => {
                    panic!("syntax bootstrap failed: {:?}", service.bootstrap_error())
                }
                CatalogRead::Pending => {}
            }
            assert!(Instant::now() < deadline, "syntax catalog did not publish");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn appearances(light: Option<String>, dark: Option<String>) -> [SyntaxAppearance; 2] {
        [
            SyntaxAppearance {
                dark: false,
                theme: light,
            },
            SyntaxAppearance {
                dark: true,
                theme: dark,
            },
        ]
    }

    fn painted(
        preview: &mut Preview,
        catalog: &CatalogSnapshot,
        themes: &[SyntaxAppearance; 2],
    ) -> [PreviewPaint; 2] {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let paint = preview.paint(catalog, themes);
            if paint.iter().all(|paint| !paint.runs.is_empty()) {
                return paint;
            }
            assert!(
                Instant::now() < deadline,
                "preview did not publish: {paint:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn accepted_theme_choices_drive_actual_preview_colors_without_reparsing_or_losing_source() {
        let directory = tempfile::tempdir().unwrap();
        let service = SyntaxService::start(directory.path().to_path_buf()).unwrap();
        let catalog = catalog(&service);
        let mut preview = Preview::new(service.clone());
        let default = painted(&mut preview, &catalog, &appearances(None, None));
        for paint in &default {
            assert_eq!(
                paint
                    .runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>(),
                SOURCE
            );
            assert!(paint.diagnostic.is_none());
        }
        assert_ne!(default[0].runs, default[1].runs);
        assert_ne!(default[0].background, default[1].background);
        let mut changed = false;
        for theme in catalog.themes() {
            let selected = painted(
                &mut preview,
                &catalog,
                &appearances(Some(theme.id.clone()), None),
            );
            assert_eq!(
                selected[1], default[1],
                "light selection must not change dark"
            );
            changed |= selected[0] != default[0];
        }
        assert!(
            changed,
            "accepted theme selection must change actual preview styling"
        );
        assert_eq!(
            service.live_bindings(),
            1,
            "theme changes reuse one parsed source"
        );
        let missing = painted(
            &mut preview,
            &catalog,
            &appearances(Some("removed-theme".into()), None),
        );
        assert!(
            missing[0]
                .diagnostic
                .as_deref()
                .unwrap()
                .contains("removed-theme")
        );
        assert_eq!(missing[0].runs, default[0].runs);
    }
}
