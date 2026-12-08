use std::path::Path;

use super::{
    UI_CRATES,
    scanner::{is_test_module_file, member_source, rust_files, source, tokens},
};

#[test]
fn old_flat_ui_owners_are_gone() {
    for owner in UI_CRATES {
        for name in [
            "session_controller.rs",
            "session_panel.rs",
            "session_resource.rs",
            "host.rs",
            "resource.rs",
            "controller/native_drafts.rs",
            "controller/native_queue.rs",
            "controller/native_actions.rs",
            "workspace_dock.rs",
            "workspace_navigator.rs",
            "appearance.rs",
            "ui.rs",
            "ui",
        ] {
            // The plugin crate uses host.rs to export the registry and dispatch modules.
            if *owner == "octarium-ui-plugin" && name == "host.rs" {
                continue;
            }
            let path = member_source(owner, name);
            assert!(
                !path.exists(),
                "move the obsolete owner or wrapper out of {}",
                path.display()
            );
        }
    }
    for name in [
        "panel/markdown.rs",
        "panel/markdown",
        "panel/retained_text.rs",
        "panel/retained_text",
        "panel/observed_stream.rs",
    ] {
        let path = member_source("octarium-ui-sessions", name);
        assert!(
            !path.exists(),
            "{} belongs to the Text or Subagents owner",
            path.display()
        );
    }
    // Session modules live under their business owner: `reading`, `window`,
    // `controller`, or `plugin`, never as flat feature modules.
    for name in [
        "agent_selection.rs",
        "context_usage.rs",
        "draft.rs",
        "first_prompt.rs",
        "history.rs",
        "history_feedback.rs",
        "kind.rs",
        "publication.rs",
        "plugin/tab.rs",
        "row.rs",
        "tab.rs",
        "transcript.rs",
        "transport.rs",
        "viewport_cache.rs",
    ] {
        let path = member_source("octarium-ui-sessions", name);
        assert!(
            !path.exists(),
            "{} belongs under its business owner module",
            path.display()
        );
    }
}

#[test]
fn reviewed_feature_hierarchy_exists() {
    let required = [
        ("octarium-ui-sessions", "controller.rs"),
        ("octarium-ui-sessions", "controller/transport.rs"),
        ("octarium-ui-sessions", "reading.rs"),
        ("octarium-ui-sessions", "reading/history.rs"),
        ("octarium-ui-sessions", "reading/transcript.rs"),
        ("octarium-ui-sessions", "window/tab.rs"),
        ("octarium-ui-sessions", "window/tab/host.rs"),
        ("octarium-ui-sessions", "plugin/invalidations.rs"),
        ("octarium-ui-sessions", "controller/custody.rs"),
        ("octarium-ui-sessions", "controller/drafts.rs"),
        ("octarium-ui-sessions", "controller/queue.rs"),
        ("octarium-ui-sessions", "controller/actions.rs"),
        ("octarium-ui-sessions", "controller/permissions.rs"),
        ("octarium-ui-sessions", "controller/workspace.rs"),
        ("octarium-ui-sessions", "controller/workspace/client.rs"),
        ("octarium-ui-sessions", "subagents.rs"),
        ("octarium-ui-sessions", "subagents/stream.rs"),
        ("octarium-ui-sessions", "subagents/model.rs"),
        ("octarium-sessions", "resource.rs"),
        ("octarium-sessions", "resource/state.rs"),
        ("octarium-sessions", "resource/routing.rs"),
        ("octarium-sessions", "resource/workspace.rs"),
        ("octarium-ui-files", "navigator.rs"),
        ("octarium-ui-files", "browser.rs"),
        ("octarium-ui-files", "editor.rs"),
        ("octarium-ui-files", "editor/source.rs"),
        ("octarium-ui-git", "reader.rs"),
        ("octarium-ui-files", "view.rs"),
        ("octarium-ui-files", "copy.rs"),
        ("octarium-ui-settings", "state.rs"),
        ("octarium-ui-settings", "preferences.rs"),
        ("octarium-ui-settings", "selection.rs"),
        ("octarium-ui-settings", "view/panel.rs"),
        ("octarium-ui-text", "document.rs"),
        ("octarium-ui-text", "markdown.rs"),
        ("octarium-ui-text", "retained_text.rs"),
        ("octarium-ui-terminal", "settlement.rs"),
        ("octarium-ui-terminal", "controller.rs"),
        ("octarium-ui-terminal", "pty.rs"),
        ("octarium-ui-terminal", "view.rs"),
        ("octarium-ui-sessions", "controller/mailbox.rs"),
        ("octarium-ui-terminal", "input_protocol.rs"),
        ("octarium-ui-terminal", "frame.rs"),
        ("octarium-ui-syntax", "registry.rs"),
        ("octarium-ui-syntax", "parsing.rs"),
        ("octarium-ui-syntax", "preview.rs"),
        ("octarium-ui-syntax", "service.rs"),
        ("octarium-ui-syntax", "editor.rs"),
        ("octarium-ui-theme", "lib.rs"),
    ];
    let missing: Vec<_> = required
        .iter()
        .filter(|(owner, name)| !member_source(owner, name).is_file())
        .map(|(owner, name)| format!("{owner}/src/{name}"))
        .collect();
    assert!(
        missing.is_empty(),
        "missing reviewed UI modules: {}",
        missing.join(", ")
    );
}

#[test]
fn session_controller_observes_without_execution_authority() {
    // The one SessionController owns observation and client custody only;
    // Backend keeps runtime execution, reducers and history application.
    let files: Vec<_> = rust_files(&member_source("octarium-ui-sessions", ""))
        .into_iter()
        .filter(|file| !is_test_module_file(file))
        .collect();
    assert!(!files.is_empty(), "ui-sessions sources must be readable");
    for file in files {
        let text = source(&file);
        // Inline test fixtures follow the first `#[cfg(test)]`; they are not
        // production ownership.
        let production = text.split("#[cfg(test)]").next().unwrap_or_default();
        let words = tokens(production);
        let in_subagents = file
            .components()
            .any(|part| part.as_os_str() == "subagents");
        for forbidden in [
            "octarium_pi",
            "SessionResource",
            "RuntimeSupervisor",
            "ConversationState",
            "RpcResponse",
            "apply_pi_event",
            "route_runtime_event",
            "apply_history_batch",
            "OwnedSessionHost",
            "SessionHost",
        ] {
            if in_subagents && matches!(forbidden, "ConversationState" | "apply_history_batch") {
                // Subagents child reading replays immutable child ancestry via domain-layer
                // `ConversationState::apply_history_batch` without session or runtime authority.
                continue;
            }
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} must not own {forbidden}",
                file.display()
            );
        }
    }
}

#[test]
fn moved_feature_owners_stay_in_their_crates() {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/runtime");
    for retired in [
        "session/lane.rs",
        "session/lane",
        "files/wake.rs",
        "project.rs",
        "workspace/controller/naming.rs",
    ] {
        let path = runtime.join(retired);
        assert!(!path.exists(), "{} must stay retired", path.display());
    }
    // Files, Syntax, Settings and Terminal own worker, state and views in their
    // crates; the client keeps bootstrap, IPC adapters and App navigation only.
    let nsh = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/nsh");
    for moved in [
        "controller/files.rs",
        "controller/files",
        "controller/editor.rs",
        "controller/editor",
        "controller/git.rs",
        "controller/preferences.rs",
        "controller/preferences",
        "controller/syntax.rs",
        "controller/syntax",
        "controller/terminal.rs",
        "controller/terminal",
        "window/session.rs",
        "window/session",
        "ui/terminal.rs",
        "ui/terminal",
        "ui/files.rs",
        "ui/files",
        "ui/editor.rs",
        "ui/editor",
        "ui/hosts.rs",
        "ui/hosts",
        "ui/git.rs",
        "ui/settings.rs",
        "ui/settings",
        "ui/syntax.rs",
    ] {
        let path = nsh.join(moved);
        assert!(
            !path.exists(),
            "{} belongs to its feature crate, not the client",
            path.display()
        );
    }
    // The idle FilePolicy adapter family is retired; the editor keeps the one
    // FileResource per Document.
    for retired in ["client.rs", "client"] {
        let path = member_source("octarium-ui-files", retired);
        assert!(!path.exists(), "{} must stay retired", path.display());
    }
}
