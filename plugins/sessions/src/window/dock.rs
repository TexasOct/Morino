use nsh_core::prelude::*;

use super::SessionComposerHost;

/// Key composer rows by exact opening identity and dispose their owner with the mount.
pub fn retained_composers<E: IntoElement + 'static>(
    hosts: impl Fn() -> Vec<SessionComposerHost> + 'static,
    mount_hosts: bool,
    row: impl Fn(SessionComposerHost) -> E + 'static,
) -> AnyElement {
    each(
        hosts,
        |host| host.id.clone(),
        move |host, _| {
            let host = host.get_untracked();
            if mount_hosts {
                host.mount();
            }
            row(host)
        },
    )
}
