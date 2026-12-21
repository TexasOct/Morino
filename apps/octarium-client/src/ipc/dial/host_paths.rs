//! Client IPC calls for daemon-proxied directory browsing, folder creation,
//! and git repository cloning used by the Add Project dialog.
use octarium_api::{BackendError, ErrorCode, ServiceId};
use octarium_ui_core::ipc::request::RequestError;
use octarium_wire::{
    host_paths::{
        OPERATION_HOST_BROWSE_DIRECTORIES, OPERATION_HOST_CLONE_REPOSITORY,
        OPERATION_HOST_CREATE_DIRECTORY, WireHostBrowseDirectoriesRequest,
        WireHostBrowseDirectoriesResult, WireHostCloneRepositoryRequest,
        WireHostCloneRepositoryResult, WireHostCreateDirectoryRequest,
        WireHostCreateDirectoryResult,
    },
    schema_is_supported,
};

use crate::ipc::{ClientControl, RemoteError};

fn require_schema(schema: u32) -> Result<(), RequestError> {
    if schema_is_supported(schema) {
        Ok(())
    } else {
        Err(RequestError::Operation(BackendError::new(
            ErrorCode::Unsupported,
            "unsupported host directory schema",
        )))
    }
}

impl ClientControl {
    pub fn host_browse_directories(
        &self,
        service: &ServiceId,
        query: String,
        limit: u32,
    ) -> Result<WireHostBrowseDirectoriesResult, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let result: WireHostBrowseDirectoriesResult = lane.requests.call(
            OPERATION_HOST_BROWSE_DIRECTORIES,
            serde_json::to_value(WireHostBrowseDirectoriesRequest {
                schema: lane.schema(),
                service: service.into(),
                query,
                limit,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(result.schema)?;
        Ok(result)
    }

    pub fn host_create_directory(
        &self,
        service: &ServiceId,
        parent: String,
        name: String,
    ) -> Result<WireHostCreateDirectoryResult, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let result: WireHostCreateDirectoryResult = lane.requests.call(
            OPERATION_HOST_CREATE_DIRECTORY,
            serde_json::to_value(WireHostCreateDirectoryRequest {
                schema: lane.schema(),
                service: service.into(),
                parent,
                name,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(result.schema)?;
        Ok(result)
    }

    pub fn host_clone_repository(
        &self,
        service: &ServiceId,
        url: String,
        parent: String,
        folder_name: Option<String>,
    ) -> Result<WireHostCloneRepositoryResult, RemoteError> {
        let lane = self.registry_client_at(service)?;
        let result: WireHostCloneRepositoryResult = lane.requests.call(
            OPERATION_HOST_CLONE_REPOSITORY,
            serde_json::to_value(WireHostCloneRepositoryRequest {
                schema: lane.schema(),
                service: service.into(),
                url,
                parent,
                folder_name,
            })
            .map_err(|e| RemoteError::from(RequestError::from(e)))?,
        )?;
        require_schema(result.schema)?;
        Ok(result)
    }
}
