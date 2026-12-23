//! The client's business-agnostic backend bridge: an [`RpcRouter`] and a
//! workspace request-lane lookup service populated from [`Connection`].
use std::{rc::Rc, sync::Arc};

use nsh_core::prelude::{Signal, effect, signal};
use octarium_ui_core::ipc::request::WorkspaceRequestLane;
use octarium_ui_surface::plugin::{DaemonBridge, LinkFacts, RpcRouter, ServiceContainer};
use octarium_ui_workspace::snapshot::Snapshot;

use crate::runtime::Connection;

pub(crate) fn bridge(
    connection: &Rc<Connection>,
    model: Signal<Snapshot>,
    services: &ServiceContainer,
) -> DaemonBridge {
    let connected = signal(model.with_untracked(|m| m.connected));
    effect(move || {
        let next = model.with(|m| m.connected);
        if connected.get_untracked() != next {
            connected.set(next);
        }
    });
    let router = RpcRouter::new();
    let workspace_lanes = Arc::downgrade(&connection.workspace_lanes);
    let lanes = WorkspaceRequestLane::new(move |workspace| {
        workspace_lanes
            .upgrade()
            .and_then(|owner| owner.try_live(workspace))
            .map(|lane| lane.requests().clone())
    });
    services.register(Rc::new(router.clone()));
    services.register(Rc::new(lanes));
    DaemonBridge::new(Rc::new(router))
        .with_facts(LinkFacts::default().connected(connected.read_only()))
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_surface::plugin::{DaemonTransport, RpcError};

    use super::*;

    #[test]
    fn router_and_lane_lookup_stay_business_agnostic() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();

        let router = RpcRouter::new();
        let unsupported = router.call("unknown.method", serde_json::Value::Null);
        assert_eq!(
            unsupported.settle(),
            Some(Err(RpcError::new(
                "unsupported",
                "unsupported rpc method: unknown.method"
            )))
        );
        assert!(
            router
                .open_stream("pty.io", serde_json::Value::Null)
                .is_err()
        );
        let lanes = WorkspaceRequestLane::new(|_| None);
        let workspace = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        };
        assert!(lanes.get(&workspace).is_none());
    }
}
