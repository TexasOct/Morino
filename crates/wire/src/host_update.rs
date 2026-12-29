//! Sanitized host application metadata, version inspection, and safe upgrade contracts.
use serde::{Deserialize, Serialize};

use crate::{catalog::WireUpdateChannel, ids::WireServiceId};

pub const OPERATION_HOST_UPDATE_STATUS: &str = "host.update_status";
pub const OPERATION_HOST_UPDATE_CHECK: &str = "host.update_check";
pub const OPERATION_HOST_UPDATE_APPLY: &str = "host.update_apply";
pub const OPERATION_HOST_UPDATE_SET_CHANNEL: &str = "host.update_set_channel";
pub const OPERATION_HOST_UPDATE_OBSERVE: &str = "host.update_observe";

/// Honest installation topology reported by a host so clients only offer
/// upgrades that the target deployment can safely execute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireHostInstallMode {
    BundledDesktop,
    StandaloneSupervised,
    #[default]
    StandaloneUnsupervised,
    Container,
    External,
}

impl WireHostInstallMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BundledDesktop => "bundled_desktop",
            Self::StandaloneSupervised => "standalone_supervised",
            Self::StandaloneUnsupervised => "standalone_unsupervised",
            Self::Container => "container",
            Self::External => "external",
        }
    }
}

/// Application version and upgrade capability projected onto `WireBootstrap`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHostAppInfo {
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub channel: WireUpdateChannel,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub install_mode: WireHostInstallMode,
    #[serde(default)]
    pub can_upgrade: bool,
}

/// Progress state of a host update check or apply operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireHostUpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        latest_version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_notes: Option<String>,
    },
    Downloading {
        latest_version: String,
        downloaded_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
    },
    Installing {
        latest_version: String,
    },
    Restarting {
        latest_version: String,
    },
    Failed {
        message: String,
    },
}

/// Sanitized host update snapshot returned by `host.update_*` and `host.update_observe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHostUpdateSnapshot {
    pub schema: u32,
    pub current_version: String,
    pub channel: WireUpdateChannel,
    pub target: String,
    pub install_mode: WireHostInstallMode,
    pub can_upgrade: bool,
    pub state: WireHostUpdateState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at_unix: Option<u64>,
}

/// Request payload for `host.update_status` and `host.update_check`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostUpdateServiceRequest {
    pub schema: u32,
    pub service: WireServiceId,
}

/// Request payload for `host.update_apply`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostUpdateApplyRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub target_version: String,
}

/// Request payload for `host.update_set_channel`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostUpdateSetChannelRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub channel: WireUpdateChannel,
}

/// Request payload for `host.update_observe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHostUpdateObserveRequest {
    pub schema: u32,
    pub service: WireServiceId,
    pub subscription: u64,
}
