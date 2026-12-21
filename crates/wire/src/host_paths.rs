//! Wire protocol for daemon-proxied host directory browsing, folder creation,
//! and repository cloning used by the Add Project dialog.
//!
//! These operations require an authenticated connection (`LocalToken`,
//! `LoopbackTls`, or `PairedDevice`) and never grant unrestricted file reads.
use serde::{Deserialize, Serialize};

use crate::ids::{WirePath, WireServiceId};

pub const OPERATION_HOST_BROWSE_DIRECTORIES: &str = "host.browse_directories";
pub const OPERATION_HOST_CREATE_DIRECTORY: &str = "host.create_directory";
pub const OPERATION_HOST_CLONE_REPOSITORY: &str = "host.clone_repository";

pub const MAX_HOST_DIRECTORY_QUERY_BYTES: usize = 512;
pub const MAX_HOST_DIRECTORY_LIMIT: u32 = 40;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostBrowseDirectoriesRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub query: String,
    pub limit: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostDirectoryEntry {
    pub path: WirePath,
    pub display_path: String,
    pub name: String,
    pub is_git_repo: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostBrowseDirectoriesResult {
    pub schema: u32,
    pub home_dir: WirePath,
    pub default_parent_dir: WirePath,
    pub entries: Vec<WireHostDirectoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostCreateDirectoryRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub parent: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostCreateDirectoryResult {
    pub schema: u32,
    pub path: WirePath,
    pub display_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostCloneRepositoryRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub url: String,
    pub parent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostCloneRepositoryResult {
    pub schema: u32,
    pub path: WirePath,
    pub display_path: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WIRE_SCHEMA_VERSION, ids::WireBackendId};

    fn service() -> WireServiceId {
        WireServiceId {
            backend: WireBackendId {
                value: "backend-1".into(),
            },
            epoch: 7,
        }
    }

    #[test]
    fn host_path_dtos_round_trip_and_reject_unknown_fields() {
        let browse = WireHostBrowseDirectoriesRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            query: "~/Workspace/".into(),
            limit: 20,
        };
        let encoded = serde_json::to_value(&browse).unwrap();
        let decoded: WireHostBrowseDirectoriesRequest = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, browse);

        let browse_result = WireHostBrowseDirectoriesResult {
            schema: WIRE_SCHEMA_VERSION,
            home_dir: WirePath::new("/home/alice").unwrap(),
            default_parent_dir: WirePath::new("/home/alice/Workspace").unwrap(),
            entries: vec![WireHostDirectoryEntry {
                path: WirePath::new("/home/alice/Workspace/morino").unwrap(),
                display_path: "~/Workspace/morino".into(),
                name: "morino".into(),
                is_git_repo: true,
            }],
        };
        let encoded = serde_json::to_value(&browse_result).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostBrowseDirectoriesResult>(encoded).unwrap(),
            browse_result
        );

        let create = WireHostCreateDirectoryRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            parent: "~/Workspace".into(),
            name: "demo".into(),
        };
        let mut bad = serde_json::to_value(&create).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostCreateDirectoryRequest>(bad.clone()).unwrap(),
            create
        );
        bad["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<WireHostCreateDirectoryRequest>(bad).is_err());

        let clone = WireHostCloneRepositoryRequest {
            schema: WIRE_SCHEMA_VERSION,
            service: service(),
            url: "https://github.com/example/repo.git".into(),
            parent: "~/Workspace".into(),
            folder_name: None,
        };
        let mut bad_clone = serde_json::to_value(&clone).unwrap();
        assert_eq!(
            serde_json::from_value::<WireHostCloneRepositoryRequest>(bad_clone.clone()).unwrap(),
            clone
        );
        bad_clone["unexpected"] = serde_json::json!(1);
        assert!(serde_json::from_value::<WireHostCloneRepositoryRequest>(bad_clone).is_err());

        let created = WireHostCreateDirectoryResult {
            schema: WIRE_SCHEMA_VERSION,
            path: WirePath::new("/home/alice/Workspace/demo").unwrap(),
            display_path: "~/Workspace/demo".into(),
        };
        assert_eq!(
            serde_json::from_value::<WireHostCreateDirectoryResult>(
                serde_json::to_value(&created).unwrap()
            )
            .unwrap(),
            created
        );

        let cloned = WireHostCloneRepositoryResult {
            schema: WIRE_SCHEMA_VERSION,
            path: WirePath::new("/home/alice/Workspace/repo").unwrap(),
            display_path: "~/Workspace/repo".into(),
        };
        assert_eq!(
            serde_json::from_value::<WireHostCloneRepositoryResult>(
                serde_json::to_value(&cloned).unwrap()
            )
            .unwrap(),
            cloned
        );
    }
}
