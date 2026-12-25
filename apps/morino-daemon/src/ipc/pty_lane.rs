//! Dedicated PTY binary output lane: one-shot Bind admission and credit-based streaming pump.
use std::sync::Arc;

use anyhow::Result;
use morino_transport::Transport;
use tokio::sync::watch;

use crate::{
    backend::state::DaemonState,
    ipc::{auth::AdmissionPolicy, unix::UnixHalf},
};

mod admission;
mod pump;

/// Authenticate a dedicated PTY output lane from its opening `OutputBind` frame
/// and pump output/input frames until closed or revoked.
pub(crate) async fn serve(
    reader: UnixHalf,
    mut writer: UnixHalf,
    cancel: Box<dyn Transport>,
    first_frame: &[u8],
    policy: &AdmissionPolicy,
    state: Arc<DaemonState>,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    // The registry counts the lease through socket teardown. Declaration
    // order matters when either the shutdown branch or task abort drops run.
    let mut lease = None;
    let _cancel = CancelOnDrop(cancel);
    let run = async {
        lease = admission::accept_with(&mut writer, first_frame, policy, &state.outputs).await?;
        let Some(lease) = &lease else {
            return Ok(());
        };
        pump::serve(reader, writer, lease, &state).await
    };
    tokio::select! {
        biased;
        () = async { let _ = stop.wait_for(|stop| *stop).await; } => Ok(()),
        result = run => result,
    }
}

// An interrupted send may have published a frame prefix. Never reuse that
// byte stream, even when the peer task itself is aborted.
struct CancelOnDrop(Box<dyn Transport>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}
