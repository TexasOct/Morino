//! Versioned wire protocol for daemon-authoritative workspace tab state,
//! focus convergence, and form-factor isolated layout/sidebar ordering sync.

use std::collections::BTreeMap;

use octarium_domain::workspace::{
    ClientFormFactor, FormFactorBucket, FormFactorWorkspaceLayout, SidebarOrderState, SyncedTabKey,
    SyncedTabPayload, WorkspaceFocusState, WorkspaceId, WorkspaceTabsState,
};
use serde::{Deserialize, Serialize};

use crate::ids::{WireBackendId, WireWorkspaceKey};

pub const FEATURE_WORKSPACE_SURFACE_SYNC: &str = "workspace.surface_sync.v1";
pub const OPERATION_OBSERVE_SURFACE: &str = "observe.surface";
pub const OPERATION_SURFACE_MUTATE: &str = "surface.mutate.v1";

/// Authoritative workspace tabs/focus paired with the requester's form-factor
/// isolated layout and sidebar ordering bucket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSurfaceSnapshot {
    pub schema: u32,
    pub backend: WireBackendId,
    pub form_factor: ClientFormFactor,
    pub revision: u64,
    #[serde(default)]
    pub workspaces: BTreeMap<WorkspaceId, WorkspaceTabsState>,
    #[serde(default)]
    pub bucket: FormFactorBucket,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireSurfaceMutation {
    OpenTab {
        workspace: WireWorkspaceKey,
        key: SyncedTabKey,
        title: String,
        payload: SyncedTabPayload,
        #[serde(default)]
        focus: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_factor: Option<ClientFormFactor>,
    },
    CloseTab {
        workspace: WireWorkspaceKey,
        key: SyncedTabKey,
    },
    UpdateTab {
        workspace: WireWorkspaceKey,
        key: SyncedTabKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<SyncedTabPayload>,
    },
    SetFocus {
        workspace: WireWorkspaceKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_factor: Option<ClientFormFactor>,
        #[serde(default)]
        active_tab: Option<SyncedTabKey>,
    },
    SaveLayout {
        workspace: WireWorkspaceKey,
        form_factor: ClientFormFactor,
        layout: FormFactorWorkspaceLayout,
    },
    SaveSidebarOrder {
        form_factor: ClientFormFactor,
        sidebar: SidebarOrderState,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSurfaceMutateRequest {
    pub schema: u32,
    pub mutation: WireSurfaceMutation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSurfaceMutateReply {
    pub schema: u32,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<WorkspaceFocusState>,
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey};

    use super::*;
    use crate::WIRE_SCHEMA_VERSION;

    #[test]
    fn surface_snapshot_and_mutation_round_trip_and_deny_unknown_fields() {
        let ws = WorkspaceId::new();
        let backend_id = BackendId::parse("local").unwrap();
        let backend = WireBackendId::from_api(&backend_id);
        let snap = WireSurfaceSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            backend: backend.clone(),
            form_factor: ClientFormFactor::Desktop,
            revision: 3,
            workspaces: BTreeMap::from([(ws.clone(), WorkspaceTabsState::default())]),
            bucket: FormFactorBucket::default(),
        };
        let encoded = serde_json::to_value(&snap).unwrap();
        let decoded: WireSurfaceSnapshot = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded, snap);

        let mut bad = encoded;
        bad.as_object_mut()
            .unwrap()
            .insert("unexpected".into(), serde_json::json!(true));
        assert!(serde_json::from_value::<WireSurfaceSnapshot>(bad).is_err());

        let req = WireSurfaceMutateRequest {
            schema: WIRE_SCHEMA_VERSION,
            mutation: WireSurfaceMutation::SetFocus {
                workspace: WireWorkspaceKey::from(&WorkspaceKey {
                    backend: backend_id.clone(),
                    workspace: ws.clone(),
                }),
                form_factor: Some(ClientFormFactor::Desktop),
                active_tab: Some(SyncedTabKey::Git),
            },
        };
        let req_json = serde_json::to_string(&req).unwrap();
        let req_decoded: WireSurfaceMutateRequest = serde_json::from_str(&req_json).unwrap();
        assert_eq!(req_decoded, req);

        // Older clients omitting `form_factor` still deserialize cleanly.
        let legacy = serde_json::json!({
            "schema": WIRE_SCHEMA_VERSION,
            "mutation": {
                "kind": "set_focus",
                "workspace": WireWorkspaceKey::from(&WorkspaceKey {
                    backend: backend_id,
                    workspace: ws,
                }),
                "active_tab": { "kind": "git" }
            }
        });
        let legacy_decoded: WireSurfaceMutateRequest = serde_json::from_value(legacy).unwrap();
        assert!(matches!(
            legacy_decoded.mutation,
            WireSurfaceMutation::SetFocus {
                form_factor: None,
                ..
            }
        ));
    }
}
