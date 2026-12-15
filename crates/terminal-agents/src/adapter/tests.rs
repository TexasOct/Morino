use super::*;

#[test]
fn resume_capable_adapters_reject_invalid_session_ids() {
    let overlong = "x".repeat(513);
    for kind in [
        TerminalAgentKind::ClaudeCode,
        TerminalAgentKind::Codex,
        TerminalAgentKind::OpenCode,
        TerminalAgentKind::Pi,
        TerminalAgentKind::Kilo,
    ] {
        let adapter = adapter(kind);
        for id in ["", "bad\nid", "--continue", "--last", overlong.as_str()] {
            assert!(
                adapter
                    .resume_arguments(&TerminalAgentResume::Session(id.into()))
                    .is_err(),
                "{kind:?} accepted invalid session id {id:?}"
            );
        }
    }
}
