//! One-shot naming consumes trusted service acceptance, never transcript/title inference.
use morino_api::identity::{SessionKey, WorkspaceKey};
use morino_domain::{
    session::{SessionAutoName, SessionAutoNameProvenance},
    workspace::{
        ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance, WorkspaceNaming,
    },
};
use unicode_segmentation::UnicodeSegmentation;

use super::{BackendState, BackendStateError, MAX_NAME_BYTES, valid_session_title};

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

/// Sanitize a HostAgent-generated session title: strip surrounding code fences
/// and matching quote pairs, select the first non-empty non-fence line, and
/// enforce `valid_session_title` plus the 32-grapheme limit.
pub fn sanitize_host_agent_title(raw: &str) -> Option<String> {
    let mut trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix("```") {
        let mut lines = after_open.lines();
        // Skip the opening fence line (which may carry a language tag).
        let _ = lines.next();
        let inner = lines
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("```"))?;
        trimmed = inner;
    } else {
        trimmed = trimmed
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("```"))?;
    }
    let mut cleaned = trimmed;
    loop {
        let next = strip_matching_quotes(cleaned).trim();
        if next == cleaned {
            break;
        }
        cleaned = next;
    }
    if !valid_session_title(cleaned) || cleaned.graphemes(true).count() > 32 {
        return None;
    }
    Some(cleaned.to_owned())
}

fn strip_matching_quotes(text: &str) -> &str {
    const PAIRS: &[(char, char)] = &[
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('\u{201c}', '\u{201d}'),
        ('\u{2018}', '\u{2019}'),
        ('\u{300c}', '\u{300d}'),
        ('\u{300a}', '\u{300b}'),
    ];
    for &(open, close) in PAIRS {
        if let Some(inner) = text.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
            return inner;
        }
    }
    text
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionAutoNameOutcome {
    Applied {
        session_name: String,
        workspace_inherited: bool,
    },
    SkippedStaleMembership,
    SkippedUserTitle,
    SkippedAlreadySettled,
    InvalidName,
}

impl BackendState {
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
                name: "New workspace".to_owned(),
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
        let name = match workspace_user_text_candidate(&accepted.text) {
            WorkspaceUserTextCandidate::Empty => {
                return Ok(WorkspaceAutoNameOutcome::DeferredEmpty);
            }
            WorkspaceUserTextCandidate::Unrepresentable => {
                return Ok(WorkspaceAutoNameOutcome::DeferredUnrepresentable);
            }
            WorkspaceUserTextCandidate::Name(name) => name,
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

    /// Persist a session's automatic name and, when its owning workspace is
    /// still an unsettled placeholder, inherit it atomically in the same
    /// naming shard mutation.
    pub fn settle_session_auto_name(
        &mut self,
        session: &SessionKey,
        membership_epoch: u64,
        name: String,
        provenance: SessionAutoNameProvenance,
    ) -> Result<SessionAutoNameOutcome, BackendStateError> {
        self.validate()?;
        let workspace_id = &session.workspace.workspace;
        if session.workspace.backend != self.backend_id
            || membership_epoch == 0
            || self.session_owner(&session.session) != Some(workspace_id)
            || self.session_epochs.get(&session.session).copied() != Some(membership_epoch)
        {
            return Ok(SessionAutoNameOutcome::SkippedStaleMembership);
        }
        if self.session_titles.contains_key(&session.session) {
            return Ok(SessionAutoNameOutcome::SkippedUserTitle);
        }
        if self.session_auto_names.contains_key(&session.session) {
            return Ok(SessionAutoNameOutcome::SkippedAlreadySettled);
        }
        if !valid_session_title(&name) {
            return Ok(SessionAutoNameOutcome::InvalidName);
        }
        let name = name.trim().to_owned();
        self.mutate(|candidate| {
            candidate.session_auto_names.insert(
                session.session.clone(),
                SessionAutoName {
                    name: name.clone(),
                    provenance,
                },
            );
            let current_naming = &candidate.workspace_naming[workspace_id];
            let workspace_inherited = current_naming.provenance
                == WorkspaceNameProvenance::Placeholder
                && !current_naming.auto_name_settled;
            if workspace_inherited {
                let naming = WorkspaceNaming {
                    provenance: WorkspaceNameProvenance::FirstSessionName,
                    revision: current_naming
                        .revision
                        .checked_add(1)
                        .ok_or(BackendStateError::RevisionExhausted)?,
                    auto_name_settled: true,
                };
                candidate.workspaces.get_mut(workspace_id).unwrap().name = name.clone();
                candidate
                    .workspace_naming
                    .insert(workspace_id.clone(), naming);
            }
            Ok(SessionAutoNameOutcome::Applied {
                session_name: name,
                workspace_inherited,
            })
        })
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

    #[test]
    fn sanitize_host_agent_title_cleans_fences_quotes_and_enforces_limits() {
        assert_eq!(
            sanitize_host_agent_title("  Fix login redirect  "),
            Some("Fix login redirect".into())
        );
        assert_eq!(
            sanitize_host_agent_title("```text\n\"会话命名改造\"\n额外说明\n```"),
            Some("会话命名改造".into())
        );
        assert_eq!(
            sanitize_host_agent_title("「‘Refactor parser’」"),
            Some("Refactor parser".into())
        );
        assert_eq!(
            sanitize_host_agent_title("\n\nTitle Line\nSecond line"),
            Some("Title Line".into())
        );
        assert_eq!(sanitize_host_agent_title("   \n\t  "), None);
        assert_eq!(sanitize_host_agent_title("```\n```"), None);
        assert_eq!(sanitize_host_agent_title("\"   \""), None);
        assert_eq!(sanitize_host_agent_title("Bad\tControl"), None);
        assert_eq!(sanitize_host_agent_title(&"a".repeat(33)), None);
        assert_eq!(
            sanitize_host_agent_title(&"a".repeat(32)),
            Some("a".repeat(32))
        );
        assert_eq!(
            sanitize_host_agent_title(&format!("a{}", "\u{301}".repeat(260))),
            None
        );
    }
}
