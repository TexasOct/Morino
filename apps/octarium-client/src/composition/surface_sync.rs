//! L5 feature-crate adapter bridging `octarium-ui-{sessions,terminal,files,git,browser}`
//! identities and metadata tables with the shell's neutral `SurfaceSync` coordinator.

use std::collections::HashMap;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{
    ClientFormFactor, SyncedTabKey, SyncedTabPayload, SyncedTabRecord, WorkspaceFileId,
    WorkspaceTabsState, WorkspaceTerminalId,
};
use octarium_ui_browser::{
    BROWSER_KIND, resource as browser_resource, sync as browser_sync, tab_id as browser_tab_id,
};
use octarium_ui_files::{plugin::identity::tab_key, surface::FILE_KIND};
use octarium_ui_git::surface::GIT_KIND;
use octarium_ui_sessions::{
    surface::SESSION_KIND,
    window::identity::{resource, session},
};
use octarium_ui_surface::plugin::{ResourceKey, ServiceContainer};
use octarium_ui_terminal::surface::{
    SyncedTerminalInfo, SyncedTerminalMetadata, TERMINAL_KIND, encode_saved_terminal_label,
};
use octarium_wire::{ids::WireWorkspaceKey, surface::WireSurfaceMutation};
use serde::Deserialize;

pub(crate) fn static_kind_for(kind: &str) -> Option<&'static str> {
    match kind {
        SESSION_KIND => Some(SESSION_KIND),
        TERMINAL_KIND => Some(TERMINAL_KIND),
        FILE_KIND => Some(FILE_KIND),
        GIT_KIND => Some(GIT_KIND),
        BROWSER_KIND => Some(BROWSER_KIND),
        _ => None,
    }
}

pub(crate) fn resource_key_for_synced_tab(
    workspace: &WorkspaceKey,
    key: &SyncedTabKey,
) -> ResourceKey {
    match key {
        SyncedTabKey::Session { session } => resource(&SessionKey {
            workspace: workspace.clone(),
            session: session.clone(),
        }),
        SyncedTabKey::Terminal { terminal } => {
            ResourceKey::new(TERMINAL_KIND, terminal.as_str().to_owned())
        }
        SyncedTabKey::File { file } => tab_key(workspace, file),
        SyncedTabKey::Git => ResourceKey::new(
            GIT_KIND,
            serde_json::to_string(workspace).unwrap_or_default(),
        ),
        SyncedTabKey::Browser { browser } => browser_resource(browser),
    }
}

#[derive(Deserialize)]
struct FileResourcePayload {
    #[serde(default)]
    workspace: Option<WorkspaceKey>,
    #[serde(default)]
    file: Option<WorkspaceFileId>,
    #[serde(default)]
    identity: Option<FileIdentityPayload>,
}

#[derive(Deserialize)]
struct FileIdentityPayload {
    workspace: WorkspaceKey,
    file: WorkspaceFileId,
}

pub(crate) fn synced_tab_key_for_resource(
    workspace: &WorkspaceKey,
    resource: &ResourceKey,
) -> Option<SyncedTabKey> {
    match resource.kind {
        SESSION_KIND => {
            let key = session(resource)?;
            (key.workspace == *workspace).then_some(SyncedTabKey::Session {
                session: key.session,
            })
        }
        TERMINAL_KIND => {
            if resource.key.parse::<u64>().is_ok() {
                return None;
            }
            let terminal = WorkspaceTerminalId::parse(&resource.key).ok()?;
            Some(SyncedTabKey::Terminal { terminal })
        }
        FILE_KIND => {
            let payload = serde_json::from_str::<FileResourcePayload>(&resource.key).ok()?;
            let (ws, file) = if let Some(identity) = payload.identity {
                (identity.workspace, identity.file)
            } else {
                (payload.workspace?, payload.file?)
            };
            (ws == *workspace).then_some(SyncedTabKey::File { file })
        }
        GIT_KIND => {
            let ws = serde_json::from_str::<WorkspaceKey>(&resource.key).ok()?;
            (ws == *workspace).then_some(SyncedTabKey::Git)
        }
        BROWSER_KIND => {
            let browser = browser_tab_id(resource)?;
            Some(SyncedTabKey::Browser { browser })
        }
        _ => None,
    }
}

pub(crate) fn persisted_label(
    workspace: &WorkspaceKey,
    record: &SyncedTabRecord,
) -> Option<String> {
    match (&record.key, &record.payload) {
        (SyncedTabKey::Terminal { terminal }, SyncedTabPayload::Terminal { agent_kind, .. }) => {
            encode_saved_terminal_label(workspace, terminal, *agent_kind)
        }
        (SyncedTabKey::Browser { .. }, SyncedTabPayload::Browser { url, .. }) => {
            browser_sync::persisted_label(url)
        }
        _ => None,
    }
}

pub(crate) fn open_tab_mutation(
    workspace: &WorkspaceKey,
    key: &SyncedTabKey,
    services: &ServiceContainer,
    focus: bool,
    form_factor: ClientFormFactor,
) -> Option<WireSurfaceMutation> {
    let wire_ws = WireWorkspaceKey::from(workspace);
    match key {
        SyncedTabKey::File { file } => {
            let relative_path = file.as_path().to_string_lossy().into_owned();
            let display_name = file
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| relative_path.clone());
            Some(WireSurfaceMutation::OpenTab {
                workspace: wire_ws,
                key: key.clone(),
                title: display_name.clone(),
                payload: SyncedTabPayload::File {
                    relative_path,
                    display_name,
                    deleted: false,
                },
                focus,
                form_factor: Some(form_factor),
            })
        }
        SyncedTabKey::Git => Some(WireSurfaceMutation::OpenTab {
            workspace: wire_ws,
            key: SyncedTabKey::Git,
            title: "Git".to_owned(),
            payload: SyncedTabPayload::Git,
            focus,
            form_factor: Some(form_factor),
        }),
        SyncedTabKey::Browser { browser } => {
            let (title, payload) = browser_sync::open_metadata(services, workspace, browser);
            Some(WireSurfaceMutation::OpenTab {
                workspace: wire_ws,
                key: key.clone(),
                title,
                payload,
                focus,
                form_factor: Some(form_factor),
            })
        }
        // Sessions and terminals are exclusively opened by daemon authority hooks.
        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. } => None,
    }
}

pub(crate) fn apply_workspace_tab_metadata(
    workspace: &WorkspaceKey,
    ws_tabs: &WorkspaceTabsState,
    services: &ServiceContainer,
) {
    if let Some(meta) = services.service::<SyncedTerminalMetadata>() {
        let mut entries = HashMap::new();
        for record in &ws_tabs.tabs {
            if let (
                SyncedTabKey::Terminal { terminal },
                SyncedTabPayload::Terminal {
                    osc_title,
                    agent_kind,
                    status,
                },
            ) = (&record.key, &record.payload)
            {
                entries.insert(
                    terminal.clone(),
                    SyncedTerminalInfo {
                        title: record.title.clone(),
                        osc_title: osc_title.clone(),
                        agent_kind: *agent_kind,
                        status: status.clone(),
                    },
                );
            }
        }
        meta.set_workspace_entries(workspace, entries);
    }
    browser_sync::apply_metadata(services, workspace, ws_tabs);
}

pub(crate) fn install_tab_sync(
    services: &ServiceContainer,
    can_send: impl Fn(&WorkspaceKey) -> bool + 'static,
    send: impl Fn(&WorkspaceKey, WireSurfaceMutation) + 'static,
) {
    browser_sync::install(services, can_send, send);
}

pub(crate) fn close_tab_mutation(
    workspace: &WorkspaceKey,
    key: &SyncedTabKey,
) -> Option<WireSurfaceMutation> {
    match key {
        SyncedTabKey::File { .. } | SyncedTabKey::Git | SyncedTabKey::Browser { .. } => {
            Some(WireSurfaceMutation::CloseTab {
                workspace: WireWorkspaceKey::from(workspace),
                key: key.clone(),
            })
        }
        // Sessions and terminals are exclusively closed by daemon authority hooks.
        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. } => None,
    }
}
