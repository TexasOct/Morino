//! Original create and first-prompt receipts outlive navigation. Neither command is replayed.
use std::sync::{Arc, Mutex};

use morino_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, SessionKey,
    WorkspaceKey,
    commands::{PromptMode, SessionInitialState},
};
use morino_domain::session::PromptImage;
use morino_sync::PoisonExt;

pub type FirstPromptReceipt = Arc<Mutex<Option<bool>>>;

#[derive(Clone, Debug)]
pub struct FirstSession {
    pub initial: SessionInitialState,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub receipt: FirstPromptReceipt,
}

struct Creation {
    request: u64,
    submission: u64,
    workspace: WorkspaceKey,
    handle: RequestHandle<CommandResult>,
    first: Option<FirstSession>,
    backend: BackendHandle,
}

struct FirstPrompt {
    request: u64,
    session: SessionKey,
    first: FirstSession,
    backend: BackendHandle,
}

struct CreationSettlement {
    submission: u64,
    result: Result<(SessionKey, Option<FirstPrompt>), String>,
}

pub struct FirstPromptDispatched {
    pub session: SessionKey,
    pub service: morino_api::ServiceId,
    pub client_message_id: String,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub handle: RequestHandle<CommandResult>,
    pub receipt: FirstPromptReceipt,
}

pub enum CreationUpdate {
    Settled(u64),
    Created(u64, SessionKey),
    FirstPromptStarted(FirstPromptDispatched),
    Failed(String),
}

#[derive(Default)]
pub struct Creations {
    creation: Option<Creation>,
    first_prompts: Vec<(u64, RequestHandle<CommandResult>, FirstPromptReceipt)>,
}

impl Creations {
    pub fn begin(
        &mut self,
        workspace: WorkspaceKey,
        submission: u64,
        first: Option<FirstSession>,
        initial: Option<SessionInitialState>,
        request: (u64, u64),
        selected: Option<&WorkspaceKey>,
        observed: Option<(&WorkspaceKey, &BackendHandle)>,
    ) -> Result<(), String> {
        let (current, published) = request;
        let result = if self.creation.is_some() {
            Err("A session is already being created".to_owned())
        } else if current != published || selected != Some(&workspace) {
            Err("The workspace changed before the session was requested".to_owned())
        } else if let Some((_, backend)) = observed.filter(|(key, _)| *key == &workspace) {
            let command = match (&first, initial) {
                (Some(first), _) => Command::CreateSessionInitialized {
                    workspace: workspace.clone(),
                    initial: first.initial.clone(),
                },
                (None, Some(initial)) => Command::CreateSessionInitialized {
                    workspace: workspace.clone(),
                    initial,
                },
                (None, None) => Command::CreateSession {
                    workspace: workspace.clone(),
                },
            };
            backend
                .command(command)
                .map(|handle| (handle, backend.clone()))
                .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))
        } else {
            Err("This workspace is not observed yet".to_owned())
        };
        match result {
            Ok((handle, backend)) => {
                self.creation = Some(Creation {
                    request: published,
                    submission,
                    workspace,
                    handle,
                    first,
                    backend,
                });
                Ok(())
            }
            Err(error) => {
                if let Some(first) = first {
                    *first.receipt.lock_or_recover() = Some(false);
                }
                Err(format!("Could not create a session: {error}"))
            }
        }
    }

    /// Apply the correlated tab publication before admitting its first prompt.
    pub fn poll_registered(
        &mut self,
        request: u64,
        mut publish: impl FnMut(CreationUpdate),
    ) -> bool {
        let Some(settled) = self.poll_creation() else {
            return false;
        };
        publish(CreationUpdate::Settled(settled.submission));
        match settled.result {
            Ok((session, first)) => {
                publish(CreationUpdate::Created(settled.submission, session));
                if let Some(first) = first {
                    match self.send_first(first, request) {
                        Ok(Some(dispatched)) => {
                            publish(CreationUpdate::FirstPromptStarted(dispatched));
                        }
                        Ok(None) => {}
                        Err(error) => publish(CreationUpdate::Failed(error)),
                    }
                }
            }
            Err(error) => publish(CreationUpdate::Failed(error)),
        }
        true
    }

    fn poll_creation(&mut self) -> Option<CreationSettlement> {
        let creation = self.creation.as_ref()?;
        let result = match creation.handle.try_poll() {
            Ok(RequestPoll::Pending) => return None,
            Err(error) if error.code == ErrorCode::Busy => return None,
            Err(error) => Err(crate::controller::error_copy::user_facing_error_summary(
                &error,
            )),
            Ok(RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))))
                if session.workspace == creation.workspace =>
            {
                Ok(session)
            }
            Ok(RequestPoll::Ready(Err(error))) => Err(
                crate::controller::error_copy::user_facing_error_summary(&error),
            ),
            Ok(RequestPoll::Ready(Ok(_))) => Err("the daemon returned an unexpected result".into()),
        };
        let creation = self.creation.take()?;
        let result = match result {
            Ok(session) => {
                let first = creation.first.map(|first| FirstPrompt {
                    request: creation.request,
                    session: session.clone(),
                    first,
                    backend: creation.backend,
                });
                Ok((session, first))
            }
            Err(error) => {
                if let Some(first) = creation.first {
                    *first.receipt.lock_or_recover() = Some(false);
                }
                Err(format!(
                    "Could not create a session: {error}. It was not retried."
                ))
            }
        };
        Some(CreationSettlement {
            submission: creation.submission,
            result,
        })
    }

    /// The host publishes the correlated tab before admitting its first prompt.
    fn send_first(
        &mut self,
        prompt: FirstPrompt,
        published_request: u64,
    ) -> Result<Option<FirstPromptDispatched>, String> {
        let FirstPrompt {
            request,
            session,
            first,
            backend,
        } = prompt;
        let client_message_id = crate::controller::next_client_message_id();
        let command = Command::PromptWithImages {
            session: session.clone(),
            text: first.text.clone(),
            images: first.images.clone(),
            mode: PromptMode::Prompt,
            client_message_id: Some(client_message_id.clone()),
        };
        match backend.command(command) {
            Ok(handle) => Ok(Some(FirstPromptDispatched {
                session,
                service: backend.identity(),
                client_message_id,
                text: first.text,
                images: first.images,
                handle,
                receipt: first.receipt,
            })),
            Err(error) => {
                *first.receipt.lock_or_recover() = Some(false);
                if published_request == request {
                    return Err(format!(
                        "Could not send the first message: {}",
                        crate::controller::error_copy::user_facing_error_summary(&error)
                    ));
                }
                Ok(None)
            }
        }
    }

    pub fn poll_first_prompts(&mut self, published_request: u64) -> Option<String> {
        let mut latest_error = None;
        self.first_prompts.retain(|(request, handle, receipt)| {
            let error = match handle.try_poll() {
                Ok(RequestPoll::Pending) => return true,
                Err(error) if error.code == ErrorCode::Busy => return true,
                Ok(RequestPoll::Ready(Ok(CommandResult::Delivered(_)))) => None,
                Ok(RequestPoll::Ready(Err(error))) | Err(error) => Some(
                    crate::controller::error_copy::user_facing_error_summary(&error),
                ),
                Ok(RequestPoll::Ready(Ok(_))) => Some("unexpected prompt result".into()),
            };
            *receipt.lock_or_recover() = Some(error.is_none());
            if *request == published_request
                && let Some(error) = error
            {
                latest_error = Some(format!(
                    "First message not confirmed: {error}. It was not retried."
                ));
            }
            false
        });
        latest_error
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use morino_api::{
        Backend, BackendError, BackendHandle, BackendId, Cancellation, Capabilities, Command,
        CommandResult, ErrorCode, Query, QueryResult, RequestHandle, RequestId, ServiceId,
        SessionKey, SnapshotSubscription, Wake, WorkspaceKey,
        identity::ResourceKey,
        requests::{Completion, RequestQueue, RequestReceiver},
    };
    use morino_domain::{SessionId, workspace::WorkspaceId};
    use morino_sync::PoisonExt;

    use super::*;

    struct Transport {
        service: ServiceId,
        queue: RequestQueue<Command, CommandResult>,
        receiver: Mutex<RequestReceiver<Command, CommandResult>>,
        commands: Mutex<Vec<Command>>,
    }

    impl Transport {
        fn new(epoch: u128) -> Arc<Self> {
            let service = ServiceId {
                backend: BackendId::parse("creation-custody").unwrap(),
                epoch,
            };
            let (queue, receiver) = RequestQueue::bounded(service.clone(), 32.try_into().unwrap());
            Arc::new(Self {
                service,
                queue,
                receiver: Mutex::new(receiver),
                commands: Mutex::new(Vec::new()),
            })
        }

        fn next(&self) -> Completion<CommandResult> {
            self.receiver.lock().unwrap().try_recv().unwrap().completion
        }
    }

    impl Backend for Transport {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn capabilities(&self) -> Capabilities {
            panic!("no capability lookup needed")
        }

        fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            self.commands.lock().unwrap().push(command.clone());
            self.queue.submit(command)
        }

        fn query(&self, _: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            panic!("creation must not query replacement authority")
        }

        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            _: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            panic!("no observation needed")
        }

        fn cancel(&self, _: &RequestId) -> Result<Cancellation, BackendError> {
            panic!("no cancel needed")
        }
    }

    fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("creation-custody").unwrap(),
                workspace: WorkspaceId::parse("one").unwrap(),
            },
            session: SessionId::new("original"),
        }
    }

    #[test]
    fn first_prompt_is_admitted_on_the_creation_backend_after_navigation() {
        let original = Transport::new(7);
        let replacement = Transport::new(8);
        let backend: BackendHandle = original.clone();
        let key = key();
        let receipt = Default::default();
        let first = FirstSession {
            initial: Default::default(),
            text: "original prompt".into(),
            images: Vec::new(),
            receipt: Arc::clone(&receipt),
        };
        let mut creations = Creations::default();
        creations
            .begin(
                key.workspace.clone(),
                10,
                Some(first),
                None,
                (1, 1),
                Some(&key.workspace),
                Some((&key.workspace, &backend)),
            )
            .unwrap();
        let creation = original.next();
        creation.begin_execution().unwrap();
        creation
            .complete(Ok(CommandResult::SessionCreated(key.clone())))
            .unwrap();
        let mut settled = false;
        let mut created = None;
        let mut first_dispatched = None;
        assert!(creations.poll_registered(2, |update| match update {
            CreationUpdate::Settled(10) => {
                assert_eq!(original.commands.lock_or_recover().len(), 1);
                settled = true;
            }
            CreationUpdate::Created(10, session) => {
                assert_eq!(original.commands.lock_or_recover().len(), 1);
                assert!(settled);
                created = Some(session);
            }
            CreationUpdate::FirstPromptStarted(dispatched) => {
                assert!(created.is_some());
                assert_eq!(original.commands.lock_or_recover().len(), 2);
                assert_eq!(dispatched.session, key);
                assert_eq!(dispatched.text, "original prompt");
                assert_eq!(dispatched.service, original.identity());
                assert!(!dispatched.client_message_id.is_empty());
                first_dispatched = Some(dispatched);
            }
            _ => panic!("unexpected creation update"),
        }));
        assert_eq!(created.as_ref(), Some(&key));
        let first_dispatched = first_dispatched.expect("first prompt dispatched");
        let commands = original.commands.lock_or_recover();
        assert!(
            matches!(&commands[0], Command::CreateSessionInitialized { workspace, .. } if workspace == &key.workspace)
        );
        assert!(matches!(
            &commands[1],
            Command::PromptWithImages {
                session,
                text,
                images,
                mode: PromptMode::Prompt,
                client_message_id,
            } if session == &key
                && text == "original prompt"
                && images.is_empty()
                && client_message_id.as_deref() == Some(first_dispatched.client_message_id.as_str())
        ));
        drop(commands);
        assert!(replacement.commands.lock_or_recover().is_empty());

        let mut composers =
            crate::controller::input::drafts::composer::Composers::without_persistence();
        composers
            .seed_local_message(
                &first_dispatched.session,
                first_dispatched.service,
                first_dispatched.client_message_id,
                first_dispatched.text,
                first_dispatched.images,
                first_dispatched.handle,
                first_dispatched.receipt,
            )
            .unwrap();
        let prompt = original.next();
        prompt.begin_execution().unwrap();
        prompt
            .complete(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "interrupted",
            )))
            .unwrap();
        assert!(creations.poll_first_prompts(2).is_none());
        let changed = composers.tick();
        assert!(changed.contains(&key));
        let locals = composers.local_messages(&key);
        assert_eq!(locals.len(), 1);
        assert!(matches!(
            locals[0].state,
            crate::controller::input::drafts::LocalDeliveryState::UnknownOutcome(_)
        ));
        assert_eq!(*receipt.lock_or_recover(), Some(false));
        assert!(!creations.poll_registered(2, |_| panic!("duplicate creation update")));
        assert!(creations.poll_first_prompts(2).is_none());
        assert_eq!(original.commands.lock_or_recover().len(), 2);
        assert!(replacement.commands.lock_or_recover().is_empty());
        assert_ne!(original.identity(), replacement.identity());
    }
}
