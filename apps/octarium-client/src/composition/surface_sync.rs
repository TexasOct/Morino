//! L5 feature-crate adapter bridging `octarium-ui-{sessions,terminal,files,git,browser}`
//! identities and metadata tables with the shell's neutral `SurfaceSync` coordinator.

use std::{collections::HashMap, rc::Rc};

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{
    BrowserTabId, BrowserUrl, ClientFormFactor, SyncedTabKey, SyncedTabPayload, TerminalAgentKind,
    WorkspaceFileId, WorkspaceTabsState, WorkspaceTerminalId,
};
use octarium_ui_browser::{surface::BROWSER_KIND, window::BrowserWindowState};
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

pub(crate) type BrowserNavSyncCallback =
    Rc<dyn Fn(WorkspaceKey, BrowserTabId, Option<String>, Option<String>)>;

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
        SyncedTabKey::Browser { browser } => octarium_ui_browser::tab::resource(browser),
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
            let browser = octarium_ui_browser::tab::tab_id(resource)?;
            Some(SyncedTabKey::Browser { browser })
        }
        _ => None,
    }
}

pub(crate) fn terminal_persisted_label(
    workspace: &WorkspaceKey,
    terminal: &WorkspaceTerminalId,
    agent: Option<TerminalAgentKind>,
) -> Option<String> {
    encode_saved_terminal_label(workspace, terminal, agent)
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
            let (url, page_title) = browser_tab_snapshot(services, workspace, browser);
            let title = page_title.clone().unwrap_or_else(|| {
                if url.is_empty() {
                    "Browser".to_owned()
                } else {
                    url.clone()
                }
            });
            Some(WireSurfaceMutation::OpenTab {
                workspace: wire_ws,
                key: key.clone(),
                title,
                payload: SyncedTabPayload::Browser { url, page_title },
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
    if let Some(browser) = services.service::<BrowserWindowState>() {
        for record in &ws_tabs.tabs {
            if let (
                SyncedTabKey::Browser { browser: id },
                SyncedTabPayload::Browser { url, page_title },
            ) = (&record.key, &record.payload)
            {
                let parsed_url = BrowserUrl::parse(url);
                browser.apply_remote_state(
                    workspace.clone(),
                    id.clone(),
                    parsed_url,
                    page_title.clone(),
                );
            }
        }
    }
}

pub(crate) fn install_browser_nav_sync(
    services: &ServiceContainer,
    handler: BrowserNavSyncCallback,
) {
    if let Some(browser_state) = services.service::<BrowserWindowState>() {
        browser_state.set_local_nav_handler(Some(Rc::new(move |ws, id, url, page_title| {
            handler(ws, id, url.map(|u| u.as_str().to_owned()), page_title);
        })));
    }
}

pub(crate) fn clear_browser_nav_sync(services: &ServiceContainer) {
    if let Some(browser_state) = services.service::<BrowserWindowState>() {
        browser_state.set_local_nav_handler(None);
    }
}

pub(crate) fn browser_tab_snapshot(
    services: &ServiceContainer,
    workspace: &WorkspaceKey,
    id: &BrowserTabId,
) -> (String, Option<String>) {
    let Some(browser_state) = services.service::<BrowserWindowState>() else {
        return (String::new(), None);
    };
    let url = browser_state
        .url(workspace, id)
        .map(|u| u.as_str().to_owned())
        .unwrap_or_default();
    let title = browser_state.title(workspace, id);
    (url, title)
}
