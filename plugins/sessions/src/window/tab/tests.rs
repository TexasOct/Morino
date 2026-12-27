use morino_domain::{settings::locale::SupportedLocale, workspace::TerminalAgentKind};
use morino_plugin_sdk::i18n::I18n;

use super::*;

fn settled(title: &'static str) -> SessionTabFacts {
    SessionTabFacts {
        observed_title: Some(title.to_owned()),
        settings: Some(SettingsFacts {
            agent: Some("pi".to_owned()),
            history_loading: false,
        }),
        saved: None,
    }
}

#[test]
fn an_observed_row_wins_over_a_saved_label() {
    let saved = SavedLabel {
        title: "cold".to_owned(),
        agent: Some(TerminalAgentKind::Codex),
    };
    let facts = SessionTabFacts {
        saved: Some(saved),
        ..settled("live")
    };
    assert_eq!(facts.merged().0, "live");
    assert_eq!(facts.merged().1, brand::agent_mark("pi"));
}

#[test]
fn a_still_loading_session_keeps_its_saved_title_and_adapted_agent() {
    let saved = SavedLabel {
        title: "saved name".to_owned(),
        agent: Some(TerminalAgentKind::Codex),
    };
    let facts = SessionTabFacts {
        observed_title: None,
        settings: Some(SettingsFacts {
            agent: None,
            history_loading: true,
        }),
        saved: Some(saved),
    };
    assert_eq!(facts.merged().0, "saved name");
    assert_eq!(
        facts.merged().1,
        Some(brand::adapted_mark(TerminalAgentKind::Codex))
    );
}

#[test]
fn an_observed_row_without_a_known_agent_falls_back_to_the_saved_identity() {
    let saved = SavedLabel {
        title: "saved".to_owned(),
        agent: Some(TerminalAgentKind::Pi),
    };
    let facts = SessionTabFacts {
        observed_title: Some("live".to_owned()),
        settings: Some(SettingsFacts {
            agent: None,
            history_loading: true,
        }),
        saved: Some(saved),
    };
    assert_eq!(facts.merged().0, "live");
    assert_eq!(
        facts.merged().1,
        Some(brand::adapted_mark(TerminalAgentKind::Pi))
    );
}

#[test]
fn session_names_are_nonempty_and_already_trimmed() {
    assert_eq!(validate_session_title(""), Err(RenameError::Empty));
    assert_eq!(validate_session_title(" padded"), Err(RenameError::Invalid));
    assert_eq!(validate_session_title("fix login"), Ok(()));
}

#[test]
fn close_copy_names_a_running_session() {
    let prompt = session_close_prompt("Deploy the daemon");
    let mut copy = I18n::new(SupportedLocale::EnUs);
    let rendered = copy.render(&prompt.title);
    assert!(rendered.contains("Deploy the daemon"), "{rendered}");
    assert_eq!(
        prompt.confirm_label,
        UiText::from_ref(crate::i18n::SessionsMessage::NoticeStopAndClose)
    );
    assert_eq!(
        prompt.cancel_label,
        UiText::message(MessageId::CommonCancel)
    );
    assert!(prompt.detail.is_some());
}
