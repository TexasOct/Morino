//! Mount window-owned session hosts without changing their ownership.
use nsh_core::prelude::*;

use crate::nsh::window::{ViewState, session::hosts::SessionHost};

/// Stable reading ownership is the logical session, not its SEND-sensitive
/// native composer incarnation. The caller keys/mounts composers independently.
pub(crate) fn readings<E: IntoElement + 'static>(
    state: ViewState,
    row: impl Fn(octarium_api::SessionKey, Memo<Vec<SessionHost>>) -> E + 'static,
) -> impl IntoElement {
    let clips = crate::nsh::host::NativeClips::capture();
    let listing = state.clone();
    each(
        move || listing.session_instances(),
        |instance| instance.key.clone(),
        move |instance, _| {
            let _clips = clips.enter();
            let instance = instance.get_untracked();
            let hosts = state.session_hosts_for(&instance);
            row(instance.key, hosts)
        },
    )
}

/// Shared by the production flat layer and mounted probes. Key changes alone
/// add/remove bodies; placement, geometry and selection never rebuild a row.
#[cfg(test)]
pub(crate) fn retained<E: IntoElement + 'static>(
    state: ViewState,
    row: impl Fn(SessionHost) -> E + 'static,
) -> impl IntoElement {
    let clips = crate::nsh::host::NativeClips::capture();
    each(
        move || state.session_hosts(),
        |host| host.id.clone(),
        move |host, _| {
            let _clips = clips.enter();
            let host = host.get_untracked();
            host.mount();
            row(host)
        },
    )
}
