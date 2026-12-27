use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentRunId, TerminalAgentTurn,
        TerminalAgentWork,
    },
};
use morino_domain::{
    settings::locale::SupportedLocale,
    workspace::{TerminalAgentKind, WorkspaceId, WorkspaceTerminalId},
};
use morino_ui_kit::brand::agent_mark;

use super::*;

fn snapshot(kind: TerminalAgentKind) -> TerminalAgentSnapshot {
    let backend = BackendId::parse("local").unwrap();
    TerminalAgentSnapshot::starting(
        TerminalAgentRunId::new(
            ServiceId {
                backend: backend.clone(),
                epoch: 1,
            },
            WorkspaceTerminalId::new(),
            1,
        ),
        WorkspaceKey {
            backend,
            workspace: WorkspaceId::new(),
        },
        kind,
    )
}

#[test]
fn osc_title_drives_tab_label_and_strips_leading_spinners() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        let agent = snapshot(TerminalAgentKind::ClaudeCode);
        let label = label_with_program_and_title(
            &mut copy,
            TerminalTabState::Running,
            None,
            Some(&agent),
            None,
            "⠋ Fix relay auth — Claude Code",
        );
        assert_eq!(label.title, "Fix relay auth — Claude Code");
        assert_eq!(label.close_title, "Fix relay auth — Claude Code");
        assert_eq!(label.agent, agent_mark("claude-code"));
        assert!(
            label
                .accessibility
                .starts_with("Fix relay auth — Claude Code · ")
        );
        assert!(copy.diagnostics().is_empty());
    }
}

#[test]
fn terminal_tab_label_keeps_intent_only_before_running_and_without_osc_title() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        let fallback = terminal_tab_label(&mut copy, TerminalTabState::NotStarted, None, None);
        let status = copy.tr_ref(crate::i18n::TerminalMessage::TerminalNotStarted, &[]);
        assert_eq!(fallback.title, "Terminal");
        assert!(fallback.close_title.is_empty());
        assert_eq!(fallback.agent, None);
        assert_eq!(fallback.accessibility, format!("Terminal · {status}"));
    }

    let mut copy = I18n::new(SupportedLocale::EnUs);
    let intended = terminal_tab_label(
        &mut copy,
        TerminalTabState::Starting,
        Some(TerminalAgentKind::Pi),
        None,
    );
    assert_eq!(intended.title, "Pi");
    assert_eq!(intended.agent, agent_mark("pi"));
    assert_eq!(
        intended.accessibility,
        format!(
            "Pi · {}",
            copy.tr_ref(crate::i18n::TerminalMessage::TerminalStarting, &[])
        )
    );

    let running_no_osc = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        Some(TerminalAgentKind::Pi),
        None,
        None,
        "",
    );
    assert_eq!(running_no_osc.title, "Terminal");
    assert_eq!(running_no_osc.agent, None);

    let mut agent = snapshot(TerminalAgentKind::Codex);
    agent.lifecycle = TerminalAgentLifecycle::StartFailed;
    agent.coverage = TerminalAgentCoverage::Disconnected;
    agent.work = TerminalAgentWork::Working;
    agent.last_turn = TerminalAgentTurn::Failed;
    for (state, lifecycle, status) in [
        (
            TerminalTabState::Failed,
            TerminalAgentLifecycle::StartFailed,
            crate::i18n::TerminalMessage::TerminalAgentStartFailed,
        ),
        (
            TerminalTabState::Exited,
            TerminalAgentLifecycle::Exited,
            crate::i18n::TerminalMessage::TerminalAgentExited,
        ),
        (
            TerminalTabState::Running,
            TerminalAgentLifecycle::Alive,
            crate::i18n::TerminalMessage::TerminalAgentUnknown,
        ),
    ] {
        agent.lifecycle = lifecycle;
        let observed =
            terminal_tab_label(&mut copy, state, Some(TerminalAgentKind::Pi), Some(&agent));
        assert_eq!(observed.agent, None);
        assert_eq!(
            observed.accessibility,
            format!(
                "Terminal · {} · {} · {}",
                crate::i18n::tr(&mut copy, status, &[]),
                copy.tr_ref(crate::i18n::TerminalMessage::TerminalAgentDisconnected, &[]),
                copy.tr_ref(crate::i18n::TerminalMessage::TerminalAgentTurnFailed, &[]),
            )
        );
    }
}

#[test]
fn a_plain_terminal_tab_uses_its_osc_title_like_iterm2() {
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let titled = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        None,
        None,
        "  user@host: ~/project  ",
    );
    assert_eq!(titled.title, "user@host: ~/project");
    assert_eq!(titled.close_title, "user@host: ~/project");
    assert_eq!(titled.agent, None);
    assert_eq!(
        titled.accessibility,
        format!(
            "user@host: ~/project · {}",
            copy.tr_ref(crate::i18n::TerminalMessage::TerminalRunning, &[])
        )
    );

    let untitled =
        label_with_program_and_title(&mut copy, TerminalTabState::Running, None, None, None, "  ");
    assert_eq!(untitled.title, "Terminal");

    let mut zh_copy = I18n::new(SupportedLocale::ZhCn);
    let zh_untitled = label_with_program_and_title(
        &mut zh_copy,
        TerminalTabState::Running,
        None,
        None,
        None,
        "",
    );
    assert_eq!(zh_untitled.title, "Terminal");
}

#[test]
fn osc_7501_app_takes_priority_for_icon_while_osc_0_2_owns_title() {
    use crate::pty::ProgramState;
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let agent = snapshot(TerminalAgentKind::Codex);
    let program = ProgramStatus {
        state: ProgramState::Working,
        app: Some("codex".into()),
        progress: Some(42),
    };
    let reported = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        Some(&agent),
        Some(&program),
        "✳ Fix auth bug",
    );
    assert_eq!(reported.title, "Fix auth bug");
    assert_eq!(reported.agent, agent_mark("codex"));
    assert!(reported.accessibility.contains("Working"));
    assert!(reported.accessibility.contains("42%"));

    // Unadapted brand marks from OSC 7501 `app=` still resolve directly.
    let gemini_program = ProgramStatus {
        state: ProgramState::Idle,
        app: Some("gemini".into()),
        progress: None,
    };
    let gemini = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        None,
        Some(&gemini_program),
        "Refactor tests",
    );
    assert_eq!(gemini.title, "Refactor tests");
    assert_eq!(gemini.agent, agent_mark("gemini"));

    // OSC 7501 `Done` / `Error` must not pin an old icon after returning to shell.
    for finished_state in [ProgramState::Done, ProgramState::Error] {
        let finished = ProgramStatus {
            state: finished_state,
            app: Some("claude-code".into()),
            progress: None,
        };
        let back_in_shell = label_with_program_and_title(
            &mut copy,
            TerminalTabState::Running,
            None,
            None,
            Some(&finished),
            "user@host: ~/Octarium",
        );
        assert_eq!(back_in_shell.agent, None);
        assert_eq!(back_in_shell.title, "user@host: ~/Octarium");
    }

    // Returning to shell without 7501 clears the icon too.
    let shell_after_exit = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        None,
        None,
        "user@host: ~/Octarium",
    );
    assert_eq!(shell_after_exit.agent, None);

    // Exited tab drops the icon even if a live 7501 report remained.
    let exited = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Exited,
        None,
        None,
        Some(&program),
        "",
    );
    assert_eq!(exited.agent, None);
}

#[test]
fn a_terminal_without_a_binding_asks_with_the_generic_copy() {
    let prompt = terminal_close_prompt(None);
    let mut copy = I18n::new(SupportedLocale::EnUs);
    assert_eq!(
        copy.render(&prompt.title),
        copy.tr_ref(crate::i18n::TerminalMessage::TerminalConfirmCloseTitle, &[])
    );
    assert_eq!(
        copy.render(&prompt.confirm_label),
        copy.tr_ref(crate::i18n::TerminalMessage::TerminalCloseAction, &[])
    );
    assert_eq!(
        copy.render(&prompt.cancel_label),
        copy.tr(MessageId::CommonCancel, &[])
    );
    assert!(prompt.detail.is_some());
}

#[test]
fn a_localized_close_prompt_never_falls_back_to_an_empty_title() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        let prompt = terminal_close_prompt(None);
        assert!(!copy.render(&prompt.title).trim().is_empty());
        assert!(
            !copy
                .render(prompt.detail.as_ref().expect("detail"))
                .trim()
                .is_empty()
        );
    }
}
