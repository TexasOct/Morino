//! The terminal's own view of the generic daemon link.
//!
//! `DaemonBridge` carries the connection facts; this adapter turns them into
//! the identities the terminal runtime already speaks (`ServiceId`, liveness).
//! It is terminal-owned: no client port is involved.

use octarium_api::{BackendId, ServiceId};
use octarium_ui_surface::plugin::DaemonBridge;

/// The terminal runtime's link identity.
#[derive(Clone)]
pub struct TerminalLink {
    daemon: DaemonBridge,
}

impl TerminalLink {
    pub fn new(daemon: DaemonBridge) -> Self {
        Self { daemon }
    }

    /// The daemon service identity, when the link published one.
    pub fn service(&self) -> Option<ServiceId> {
        let backend = BackendId::parse(self.daemon.service()?).ok()?;
        Some(ServiceId {
            backend,
            epoch: u128::from(self.daemon.epoch().unwrap_or(0)),
        })
    }

    /// Whether the link is alive right now.
    pub fn is_live(&self) -> bool {
        self.daemon.is_connected()
    }

    pub fn bridge(&self) -> &DaemonBridge {
        &self.daemon
    }
}

#[cfg(test)]
mod tests {
    use std::{any::Any, cell::RefCell, rc::Rc};

    use nsh_core::element::reactive::Runtime;
    use nsh_core::prelude::signal;
    use octarium_ui_surface::plugin::{
        BinaryStream, DaemonBridge, DaemonTransport, LinkFacts, PendingRpc, RpcError,
        RpcSubscription,
    };

    use super::TerminalLink;

    struct NoTransport;

    impl DaemonTransport for NoTransport {
        fn call(&self, _method: &str, _params: serde_json::Value) -> PendingRpc {
            PendingRpc::failed(RpcError::unavailable())
        }

        fn subscribe(&self, topic: &str, _params: serde_json::Value) -> RpcSubscription {
            let events = signal(Vec::new());
            RpcSubscription::new(0, topic, events.read_only(), Rc::new(|| {}))
        }

        fn open_stream(
            &self,
            _endpoint: &str,
            _params: serde_json::Value,
        ) -> Result<Box<dyn BinaryStream>, RpcError> {
            Err(RpcError::unavailable())
        }
    }

    #[test]
    fn the_terminal_link_reads_service_and_liveness_from_the_bridge() {
        let _ = Rc::new(RefCell::new(())) as Rc<RefCell<()>>;
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let connected = signal(true);
        let bridge = DaemonBridge::new(Rc::new(NoTransport)).with_facts(
            LinkFacts::default()
                .service("backend")
                .epoch(9)
                .connected(connected.read_only()),
        );
        let link = TerminalLink::new(bridge);
        let service = link.service().expect("service identity");
        assert_eq!(service.backend.as_str(), "backend");
        assert_eq!(service.epoch, 9);
        assert!(link.is_live());
        connected.set(false);
        assert!(!link.is_live());
        assert!(link.bridge().is_available());

        let disconnected = TerminalLink::new(DaemonBridge::disconnected());
        assert!(disconnected.service().is_none());
        assert!(!disconnected.is_live());
        let _ = std::mem::size_of::<Box<dyn Any>>();
    }
}
