//! Window access to host management and its asynchronous replies.
use octarium_api::{ServiceId, snapshots::RegistryVersion};

use crate::{
    daemon::{ProfileCatalog, ProfileId},
    runtime::{Connection, ProfileChange},
};

use super::ViewState;

pub(in crate::nsh) use crate::runtime::archive::{HostChange, HostReply, LocalTlsReply};

pub(in crate::nsh) type HostProfilesReply =
    std::sync::mpsc::Receiver<Result<ProfileCatalog, String>>;

impl ViewState {
    fn host_connection(&self) -> Result<&Connection, String> {
        self.connection
            .as_deref()
            .ok_or_else(|| "Daemon connection unavailable".into())
    }

    pub(in crate::nsh) fn has_host_connection(&self) -> bool {
        self.connection.is_some()
    }

    pub(in crate::nsh) fn load_host_profiles(&self) -> Result<HostProfilesReply, String> {
        self.host_connection()?.load_daemon_profiles()
    }

    pub(in crate::nsh) fn edit_host_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<HostProfilesReply, String> {
        self.host_connection()?
            .edit_daemon_profiles(revision, change)
    }

    pub(in crate::nsh) fn change_host(
        &self,
        service: ServiceId,
        version: RegistryVersion,
        change: HostChange,
    ) -> Result<HostReply, String> {
        self.host_connection()?
            .change_host(service, version, change)
    }

    pub(in crate::nsh) fn local_tls(
        &self,
        service: ServiceId,
        enabled: Option<bool>,
    ) -> Result<LocalTlsReply, String> {
        self.host_connection()?.local_tls(service, enabled)
    }

    pub(in crate::nsh) fn connect_daemon(&self, id: ProfileId) -> Result<HostReply, String> {
        self.host_connection()?.connect_daemon(id)
    }

    pub(in crate::nsh) fn disconnect_daemon(&self, id: ProfileId) -> Result<(), String> {
        self.host_connection()?.disconnect_daemon(id)
    }
}
