//! Read branch facts from the selected registered project, without a workspace lease.
pub(crate) use octarium_client_workspace::registry::{
    WorktreeBranch as Branch, WorktreeSource as Source,
};

use super::registry;
use crate::{
    async_runtime,
    runtime::{Connection, PaneIntent, Worker},
};

type BranchResult = Result<Vec<Branch>, String>;
pub(crate) type Receipt = std::sync::mpsc::Receiver<BranchResult>;

pub(in crate::runtime) struct Queued {
    source: Source,
    reply: std::sync::mpsc::SyncSender<BranchResult>,
}

impl Connection {
    pub(crate) fn draft_worktree(&self, source: Source) -> Result<Receipt, String> {
        let (reply, receipt) = std::sync::mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::Registry(registry::Queued::DraftWorktree(
                Queued { source, reply },
            )))
            .map_err(|_| "The connection is busy or unavailable".to_string())?;
        Ok(receipt)
    }
}

impl Queued {
    pub(in crate::runtime) fn dispatch(self, worker: &Worker) {
        let Self { source, reply } = self;
        if !worker.current_registry(source.request, &source.service)
            || !worker
                .daemons
                .projects_for_backend(&source.service.backend, &worker.model.projects)
                .iter()
                .any(|row| row.id == source.project)
        {
            let _ = reply.try_send(Err("The source project changed".into()));
            return;
        }
        let control = match worker
            .daemons
            .control_for_service(&worker.backend, &source.service)
        {
            Ok(control) => control.clone(),
            Err(error) => {
                let _ = reply.try_send(Err(error.into()));
                return;
            }
        };
        let request = worker.request.clone();
        let stop = worker.stop.clone();
        async_runtime::spawn_blocking(move || {
            use std::sync::atomic::Ordering;
            let result = source.read(
                &control,
                request.load(Ordering::Acquire),
                stop.load(Ordering::Acquire),
            );
            let _ = reply.try_send(result);
        });
    }
}
