//! A second disclosure level over canonical rows. Children keep their original
//! identities and prepared payloads, and expanded chains remain virtual list items.
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use super::presentation::{DisplayBody, DisplayKey, DisplayRow, InformationKind};
use crate::domain::session::message::MessageRole;

mod summary;

#[derive(Default)]
#[non_exhaustive]
pub struct ActivityGroups {
    pub rows: Vec<DisplayRow>,
    pub revision: u64,
    pub headers: HashMap<DisplayKey, Group>,
    pub hidden: HashSet<DisplayKey>,
    locations: Vec<Vec<usize>>,
}

#[non_exhaustive]
pub struct Group {
    pub range: Range<usize>,
    pub(super) summary: summary::Summary,
    pub children: Vec<DisplayRow>,
    /// Logical source anchor. NSH owns measured viewport and scroll offsets.
    pub anchor: Option<ReadingAnchor>,
    errors: HashSet<usize>,
}

impl Group {
    pub fn summary(&self, locale: &super::locale::SessionLocale) -> String {
        self.summary.text(locale)
    }

    pub fn is_active(&self) -> bool {
        self.summary.is_active()
    }

    /// Failed or errored children currently folded into this chain.
    pub fn error_count(&self) -> u32 {
        u32::try_from(self.errors.len()).unwrap_or(u32::MAX)
    }

    pub fn operations_label(&self, locale: &super::locale::SessionLocale) -> String {
        use crate::i18n::message::{MessageId, UiValue};
        locale.tr(
            MessageId::SessionOperationsCount,
            &[(
                "count",
                UiValue::Unsigned(
                    self.children
                        .iter()
                        .filter(|row| summary::is_operation(row))
                        .count() as u64,
                ),
            )],
        )
    }
}

impl ActivityGroups {
    pub(crate) fn is_header(key: DisplayKey) -> bool {
        key.0 & (1 << 63) != 0
    }

    fn key(row: &DisplayRow) -> DisplayKey {
        // Canonical keys are allocated monotonically from zero. Reserve the
        // upper half for group headers, independently of child disclosures.
        debug_assert!(!Self::is_header(row.key));
        DisplayKey(row.key.0 | (1 << 63))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn parent(&self, canonical: usize) -> Option<DisplayKey> {
        self.headers
            .iter()
            .find(|(_, group)| group.range.contains(&canonical))
            .map(|(key, _)| *key)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn location(&self, canonical: usize) -> Option<usize> {
        self.locations.get(canonical)?.last().copied()
    }

    pub fn rebuild(
        &mut self,
        canonical: &[DisplayRow],
        expanded: impl Fn(DisplayKey) -> bool,
    ) -> Vec<DisplayKey> {
        // Inserting a notice before an open chain can change its first child.
        // Keep that chain open through surviving source ownership, so a paused
        // Output is not suddenly hidden by the new header identity.
        let open_sources = self
            .rows
            .iter()
            .filter(|row| Self::is_header(row.key) && expanded(row.key))
            .flat_map(|row| row.sources.iter().map(|source| source.key))
            .collect::<HashSet<_>>();
        let mut inherited = Vec::new();
        self.rows.clear();
        let mut old_groups = std::mem::take(&mut self.headers);
        let surviving_keys = canonical.iter().map(|row| row.key).collect::<HashSet<_>>();
        self.hidden.clear();
        self.locations = vec![Vec::new(); canonical.len()];
        // Process notices and suppressed records join the surrounding work. All
        // body prose and user content stay outside groups regardless of producer
        // or final-answer phase. Compaction and turn-fatal failures are reading
        // boundaries: they render as first-level items and split the chain before
        // and after them. Recoverable tool failures stay children of the chain.
        let eligible = |row: &DisplayRow| {
            !row.sources.iter().any(|source| source.user)
                && matches!(&row.body,
            DisplayBody::Information(info) if !matches!(info.kind,
                InformationKind::Compaction
                    | InformationKind::MessageError
                    | InformationKind::Notice(
                        crate::domain::session::message::ExtensionNotificationLevel::Error)
                    | InformationKind::Message(
                        MessageRole::User | MessageRole::Assistant | MessageRole::CompactionSummary)))
        };
        let mut index = 0;
        while index < canonical.len() {
            if !eligible(&canonical[index]) {
                self.locations[index].push(self.rows.len());
                self.rows.push(canonical[index].clone());
                index += 1;
                continue;
            }
            let start = index;
            index += 1;
            while index < canonical.len() && eligible(&canonical[index]) {
                index += 1;
            }
            let key = Self::key(&canonical[start]);
            let mut summary = summary::Summary::default();
            for (child, row) in canonical.iter().enumerate().take(index).skip(start) {
                summary.update(child, row);
            }
            let errors = (start..index)
                .filter(|index| failed(&canonical[*index]))
                .collect::<HashSet<_>>();
            let mut header = canonical[index - 1].clone();
            header.key = key;
            header.sources = canonical[start..index]
                .iter()
                .flat_map(|row| row.sources.iter().cloned())
                .collect();
            if let DisplayBody::Information(info) = &mut header.body {
                info.error = !errors.is_empty();
                info.expandable = true;
            }
            let header_index = self.rows.len();
            let open =
                expanded(key) || header.sources.iter().any(|s| open_sources.contains(&s.key));
            if open && !expanded(key) {
                inherited.push(key);
            }
            self.rows.push(header);
            for (child, row) in canonical.iter().enumerate().take(index).skip(start) {
                self.locations[child].push(header_index);
                if !open {
                    self.hidden.insert(row.key);
                }
            }
            let children = canonical[start..index].to_vec();
            let child_keys = children.iter().map(|row| row.key).collect::<HashSet<_>>();
            // A split chain transfers its logical reader only to the chain
            // containing that row. Mounted NSH lists retain their own geometry.
            let previous_key = old_groups
                .iter()
                .find_map(|(old_key, group)| {
                    group
                        .anchor
                        .is_some_and(|anchor| child_keys.contains(&anchor.row))
                        .then_some(*old_key)
                })
                .or_else(|| {
                    old_groups
                        .get(&key)
                        .filter(|group| {
                            group
                                .anchor
                                .is_none_or(|anchor| !surviving_keys.contains(&anchor.row))
                        })
                        .map(|_| key)
                });
            let previous = previous_key.and_then(|key| old_groups.remove(&key));
            let anchor = previous.as_ref().and_then(|previous| {
                previous
                    .anchor
                    .and_then(|anchor| restore_anchor(&previous.children, &children, anchor))
            });
            self.headers.insert(
                key,
                Group {
                    range: start..index,
                    summary,
                    children,
                    anchor,
                    errors,
                },
            );
        }
        self.revision = self.revision.wrapping_add(1);
        inherited
    }

    /// Token/state updates touch only affected children and their header. No
    /// history traversal, regrouping, parsing or payload preparation here.
    pub fn refresh(&mut self, canonical: &[DisplayRow], changed: &[usize]) -> Vec<usize> {
        let mut dirty = HashSet::new();
        for &child in changed {
            for &visible in &self.locations[child] {
                let row = &mut self.rows[visible];
                if let Some(group) = self.headers.get_mut(&row.key) {
                    group.summary.update(child, &canonical[child]);
                    let nested = child - group.range.start;
                    group.children[nested] = canonical[child].clone();
                    if failed(&canonical[child]) {
                        group.errors.insert(child);
                    } else {
                        group.errors.remove(&child);
                    }
                    row.body = canonical[group.range.end - 1].body.clone();
                    if let DisplayBody::Information(info) = &mut row.body {
                        info.error = !group.errors.is_empty();
                        info.expandable = true;
                    }
                } else {
                    *row = canonical[child].clone();
                }
                dirty.insert(visible);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        dirty.into_iter().collect()
    }
}

fn failed(row: &DisplayRow) -> bool {
    matches!(&row.body, DisplayBody::Information(info)
        if info.error || info.state == Some(crate::domain::ActivityState::Failed))
}

/// Reading identity passed to and from the native scroll adapter, not a
/// replacement for the native list's measurements or mutable viewport state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReadingAnchor {
    pub row: DisplayKey,
    pub source: Option<super::presentation::SourceKey>,
    pub offset: f32,
}

fn restore_anchor(
    old: &[DisplayRow],
    new: &[DisplayRow],
    anchor: ReadingAnchor,
) -> Option<ReadingAnchor> {
    let at = old.iter().position(|row| row.key == anchor.row)?;
    let row = &old[at];
    if let Some(exact) = new.iter().find(|candidate| {
        candidate.key == row.key
            && (ActivityGroups::is_header(row.key)
                || (candidate.sources.len() == row.sources.len()
                    && candidate
                        .sources
                        .iter()
                        .zip(&row.sources)
                        .all(|(a, b)| a.key == b.key && a.block_index == b.block_index)))
    }) {
        return Some(ReadingAnchor {
            row: exact.key,
            ..anchor
        });
    }
    let intended = anchor
        .source
        .or_else(|| row.sources.first().map(|source| source.key));
    if let Some(row) = intended.and_then(|source| {
        new.iter()
            .rfind(|row| row.sources.iter().any(|s| s.key == source))
    }) {
        return Some(ReadingAnchor {
            row: row.key,
            source: intended,
            offset: 0.0,
        });
    }
    for neighbor in old.iter().skip(at + 1).chain(old[..at].iter().rev()) {
        if let Some(row) = new.iter().rfind(|row| {
            row.sources
                .iter()
                .any(|source| neighbor.sources.iter().any(|old| old.key == source.key))
        }) {
            return Some(ReadingAnchor {
                row: row.key,
                source: row.sources.first().map(|source| source.key),
                offset: 0.0,
            });
        }
    }
    None
}
