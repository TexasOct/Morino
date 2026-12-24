use octarium_api::{
    BackendId, ServiceId, WorkspaceKey,
    terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentRunId, TerminalAgentTurn,
        TerminalAgentWork,
    },
};
use octarium_domain::{
    settings::locale::SupportedLocale,
    workspace::{TerminalAgentKind, WorkspaceId, WorkspaceTerminalId},
};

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
fn terminal_tab_label_uses_session_name_without_product_prefix() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        for (kind, product) in [
            (TerminalAgentKind::Pi, "Pi"),
            (TerminalAgentKind::Codex, "Codex"),
            (TerminalAgentKind::ClaudeCode, "Claude Code"),
            (TerminalAgentKind::OpenCode, "OpenCode"),
        ] {
            let mut agent = snapshot(kind);
            for name in [
                Some("分析当前的 daemon 的占用"),
                Some("Pi project"),
                Some("  "),
                None,
            ] {
                agent.session_name = name.map(str::to_owned);
                let label =
                    terminal_tab_label(&mut copy, TerminalTabState::Running, None, Some(&agent));
                let expected = name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(product);
                assert_eq!(label.title, expected);
                assert_eq!(label.close_title, expected);
                assert_eq!(label.agent, Some(kind));
                assert!(label.accessibility.starts_with(&format!("{expected} · ")));
            }
        }
        assert!(copy.diagnostics().is_empty());
    }
}

#[test]
fn terminal_tab_label_keeps_intent_separate_from_observed_status() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        let fallback = terminal_tab_label(&mut copy, TerminalTabState::NotStarted, None, None);
        let status = copy.tr(MessageId::TerminalNotStarted, &[]);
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
    assert_eq!(intended.agent, Some(TerminalAgentKind::Pi));
    assert_eq!(
        intended.accessibility,
        format!("Pi · {}", copy.tr(MessageId::TerminalStarting, &[]))
    );

    let mut agent = snapshot(TerminalAgentKind::Codex);
    agent.lifecycle = TerminalAgentLifecycle::StartFailed;
    agent.coverage = TerminalAgentCoverage::Disconnected;
    agent.work = TerminalAgentWork::Working;
    agent.last_turn = TerminalAgentTurn::Failed;
    for (state, lifecycle, status) in [
        (
            TerminalTabState::Failed,
            TerminalAgentLifecycle::StartFailed,
            MessageId::TerminalAgentStartFailed,
        ),
        (
            TerminalTabState::Exited,
            TerminalAgentLifecycle::Exited,
            MessageId::TerminalAgentExited,
        ),
        (
            TerminalTabState::Running,
            TerminalAgentLifecycle::Alive,
            MessageId::TerminalAgentUnknown,
        ),
    ] {
        agent.lifecycle = lifecycle;
        let observed =
            terminal_tab_label(&mut copy, state, Some(TerminalAgentKind::Pi), Some(&agent));
        assert_eq!(observed.agent, Some(TerminalAgentKind::Codex));
        assert_eq!(
            observed.accessibility,
            format!(
                "Codex · {} · {} · {}",
                copy.tr(status, &[]),
                copy.tr(MessageId::TerminalAgentDisconnected, &[]),
                copy.tr(MessageId::TerminalAgentTurnFailed, &[]),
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
            copy.tr(MessageId::TerminalRunning, &[])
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
fn an_agent_or_program_report_takes_over_the_terminal_title() {
    use crate::pty::ProgramState;
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let mut agent = snapshot(TerminalAgentKind::Codex);
    agent.session_name = Some("Review changes".into());

    let observed = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        Some(&agent),
        None,
        "user@host: ~/project",
    );
    assert_eq!(observed.title, "Review changes");
    assert_eq!(observed.agent, Some(TerminalAgentKind::Codex));

    let program = ProgramStatus {
        state: ProgramState::Working,
        app: Some("codex".into()),
        progress: None,
    };
    let reported = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Running,
        None,
        Some(&agent),
        Some(&program),
        "user@host: ~/project",
    );
    assert_eq!(reported.title, "Review changes");
    assert_eq!(reported.agent, Some(TerminalAgentKind::Codex));

    let intended = label_with_program_and_title(
        &mut copy,
        TerminalTabState::Starting,
        Some(TerminalAgentKind::Pi),
        None,
        None,
        "user@host: ~/project",
    );
    assert_eq!(intended.title, "Pi");
    assert_eq!(intended.agent, Some(TerminalAgentKind::Pi));
}

#[test]
fn shell_osc_activity_projects_the_matching_agent_without_a_profile() {
    use crate::pty::ProgramState;
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let program = ProgramStatus {
        state: ProgramState::Working,
        app: Some("claude-code".into()),
        progress: Some(42),
    };
    let shell = label_with_program(
        &mut copy,
        TerminalTabState::Running,
        None,
        None,
        Some(&program),
    );
    assert_eq!(shell.agent, Some(TerminalAgentKind::ClaudeCode));
    assert!(shell.accessibility.contains("Working"));
    assert!(shell.accessibility.contains("42%"));

    let mut seen = snapshot(TerminalAgentKind::ClaudeCode);
    seen.session_name = Some("Local session".into());
    let observed = label_with_program(
        &mut copy,
        TerminalTabState::Running,
        None,
        Some(&seen),
        Some(&program),
    );
    assert_eq!(observed.title, "Local session");
    assert!(observed.accessibility.contains("Working"));

    let different = snapshot(TerminalAgentKind::Pi);
    let conflicting = label_with_program(
        &mut copy,
        TerminalTabState::Running,
        None,
        Some(&different),
        Some(&program),
    );
    assert_eq!(conflicting.agent, Some(TerminalAgentKind::Pi));
    let finished = label_with_program(
        &mut copy,
        TerminalTabState::Exited,
        None,
        None,
        Some(&program),
    );
    assert_eq!(finished.agent, None);
}

#[test]
fn a_terminal_without_a_binding_asks_with_the_generic_copy() {
    let prompt = terminal_close_prompt(None);
    let mut copy = I18n::new(SupportedLocale::EnUs);
    assert_eq!(
        copy.render(&prompt.title),
        copy.tr(MessageId::TerminalConfirmCloseTitle, &[])
    );
    assert_eq!(
        copy.render(&prompt.confirm_label),
        copy.tr(MessageId::TerminalCloseAction, &[])
    );
    assert_eq!(
        copy.render(&prompt.cancel_label),
        copy.tr(MessageId::WindowCloseCancel, &[])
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
