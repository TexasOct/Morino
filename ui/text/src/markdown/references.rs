//! Shared typed targets from the maintained whole-document Definition walk.
use std::collections::BTreeMap;

use ::markdown::mdast::Definition;
use nsh_core::element::SharedString;

pub(super) mod flow;
#[cfg(test)]
mod tests;

fn canonical_label(label: &str) -> String {
    label
        .split([' ', '\t', '\r', '\n'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
        .to_lowercase()
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct ReferenceTarget {
    pub(super) url: SharedString,
    pub(super) title: Option<SharedString>,
}

/// Raw fragments and typed targets come from the same full-document mdast walk.
/// Identifiers are already normalized by markdown-rs. Traversal keeps the first
/// definition, including definitions nested in lists or quotes.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(super) struct DocumentDefinitions {
    fragments: BTreeMap<usize, String>,
    targets: BTreeMap<String, ReferenceTarget>,
    labels: BTreeMap<String, ReferenceTarget>,
}

impl DocumentDefinitions {
    pub(super) fn insert(&mut self, offset: usize, source: String, definition: &Definition) {
        self.fragments.insert(offset, source);
        let target = ReferenceTarget {
            url: definition.url.clone().into(),
            title: definition.title.clone().map(Into::into),
        };
        if let Some(label) = &definition.label {
            self.labels
                .entry(canonical_label(label))
                .or_insert_with(|| target.clone());
        }
        self.targets
            .entry(definition.identifier.clone())
            .or_insert_with(|| ReferenceTarget {
                url: definition.url.clone().into(),
                title: definition.title.clone().map(Into::into),
            });
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &String> {
        self.fragments.values()
    }

    pub(super) fn target_label(&self, label: &str) -> Option<&ReferenceTarget> {
        self.labels.get(&canonical_label(label))
    }

    pub(super) fn target(&self, identifier: &str) -> Option<&ReferenceTarget> {
        self.targets.get(identifier)
    }
}
