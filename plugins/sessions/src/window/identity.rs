//! The stable Surface address contains only the session key. A close also
//! captures the authority and observation that admitted the operation.
use morino_api::{ServiceId, SessionKey};
use morino_domain::session::subagents::observation::ObservationFreshness;
use morino_ui_surface::plugin::ResourceKey;
use serde::{Deserialize, Serialize};

use crate::{
    subagents::model::Row,
    surface::{SESSION_KIND, SUBAGENT_KIND},
};

/// The exact observation a session resource was admitted from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionIdentity {
    pub key: SessionKey,
    pub authority_request: u64,
    pub service: Option<ServiceId>,
    pub incarnation: Option<u64>,
    pub generation: Option<u64>,
    pub revision: u64,
}

/// The canonical tab key text for one session.
pub fn key_text(key: &SessionKey) -> String {
    serde_json::to_string(key).expect("session identity is serializable")
}

pub fn resource(key: &SessionKey) -> ResourceKey {
    ResourceKey::new(SESSION_KIND, key_text(key))
}

pub fn session(resource: &ResourceKey) -> Option<SessionKey> {
    if resource.kind != SESSION_KIND {
        return None;
    }
    serde_json::from_str(&resource.key).ok()
}

/// Stable identifier locating one subagent row inside a parent session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SubagentSelector {
    /// Unique child conversation; survives `node_id` rotation across reconnects.
    Child {
        owner_session_uuid: String,
        provider_id: String,
        run_id: String,
    },
    /// Exact observation node; disambiguates multi-step workflows sharing a `run_id`.
    Node {
        owner_session_uuid: String,
        provider_id: String,
        run_id: String,
        node_id: String,
    },
    /// Fallback selector for inventory-only rows without an observation target.
    Row { key: String },
}

/// Canonical tiling-panel identity for one subagent panel.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SubagentPanelKey {
    pub session: SessionKey,
    pub selector: SubagentSelector,
}

/// Serializes a subagent panel identity for `ResourceKey.key` and TSX bridge payloads.
pub fn subagent_key_text(key: &SubagentPanelKey) -> String {
    serde_json::to_string(key).expect("subagent panel identity is serializable")
}

/// Builds a `subagent:{...}` surface resource key.
pub fn subagent_resource(key: &SubagentPanelKey) -> ResourceKey {
    ResourceKey::new(SUBAGENT_KIND, subagent_key_text(key))
}

/// Parses a `subagent:{...}` surface resource key back into [`SubagentPanelKey`].
pub fn subagent(resource: &ResourceKey) -> Option<SubagentPanelKey> {
    if resource.kind != SUBAGENT_KIND {
        return None;
    }
    serde_json::from_str(&resource.key).ok()
}

/// Picks the most resilient selector for `row` relative to the current snapshot rows.
pub fn resolve_subagent_selector(rows: &[Row], row: &Row) -> SubagentSelector {
    let Some(target) = row.observation.as_ref() else {
        return SubagentSelector::Row {
            key: row.key.clone(),
        };
    };
    let same_child_count = rows
        .iter()
        .filter(|candidate| {
            candidate
                .observation
                .as_ref()
                .is_some_and(|obs| obs.identity.same_child(&target.identity))
        })
        .count();
    if same_child_count <= 1 {
        SubagentSelector::Child {
            owner_session_uuid: target.identity.owner_session_uuid.clone(),
            provider_id: target.identity.provider_id.clone(),
            run_id: target.identity.run_id.clone(),
        }
    } else {
        SubagentSelector::Node {
            owner_session_uuid: target.identity.owner_session_uuid.clone(),
            provider_id: target.identity.provider_id.clone(),
            run_id: target.identity.run_id.clone(),
            node_id: target.identity.node_id.clone(),
        }
    }
}

fn freshness_rank(freshness: Option<ObservationFreshness>) -> u8 {
    match freshness {
        Some(ObservationFreshness::Live) => 3,
        Some(ObservationFreshness::LastKnown) => 2,
        Some(ObservationFreshness::Disconnected) => 1,
        None => 0,
    }
}

/// Matches a [`SubagentSelector`] to the best current [`Row`].
pub fn match_subagent_row<'a>(rows: &'a [Row], selector: &SubagentSelector) -> Option<&'a Row> {
    match selector {
        SubagentSelector::Child {
            owner_session_uuid,
            provider_id,
            run_id,
        } => rows
            .iter()
            .filter(|row| {
                row.observation.as_ref().is_some_and(|obs| {
                    &obs.identity.owner_session_uuid == owner_session_uuid
                        && &obs.identity.provider_id == provider_id
                        && &obs.identity.run_id == run_id
                })
            })
            .max_by_key(|row| freshness_rank(row.freshness)),
        SubagentSelector::Node {
            owner_session_uuid,
            provider_id,
            run_id,
            node_id,
        } => {
            if let Some(exact) = rows.iter().find(|row| {
                row.observation.as_ref().is_some_and(|obs| {
                    &obs.identity.owner_session_uuid == owner_session_uuid
                        && &obs.identity.provider_id == provider_id
                        && &obs.identity.run_id == run_id
                        && &obs.identity.node_id == node_id
                })
            }) {
                return Some(exact);
            }
            let same_child: Vec<&Row> = rows
                .iter()
                .filter(|row| {
                    row.observation.as_ref().is_some_and(|obs| {
                        &obs.identity.owner_session_uuid == owner_session_uuid
                            && &obs.identity.provider_id == provider_id
                            && &obs.identity.run_id == run_id
                    })
                })
                .collect();
            (same_child.len() == 1).then(|| same_child[0])
        }
        SubagentSelector::Row { key } => rows.iter().find(|row| &row.key == key),
    }
}

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn session(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("project").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn identity(name: &str, revision: u64) -> SessionIdentity {
        SessionIdentity {
            key: session(name),
            authority_request: 7,
            service: None,
            incarnation: Some(1),
            generation: Some(2),
            revision,
        }
    }

    #[test]
    fn a_tab_round_trips_its_session_key() {
        let session_key = session("one");
        assert_eq!(super::session(&resource(&session_key)), Some(session_key));
    }

    #[test]
    fn a_resource_ignores_revision_for_close_ownership() {
        let first = identity("one", 3);
        let later = identity("one", 4);
        assert_eq!(resource(&first.key), resource(&later.key));
    }

    #[test]
    fn subagent_panel_key_round_trips_disambiguates_and_survives_node_rotation() {
        use morino_domain::session::subagents::{
            SubagentNodeKind, SubagentState,
            observation::{ObservationIdentity, ObservationTarget},
        };

        let make_row = |run_id: &str, node_id: &str, freshness: Option<ObservationFreshness>| Row {
            key: format!("k:{run_id}:{node_id}"),
            run: run_id.into(),
            child: Some(node_id.into()),
            label: "Child".into(),
            state: SubagentState::Running,
            kind: SubagentNodeKind::Step,
            activity: None,
            host: None,
            context: None,
            role: None,
            node_kind: Some(
                morino_domain::session::subagents::observation::ObservationNodeKind::Agent,
            ),
            steer_supported: false,
            updated_at: None,
            depth: 0,
            branch: false,
            observation: Some(ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: "owner".into(),
                    provider_id: "claude".into(),
                    run_id: run_id.into(),
                    node_id: node_id.into(),
                },
                epoch: "ep-1".into(),
            }),
            freshness,
            elapsed: None,
        };

        let unique_row = make_row("run-1", "node-a", Some(ObservationFreshness::Live));
        let selector = resolve_subagent_selector(std::slice::from_ref(&unique_row), &unique_row);
        assert!(matches!(selector, SubagentSelector::Child { .. }));

        let panel_key = SubagentPanelKey {
            session: session("parent"),
            selector: selector.clone(),
        };
        let res = subagent_resource(&panel_key);
        assert_eq!(res.kind, SUBAGENT_KIND);
        assert_eq!(subagent(&res), Some(panel_key));
        assert!(subagent(&resource(&session("parent"))).is_none());

        // Node rotation keeps matching Child selector and picks freshest row.
        let rotated = [
            make_row(
                "run-1",
                "node-old",
                Some(ObservationFreshness::Disconnected),
            ),
            make_row("run-1", "node-new", Some(ObservationFreshness::Live)),
        ];
        assert_eq!(
            match_subagent_row(&rotated, &selector).and_then(|r| r.child.as_deref()),
            Some("node-new")
        );

        // Multiple nodes with the same run_id resolve to exact Node selector.
        let wf_rows = [
            make_row("wf-1", "step-a", Some(ObservationFreshness::Live)),
            make_row("wf-1", "step-b", Some(ObservationFreshness::Live)),
        ];
        let step_sel = resolve_subagent_selector(&wf_rows, &wf_rows[1]);
        assert!(matches!(step_sel, SubagentSelector::Node { .. }));
        assert_eq!(
            match_subagent_row(&wf_rows, &step_sel).and_then(|r| r.child.as_deref()),
            Some("step-b")
        );
        // If only one node remains after rotation, Node selector still recovers it.
        let solo_rotated = [make_row("wf-1", "step-c", Some(ObservationFreshness::Live))];
        assert_eq!(
            match_subagent_row(&solo_rotated, &step_sel).and_then(|r| r.child.as_deref()),
            Some("step-c")
        );
    }
}
