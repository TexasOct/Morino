use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_i18n::I18n;
use octarium_i18n::message::UiValue;
use octarium_ui_theme::style::dimension;

use super::*;

mod activity;
pub(super) mod commands;
mod geometry;
mod metadata;

fn key(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("tabs-test").expect("valid backend"),
            workspace: WorkspaceId::parse("workspace").expect("valid workspace"),
        },
        session: SessionId::new(name),
    }
}

#[test]
fn session_callback_refuses_disconnected_or_replaced_request() {
    let mut model = Model::connecting(1);
    let identity = Identity {
        key: key("a"),
        request: 1,
        service: None,
        incarnation: Some(1),
    };
    assert!(!identity.present(&model, &[]));
    model.connected = true;
    model.selected = Some(identity.key.workspace.clone());
    // No observed service/incarnation is never a focus capability.
    assert!(!identity.present(&model, &[]));
    model.request = 2;
    assert!(!identity.present(&model, &[]));
}

#[test]
fn menu_scope_cannot_follow_a_workspace_or_request_change() {
    let mut model = Model::connecting(7);
    model.selected = Some(key("a").workspace);
    let scope = MenuScope::capture(&model);
    assert!(scope.present(&model));
    model.request = 8;
    assert!(!scope.present(&model));
    model.request = 7;
    model.selected = None;
    assert!(!scope.present(&model));
    assert!(!MenuScope::capture(&model).present(&model));
    model.selected = Some(WorkspaceKey {
        backend: BackendId::parse("tabs-test").expect("valid backend"),
        workspace: WorkspaceId::parse("other").expect("valid workspace"),
    });
    assert!(!scope.present(&model));
}

#[test]
fn shell_catalog_block_formats_in_both_locales_without_fallback() {
    use octarium_domain::settings::locale::SupportedLocale;
    let simple = [
        MessageId::ShellBrand,
        MessageId::ShellSeparator,
        MessageId::WorkspacePanelOptions,
        MessageId::ShellOpenTerminal,
        MessageId::ShellCloseCurrentTab,
        MessageId::ShellCloseOtherFiles,
        MessageId::ShellCloseTerminal,
        MessageId::ShellFilesUnavailable,
        MessageId::ShellFinishComposing,
        MessageId::ShellEditorUnavailable,
        MessageId::ShellNoWorkspace,
        MessageId::ShellNoWorkspaceDetail,
        MessageId::ShellNoSessions,
        MessageId::ShellNoSessionsDetail,
        MessageId::ShellChooseSession,
        MessageId::ShellChooseSessionDetail,
    ];
    let named = [
        MessageId::ShellExpandProject,
        MessageId::ShellCollapseProject,
        MessageId::ShellSelectWorkspace,
        MessageId::ShellSelectFile,
        MessageId::ShellCloseFile,
    ];
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut i18n = I18n::new(locale);
        for id in simple {
            let text = i18n.tr(id, &[]);
            assert!(!text.is_empty());
            assert_ne!(text, id.key());
        }
        for id in named {
            let text = i18n.tr(id, &[("title", UiValue::Text("外部 title".into()))]);
            assert!(text.contains("外部 title"));
        }
        assert!(i18n.diagnostics().is_empty());
    }
}

#[test]
fn result_status_copy_is_localized_without_fallback() {
    use octarium_domain::settings::locale::SupportedLocale;
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut i18n = I18n::new(locale);
        for id in [
            MessageId::SessionUnreadActivity,
            MessageId::TerminalAgentTurnEnded,
            MessageId::TerminalAgentTurnFailed,
            MessageId::TerminalAgentTurnInterrupted,
        ] {
            assert_ne!(i18n.tr(id, &[]), id.key());
        }
        assert!(i18n.diagnostics().is_empty());
    }
}
