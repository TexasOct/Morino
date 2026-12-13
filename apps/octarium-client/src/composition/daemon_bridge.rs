//! The client's single business-agnostic `DaemonTransport` implementation.
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_core::prelude::{Signal, SignalEquals, effect, signal, signal_with, spawn};
use octarium_api::{WorkspaceKey, workspace::BrowserLinksAction};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl};
use octarium_ui_surface::plugin::{
    BinaryStream, DaemonBridge, DaemonTransport, LinkFacts, PendingRpc, RpcError, RpcSubscription,
};

use crate::runtime::{Connection, Snapshot};

static NEXT_RPC_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn bridge(connection: &Rc<Connection>, model: Signal<Snapshot>) -> DaemonBridge {
    let connected = signal(model.with_untracked(|m| m.connected));
    effect(move || {
        let next = model.with(|m| m.connected);
        if connected.get_untracked() != next {
            connected.set(next);
        }
    });
    DaemonBridge::new(Rc::new(ClientDaemonTransport {
        connection: Rc::downgrade(connection),
    }))
    .with_facts(LinkFacts::default().connected(connected.read_only()))
}

struct ClientDaemonTransport {
    connection: Weak<Connection>,
}

#[derive(serde::Deserialize)]
enum LinksActionParams {
    List,
    Share {
        id: BrowserTabId,
        url: BrowserUrl,
        expected_revision: Option<u64>,
    },
    Remove {
        id: BrowserTabId,
        expected_revision: u64,
    },
}

impl From<LinksActionParams> for BrowserLinksAction {
    fn from(value: LinksActionParams) -> Self {
        match value {
            LinksActionParams::List => Self::List,
            LinksActionParams::Share {
                id,
                url,
                expected_revision,
            } => Self::Share {
                id,
                url,
                expected_revision,
            },
            LinksActionParams::Remove {
                id,
                expected_revision,
            } => Self::Remove {
                id,
                expected_revision,
            },
        }
    }
}

#[derive(serde::Deserialize)]
struct BrowserLinksParams {
    workspace: WorkspaceKey,
    action: LinksActionParams,
}

impl DaemonTransport for ClientDaemonTransport {
    fn call(&self, method: &str, params: serde_json::Value) -> PendingRpc {
        match method {
            "browser.links" => self.call_browser_links(params),
            _ => PendingRpc::failed(RpcError::new(
                "unsupported",
                format!("unsupported rpc method: {method}"),
            )),
        }
    }

    fn subscribe(&self, topic: &str, _params: serde_json::Value) -> RpcSubscription {
        let events = signal_with(Vec::new(), SignalEquals::Never);
        RpcSubscription::new(0, topic, events.read_only(), Rc::new(|| {}))
    }

    fn open_stream(
        &self,
        endpoint: &str,
        _params: serde_json::Value,
    ) -> Result<Box<dyn BinaryStream>, RpcError> {
        Err(RpcError::new(
            "unsupported",
            format!("binary stream not implemented: {endpoint}"),
        ))
    }
}

impl ClientDaemonTransport {
    fn call_browser_links(&self, params: serde_json::Value) -> PendingRpc {
        let params: BrowserLinksParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(error) => {
                return PendingRpc::failed(RpcError::new("invalid_params", error.to_string()));
            }
        };
        let Some(requests) = self
            .connection
            .upgrade()
            .and_then(|connection| connection.workspace_lane(&params.workspace))
            .map(|lane| lane.requests().clone())
        else {
            return PendingRpc::failed(RpcError::unavailable());
        };

        let result = signal_with(
            None::<Result<serde_json::Value, RpcError>>,
            SignalEquals::Never,
        );
        let cancelled = Rc::new(Cell::new(false));
        let done = cancelled.clone();
        let reply = result;
        let task = spawn(async move {
            let joined = crate::async_runtime::spawn(async move {
                tokio::time::timeout(
                    Duration::from_secs(8),
                    octarium_ui_browser::ipc::browser_links(
                        &requests,
                        &params.workspace,
                        params.action.into(),
                    ),
                )
                .await
            })
            .await;
            if done.get() {
                return;
            }
            let mapped = match joined {
                Err(error) => Err(RpcError::new("worker", error.to_string())),
                Ok(Err(elapsed)) => Err(RpcError::new("timeout", elapsed.to_string())),
                Ok(Ok(Err(error))) => Err(RpcError::new("rpc", error.to_string())),
                Ok(Ok(Ok(links))) => serde_json::to_value(links)
                    .map_err(|error| RpcError::new("encode", error.to_string())),
            };
            let _ = reply.try_set(Some(mapped));
        });
        let task_slot = Rc::new(RefCell::new(Some(task)));
        let cancel_flag = cancelled;
        let id = NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed);
        PendingRpc::new(
            id,
            result.read_only(),
            Rc::new(move || {
                cancel_flag.set(true);
                if let Some(task) = task_slot.borrow_mut().take() {
                    task.cancel();
                }
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_reports_unsupported_method_and_unavailable_links_lane() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();

        let transport = ClientDaemonTransport {
            connection: Weak::new(),
        };
        let unsupported = transport.call("unknown.method", serde_json::Value::Null);
        assert_eq!(
            unsupported.settle(),
            Some(Err(RpcError::new(
                "unsupported",
                "unsupported rpc method: unknown.method"
            )))
        );

        let workspace = WorkspaceKey {
            backend: octarium_api::BackendId::parse("local").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        };
        let unavailable = transport.call(
            "browser.links",
            serde_json::json!({ "workspace": workspace, "action": BrowserLinksAction::List }),
        );
        assert_eq!(unavailable.settle(), Some(Err(RpcError::unavailable())));
        assert!(
            transport
                .open_stream("pty.io", serde_json::Value::Null)
                .is_err()
        );
    }
}
