//! Inert output inboxes for synchronous invalidation-order tests; no child or reader.
use super::*;

#[derive(Clone)]
pub(crate) struct OutputFixture(Arc<Shared>);
pub(crate) struct OutputCheck(std::sync::Weak<Shared>);

impl OutputCheck {
    pub(crate) fn assert_revoked(&self) {
        OutputFixture(self.0.upgrade().expect("retained output fixture")).assert_revoked();
    }
}

impl OutputFixture {
    pub(crate) fn downgrade(&self) -> OutputCheck {
        OutputCheck(Arc::downgrade(&self.0))
    }

    pub(crate) fn new(scope: &OutputScope) -> Self {
        struct Cancel;
        impl Transport for Cancel {
            fn send(&mut self, _: &[u8]) -> Result<(), octarium_transport::TransportError> {
                unreachable!()
            }
            fn receive(&mut self) -> Result<Vec<u8>, octarium_transport::TransportError> {
                unreachable!()
            }
        }
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Inbox {
                queue: VecDeque::from([OutputEvent::Data {
                    generation: 1,
                    offset: 0,
                    bytes: vec![1],
                }]),
                error: None,
                wake: None,
                ack: Some((1, 1)),
                consumer_generation: 1,
                received_generation: 1,
                parsed_next: 1,
                outstanding: 1,
                cursor: 1,
                metadata: WirePtyOutputMetadata {
                    schema: WIRE_SCHEMA_VERSION,
                    status: WirePtyStatus::Starting,
                    agent: None,
                },
                ended: false,
                clean_eof: false,
                received_end: false,
                stopping: false,
            }),
            credit: Notify::new(),
            cancel: Mutex::new(Box::new(Cancel)),
            input: input::InputFlow::new(true),
        });
        scope.register(&shared).unwrap();
        Self(shared)
    }

    pub(crate) fn wake(&self, wake: Wake) {
        self.0.inbox.lock_or_recover().wake = Some(wake);
    }

    pub(crate) fn assert_revoked(&self) {
        let inbox = self.0.inbox.lock_or_recover();
        assert!(
            inbox.stopping,
            "all outputs must be revoked before any wake"
        );
        assert!(inbox.queue.is_empty());
        assert_eq!(inbox.ack, None);
        assert_eq!(inbox.outstanding, 0);
    }
}
