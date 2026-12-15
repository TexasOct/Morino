//! One-shot naming consumes trusted service acceptance, never transcript/title inference.
use octarium_api::identity::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{
    ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance, WorkspaceNaming,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{BackendStateError, BackendStateV3, MAX_NAME_BYTES};

/// Local service-to-store seam, deliberately not serializable or a client command.
/// The caller must prove native-accepted user text (not transport Delivered) for
/// this exact session/run before constructing it. This value does not itself
/// authenticate acceptance; membership/epoch validation only prevents misrouting.
#[derive(Clone, Debug)]
pub struct AcceptedWorkspaceUserText {
    pub workspace: WorkspaceKey,
    pub session: SessionKey,
    pub membership_epoch: u64,
    pub text: String,
}

/// Bounded semantic evidence derived from the original user input, not a title.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceUserTextCandidate {
    Empty,
    Unrepresentable,
    Name(String),
}

/// Shared reduction for service custody and the durable reducer. Whole trailing
/// graphemes are removed before custody so reducing the candidate is idempotent.
pub fn workspace_user_text_candidate(text: &str) -> WorkspaceUserTextCandidate {
    let normalized = normalized_text(text);
    if normalized.is_empty() {
        return WorkspaceUserTextCandidate::Empty;
    }
    let bounded = bounded_graphemes(&normalized, 32, MAX_NAME_BYTES);
    let name = trim_end_whole_graphemes(&bounded);
    if name.is_empty() {
        WorkspaceUserTextCandidate::Unrepresentable
    } else {
        WorkspaceUserTextCandidate::Name(name.to_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceAutoNameOutcome {
    Applied {
        name: String,
        naming: WorkspaceNaming,
    },
    SkippedStaleMembership,
    SkippedSettled,
    DeferredEmpty,
    DeferredUnrepresentable,
}

impl BackendStateV3 {
    /// Allocate and register a project-local placeholder in the same mutation.
    pub fn allocate_placeholder_workspace(
        &mut self,
        project: &ProjectId,
    ) -> Result<WorkspaceDefinition, BackendStateError> {
        self.mutate(|candidate| {
            if !candidate.projects.contains_key(project) {
                return Err(BackendStateError::InvalidProject);
            }
            candidate.require_active_project(project)?;
            let definition = WorkspaceDefinition {
                id: WorkspaceId::new(),
                project_id: project.clone(),
                checkout: None,
                name: candidate
                    .available_name(project, None, "New workspace")
                    .unwrap(),
                session_ids: Vec::new(),
            };
            candidate.workspace_naming.insert(
                definition.id.clone(),
                WorkspaceNaming {
                    provenance: WorkspaceNameProvenance::Placeholder,
                    revision: candidate
                        .revision
                        .checked_add(1)
                        .ok_or(BackendStateError::RevisionExhausted)?,
                    auto_name_settled: false,
                },
            );
            candidate
                .workspaces
                .insert(definition.id.clone(), definition.clone());
            Ok(definition)
        })
    }

    /// First admitted qualified text wins. No naming snapshot/global revision CAS
    /// is needed: current settled metadata is tested inside the atomic mutation.
    pub fn apply_accepted_workspace_user_text(
        &mut self,
        accepted: &AcceptedWorkspaceUserText,
    ) -> Result<WorkspaceAutoNameOutcome, BackendStateError> {
        self.validate()?;
        let id = &accepted.workspace.workspace;
        if accepted.workspace.backend != self.backend_id
            || accepted.session.workspace != accepted.workspace
            || self.session_owner(&accepted.session.session) != Some(id)
            || self.session_epochs.get(&accepted.session.session).copied()
                != Some(accepted.membership_epoch)
        {
            return Ok(WorkspaceAutoNameOutcome::SkippedStaleMembership);
        }
        if self.workspace_naming[id].auto_name_settled {
            return Ok(WorkspaceAutoNameOutcome::SkippedSettled);
        }
        let base = match workspace_user_text_candidate(&accepted.text) {
            WorkspaceUserTextCandidate::Empty => {
                return Ok(WorkspaceAutoNameOutcome::DeferredEmpty);
            }
            WorkspaceUserTextCandidate::Unrepresentable => {
                return Ok(WorkspaceAutoNameOutcome::DeferredUnrepresentable);
            }
            WorkspaceUserTextCandidate::Name(base) => base,
        };
        let Some(name) = self.available_name(&self.workspaces[id].project_id, Some(id), &base)
        else {
            return Ok(WorkspaceAutoNameOutcome::DeferredUnrepresentable);
        };
        self.mutate(|candidate| {
            let naming = WorkspaceNaming {
                provenance: WorkspaceNameProvenance::FirstUserText,
                revision: candidate.workspace_naming[id]
                    .revision
                    .checked_add(1)
                    .ok_or(BackendStateError::RevisionExhausted)?,
                auto_name_settled: true,
            };
            candidate.workspaces.get_mut(id).unwrap().name = name.clone();
            candidate
                .workspace_naming
                .insert(id.clone(), naming.clone());
            Ok(WorkspaceAutoNameOutcome::Applied { name, naming })
        })
    }

    pub(super) fn available_name(
        &self,
        project: &ProjectId,
        exclude: Option<&WorkspaceId>,
        base: &str,
    ) -> Option<String> {
        // Registry cardinality bounds the number of occupied suffixes.
        for number in 1..=self.workspaces.len() + 2 {
            let suffix = if number == 1 {
                String::new()
            } else {
                format!(" {number}")
            };
            let prefix = bounded_graphemes(base, usize::MAX, MAX_NAME_BYTES - suffix.len());
            let prefix = trim_end_whole_graphemes(&prefix);
            if prefix.is_empty() {
                return None;
            }
            let name = format!("{prefix}{suffix}");
            if !self.workspaces.values().any(|workspace| {
                Some(&workspace.id) != exclude
                    && &workspace.project_id == project
                    && workspace.name.to_lowercase() == name.to_lowercase()
            }) {
                return Some(name);
            }
        }
        unreachable!("more candidate names than registry entries")
    }
}

fn normalized_text(text: &str) -> String {
    let mut normalized = String::new();
    let mut separator = false;
    for character in text.chars() {
        if character.is_control() || character.is_whitespace() {
            separator = !normalized.is_empty();
        } else {
            if separator {
                normalized.push(' ');
            }
            separator = false;
            normalized.push(character);
        }
    }
    normalized
}

// Character-level trimming can bisect a Prepend + SPACE grapheme. Drop any
// grapheme that crosses the trim boundary rather than retain its partial prefix.
fn trim_end_whole_graphemes(text: &str) -> &str {
    let end = text
        .grapheme_indices(true)
        .rfind(|(_, grapheme)| {
            grapheme
                .chars()
                .last()
                .is_some_and(|character| !character.is_whitespace())
        })
        .map_or(0, |(start, grapheme)| start + grapheme.len());
    &text[..end]
}

fn bounded_graphemes(text: &str, count: usize, bytes: usize) -> String {
    let mut end = 0;
    for grapheme in text.graphemes(true).take(count) {
        if end + grapheme.len() > bytes {
            break;
        }
        end += grapheme.len();
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_user_text_candidate_preserves_existing_reduction_and_is_idempotent() {
        for text in [
            "\n alpha\t beta  ".to_owned(),
            "👩‍👩‍👧‍👧".repeat(40),
            format!("{}\u{600} ", "a".repeat(31)),
            format!("{} x", "a".repeat(31)),
        ] {
            let old = bounded_graphemes(&normalized_text(&text), 32, MAX_NAME_BYTES);
            let expected = trim_end_whole_graphemes(&old);
            let WorkspaceUserTextCandidate::Name(candidate) = workspace_user_text_candidate(&text)
            else {
                panic!("representable");
            };
            assert_eq!(candidate, expected);
            assert!(candidate.len() <= MAX_NAME_BYTES);
            assert_eq!(
                workspace_user_text_candidate(&candidate),
                WorkspaceUserTextCandidate::Name(candidate.clone())
            );
            for suffix_bytes in 0..12 {
                let old_collision =
                    bounded_graphemes(&old, usize::MAX, MAX_NAME_BYTES - suffix_bytes);
                let candidate_collision =
                    bounded_graphemes(&candidate, usize::MAX, MAX_NAME_BYTES - suffix_bytes);
                assert_eq!(
                    trim_end_whole_graphemes(&old_collision),
                    trim_end_whole_graphemes(&candidate_collision)
                );
            }
        }
        assert_eq!(
            workspace_user_text_candidate("\n \t"),
            WorkspaceUserTextCandidate::Empty
        );
        assert_eq!(
            workspace_user_text_candidate(&format!("a{}", "\u{301}".repeat(300))),
            WorkspaceUserTextCandidate::Unrepresentable
        );
    }
}
