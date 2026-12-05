//! Inert output inboxes for synchronous invalidation-order tests; no child or reader.
use super::*;

#[derive(Clone)]
pub struct OutputFixture(Arc<Shared>);
pub struct OutputCheck(std::sync::Weak<Shared>);

impl OutputCheck {
    pub fn assert_revoked(&self) {
        OutputFixture(self.0.upgrade().expect("retained output fixture")).assert_revoked();
    }
}

impl OutputFixture {
    pub fn downgrade(&self) -> OutputCheck {
        OutputCheck(Arc::downgrade(&self.0))
    }

    pub fn new(scope: &OutputScope) -> Self {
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
                    program_status: None,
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

    pub fn wake(&self, wake: Wake) {
        self.0.inbox.lock_or_recover().wake = Some(wake);
    }

    pub fn assert_revoked(&self) {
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

/// Assertions for the host's tests with a real daemon and output carrier.
pub struct OutputProbe {
    shared: Arc<Shared>,
    owned: Option<OutputStream>,
}

impl OutputProbe {
    pub fn from_pty(pty: &super::super::RemotePty) -> Self {
        Self {
            shared: pty.output.as_ref().expect("PTY output").shared.clone(),
            owned: None,
        }
    }

    pub fn open(
        lane: &PtyLane,
        scope: &OutputScope,
        request: WirePtyOutputAttach,
    ) -> Result<Self, BackendError> {
        let output = OutputStream::open(lane, scope, request)?;
        Ok(Self {
            shared: output.shared.clone(),
            owned: Some(output),
        })
    }

    pub fn try_pull(&self) -> Result<Option<PtyOutput>, BackendError> {
        self.owned.as_ref().expect("owned output").try_pull()
    }

    pub fn parsed(&self, next: u64) -> Result<(), String> {
        self.owned.as_ref().expect("owned output").parsed(next)
    }

    pub fn clean_eof(&self) -> bool {
        self.shared.inbox.lock_or_recover().clean_eof
    }

    pub fn outstanding(&self) -> usize {
        self.shared.inbox.lock_or_recover().outstanding
    }

    pub fn queue_is_empty(&self) -> bool {
        self.shared.inbox.lock_or_recover().queue.is_empty()
    }

    pub fn stopping(&self) -> bool {
        self.shared.inbox.lock_or_recover().stopping
    }
}

pub fn target(pty: &super::super::RemotePty) -> octarium_wire::pty::WirePtyTarget {
    pty.target.clone()
}

pub fn attach(
    lane: &PtyLane,
    connector: &dyn octarium_transport::OutputConnector,
    request: WirePtyOutputAttach,
) -> Result<Attached, AttachError> {
    lane.attachments.open(connector, request)
}
