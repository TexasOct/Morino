//! Original create and first-prompt receipts outlive navigation. Neither command is replayed.
use std::sync::{Arc, Mutex};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, SessionKey,
    WorkspaceKey,
    commands::{PromptMode, SessionInitialState},
};
use octarium_domain::session::PromptImage;
use octarium_sync::PoisonExt;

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

pub enum CreationUpdate {
    Settled(u64),
    Created(u64, SessionKey),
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
            let command = match &first {
                Some(first) => Command::CreateSessionInitialized {
                    workspace: workspace.clone(),
                    initial: first.initial.clone(),
                },
                None => Command::CreateSession {
                    workspace: workspace.clone(),
                },
            };
            backend
                .command(command)
                .map(|handle| (handle, backend.clone()))
                .map_err(|error| error.to_string())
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
                if let Some(first) = first
                    && let Some(error) = self.send_first(first, request)
                {
                    publish(CreationUpdate::Failed(error));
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
            Err(error) => Err(format!("its outcome could not be observed ({error})")),
            Ok(RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))))
                if session.workspace == creation.workspace =>
            {
                Ok(session)
            }
            Ok(RequestPoll::Ready(Err(error))) => Err(error.to_string()),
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
    fn send_first(&mut self, prompt: FirstPrompt, published_request: u64) -> Option<String> {
        let FirstPrompt {
            request,
            session,
            first,
            backend,
        } = prompt;
        let command = if first.images.is_empty() {
            Command::Prompt {
                session,
                text: first.text,
                mode: PromptMode::Prompt,
            }
        } else {
            Command::PromptWithImages {
                session,
                text: first.text,
                images: first.images,
                mode: PromptMode::Prompt,
            }
        };
        match backend.command(command) {
            Ok(handle) => self.first_prompts.push((request, handle, first.receipt)),
            Err(error) => {
                *first.receipt.lock_or_recover() = Some(false);
                if published_request == request {
                    return Some(format!("Could not send the first message: {error}"));
                }
            }
        }
        None
    }

    pub fn poll_first_prompts(&mut self, published_request: u64) -> Option<String> {
        let mut latest_error = None;
        self.first_prompts.retain(|(request, handle, receipt)| {
            let error = match handle.try_poll() {
                Ok(RequestPoll::Pending) => return true,
                Err(error) if error.code == ErrorCode::Busy => return true,
                Ok(RequestPoll::Ready(Ok(CommandResult::Delivered(_)))) => None,
                Ok(RequestPoll::Ready(Err(error))) | Err(error) => Some(error.to_string()),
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
