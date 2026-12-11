//! The client's one plugin list.
//!
//! Every feature the window mounts is described here exactly once, with the
//! ports and runtime handles it needs injected at construction. The window
//! itself only knows the generic kernel in `octarium_ui_window`; it never
//! matches on a business kind.

use std::{cell::RefCell, path::Path, rc::Rc};

use nsh_core::prelude::{SignalEquals, computed, signal_with};
use octarium_ui_plugin::compose::Plugin;
use octarium_ui_plugin_wire::{KindId, PluginManifest};
use octarium_ui_settings::view::panel::SettingsPanel;
use octarium_ui_window::plugin::WindowPlugin;

use super::window::{ViewState, feature_states};

/// The explicit ports and installed runtime handles the plugin list captures.
///
/// A feature crate never sees this struct: it receives only its own port and
/// handle through the closure that builds it.
pub(crate) struct ClientDeps {
    /// The window ports (`WindowCommands` and the feature service ports).
    pub(crate) window: ViewState,
    /// The Settings page's panel, owned by the shell; absent in headless
    /// tests that mount only tab logic.
    pub(crate) settings: Option<SettingsPanel>,
    /// The Git runtime handle, or `None` while offline.
    pub(crate) git: Option<octarium_ui_git::plugin::GitHandle>,
}

/// One line per feature: this is the whole composition root.
pub(crate) fn plugins(deps: &ClientDeps) -> Vec<Plugin> {
    vec![
        settings_plugin(deps.settings.clone()),
        octarium_ui_browser::plugin::plugin(browser_services(&deps.window)),
        octarium_ui_git::kernel::plugin(git_services(&deps.window), deps.git.clone()),
        files_plugin(deps),
        sessions_plugin(deps),
        terminal_plugin(deps),
    ]
}

/// Terminal contributes its tab and the native dock it renders into.
fn terminal_plugin(deps: &ClientDeps) -> Plugin {
    let state = deps.window.clone();
    let workspace = {
        let state = state.clone();
        Rc::new(move || state.selected_workspace.get_untracked())
            as octarium_ui_terminal::kernel::WorkspaceSource
    };
    octarium_ui_terminal::kernel::plugin(terminal_services(&state), workspace)
}

fn terminal_services(state: &ViewState) -> octarium_ui_terminal::kernel::TerminalServices {
    use octarium_ui_terminal::{
        binding::TerminalHandle,
        kernel::{TerminalServices, TerminalTabs},
    };

    let handle: Option<TerminalHandle<crate::RemoteWorkspace>> = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>())
        .cloned();
    let close_requirement = handle.clone();
    let close_summary = handle.clone();
    let confirms = handle.clone();
    let admit = handle.clone();
    let saved = handle.clone();
    let restore = handle.clone();
    let bindings = handle;
    let unopened = state.clone();
    let settle = state.clone();
    let focus = state.clone();
    let open = state.clone();
    let select = state.clone();
    let drop = state.clone();
    let has_leaf = state.clone();
    TerminalServices {
        copy: state.shell_copy(),
        close_requirement: Rc::new(move |request, projections| {
            octarium_ui_terminal::window::terminal_close_requirement(
                &TerminalTabs::item(request, None),
                close_requirement.as_ref(),
                projections,
            )
        }),
        close_summary: Rc::new(move |items, projections| {
            octarium_ui_terminal::window::terminal_close_summary(
                Some(items),
                close_summary.as_ref(),
                projections,
            )
        }),
        confirms_close: Rc::new(move |resource, projections| {
            octarium_ui_terminal::window::confirms_terminal_close(
                confirms.as_ref(),
                projections,
                resource,
            )
        }),
        unopened: Rc::new(move |request| unopened_terminal(&unopened, request)),
        admit_close: Rc::new(move |id, _workspace, resource| {
            let terminal = admit.as_ref().ok_or("Terminal owner is unavailable")?;
            octarium_ui_terminal::window::admit_terminal_close(terminal, id, resource)
        }),
        settle_close: Rc::new(move |resource, phase| {
            settle.close_settle(&octarium_ui_terminal::view::KIND_ID, resource, phase)
        }),
        focus: Rc::new(move |request| focus.request_terminal_focus(request)),
        open_terminal: Rc::new(move |leaf, agent| {
            let target = leaf
                .map(|leaf| open.for_leaf(leaf.0))
                .unwrap_or_else(|| open.clone());
            crate::nsh::window::pane::projection::Pane::new(&target).open_terminal_kind(agent);
        }),
        select_terminal: Rc::new(move |request, leaf| {
            let target = leaf
                .map(|leaf| select.for_leaf(leaf.0))
                .unwrap_or_else(|| select.clone());
            crate::nsh::window::pane::projection::Pane::new(&target)
                .select_terminal_binding(request);
        }),
        after_drop: Rc::new(move |item, leaf| {
            let target = leaf
                .map(|leaf| drop.for_leaf(leaf.0))
                .unwrap_or_else(|| drop.clone());
            // The source removal can dispose the drag listener's owner when the
            // batch flushes. Select the dropped terminal directly; dispatching the
            // kind again would call this service back.
            crate::nsh::window::pane::projection::Pane::new(&target).select(item.clone());
        }),
        saved: Rc::new(move |request| {
            octarium_ui_terminal::window::saved_terminal(
                saved.as_ref(),
                &TerminalTabs::item(request, None),
            )
        }),
        restore: Rc::new(move |request, workspace, service, identity| {
            let terminal = restore.as_ref().ok_or("Terminal workspace unavailable")?;
            let service = service.ok_or("Terminal service unavailable")?;
            octarium_ui_terminal::window::restore_terminal_tab(
                Some(terminal),
                request,
                workspace,
                service,
                identity,
            )
            .map(|item| item.and_then(|item| TerminalTabs::request(&item)))
        }),
        bindings: Rc::new(move || {
            bindings.as_ref()?.active_bindings().map(|live| {
                live.iter()
                    .map(octarium_ui_terminal::binding::BindingView::from)
                    .collect()
            })
        }),
        font: computed(octarium_ui_terminal::view::TerminalFont::default),
        has_leaf: Rc::new(move |leaf| has_leaf.topology.with_untracked(|tree| tree.contains(leaf))),
        clip_guard: Rc::new(|| {
            Box::new(crate::nsh::framework::host::NativeClips::capture().enter())
        }),
        actions: Rc::new(|_, _| {
            unreachable!("terminal dock actions are mounted with the terminal dock")
        }),
    }
}

fn unopened_terminal(_state: &ViewState, request: u64) -> bool {
    feature_states()
        .terminal
        .as_ref()
        .is_some_and(|terminal| terminal.is_remembered_closed(request))
}

/// Files contributes its tab and the window state other features read.
fn files_plugin(deps: &ClientDeps) -> Plugin {
    let host: Rc<dyn octarium_ui_files::plugin::kernel::FilesHost> = Rc::new(deps.window.clone());
    let handle = deps
        .window
        .connection
        .as_ref()
        .and_then(|connection| {
            connection.feature::<octarium_ui_files::runtime::FilesHandle<crate::RemoteWorkspace>>()
        })
        .cloned();
    octarium_ui_files::plugin::kernel::plugin::<crate::RemoteWorkspace>(host, handle)
}

/// Sessions contributes its tab and the session store the shell reads.
fn sessions_plugin(deps: &ClientDeps) -> Plugin {
    let handle = deps
        .window
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<octarium_ui_sessions::plugin::SessionsHandle>())
        .cloned();
    Plugin::new(PluginManifest::builtin(
        "octarium.sessions",
        octarium_ui_sessions::plugin::workspace_window::kinds(),
    ))
    .window(octarium_ui_sessions::plugin::workspace_window::window(
        handle,
    ))
}

/// The client services the browser plugin needs.
fn browser_services(state: &ViewState) -> octarium_ui_browser::plugin::BrowserServices {
    let links = state.clone();
    let feedback = state.clone();
    let mut services = octarium_ui_browser::plugin::BrowserServices::new(
        move |workspace, action| request_links(&links, workspace, action),
        move |message, level| feedback.report_feedback(message, level),
    );
    if let Some(copy) = state.shell_copy() {
        services = services.with_copy(copy);
    }
    services
}

/// The client services the Git plugin needs.
pub(crate) fn git_services(state: &ViewState) -> octarium_ui_git::kernel::GitServices {
    let connected = state.clone();
    let active = state.clone();
    let maximized = state.clone();
    let composing = state.clone();
    let open_tab = state.clone();
    let open_worktree = state.clone();
    let toggle = state.clone();
    octarium_ui_git::kernel::GitServices {
        connected: Rc::new(move || connected.connection.is_some()),
        copy: state.shell_copy().unwrap_or_else(|| {
            let fallback = octarium_i18n::I18n::new(Default::default());
            signal_with(Rc::new(RefCell::new(fallback)), SignalEquals::Never).read_only()
        }),
        active: Rc::new(move || active.is_active()),
        maximized: Rc::new(move || {
            let state = maximized.clone();
            let leaf = maximized.leaf_id();
            computed(move || state.maximized_leaf.get() == Some(leaf))
        }),
        composing: Rc::new(move || composing.composition_blocked()),
        submit: state.git_submit(),
        open_tab: Rc::new(move |tab| {
            let Some(workspace) = open_tab.selected_workspace.get_untracked() else {
                return;
            };
            let item = octarium_ui_git::kernel::item(tab);
            let leaf = open_tab.leaf_id();
            open_tab
                .placements
                .update(|placements| placements.place_item(&workspace, &item, leaf));
        }),
        open_worktree: Rc::new(move |path: &Path| {
            let existing = open_worktree.model.with_untracked(|model| {
                let backend = model
                    .selected
                    .as_ref()
                    .map(|key| key.backend.clone())
                    .or_else(|| model.workspaces.first().map(|row| row.key.backend.clone()))?;
                let mut rows = model
                    .workspaces
                    .iter()
                    .filter(|row| row.key.backend == backend && row.project_id.as_path() == path);
                let row = rows.next()?;
                rows.next().is_none().then(|| row.key.clone())
            });
            match existing {
                Some(key) => open_worktree.select_workspace(key),
                None => open_worktree.register_project_at(path.to_path_buf()),
            }
        }),
        toggle_maximized: Rc::new(move || {
            if toggle.navigation_blocked() {
                return;
            }
            toggle.activate();
            let leaf = toggle.leaf_id();
            toggle.maximized_leaf.update(|current| {
                *current = if *current == Some(leaf) {
                    None
                } else {
                    Some(leaf)
                };
            });
        }),
    }
}

/// One workspace links RPC, with the window's timeout and error mapping.
pub(crate) fn request_links(
    state: &ViewState,
    workspace: &octarium_api::WorkspaceKey,
    action: octarium_api::workspace::BrowserLinksAction,
) -> Option<octarium_ui_browser::window::LinksReplyFuture> {
    let requests = state
        .connection
        .as_ref()
        .and_then(|connection| connection.workspace_lane(workspace))?
        .requests()
        .clone();
    let workspace = workspace.clone();
    Some(Box::pin(async move {
        let joined = crate::async_runtime::spawn(async move {
            tokio::time::timeout(
                std::time::Duration::from_secs(8),
                octarium_ui_browser::ipc::browser_links(&requests, &workspace, action),
            )
            .await
        })
        .await
        .map_err(|error| error.to_string())?;
        let reply = joined.map_err(|elapsed| elapsed.to_string())?;
        reply.map_err(|error| error.to_string())
    }))
}

/// Settings contributes its page and nothing else.
fn settings_plugin(panel: Option<SettingsPanel>) -> Plugin {
    let mut plugin = Plugin::new(PluginManifest::builtin(
        "octarium.settings",
        std::iter::empty::<KindId>(),
    ));
    if let Some(panel) = panel {
        plugin = plugin.window(Box::new(move |_install| {
            Ok(WindowPlugin::new().page(octarium_ui_settings::view::page(panel.clone())))
        }));
    }
    plugin
}
