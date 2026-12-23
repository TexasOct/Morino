use octarium_domain::workspace::TerminalAgentKind;

use super::*;
use crate::adapter::{adapter, resume};

#[test]
fn resume_uses_resume_subcommand_and_last() {
    assert_eq!(
        resume(TerminalAgentKind::Codex, &TerminalAgentResume::Last),
        ["resume", "--last"]
    );
    assert_eq!(
        resume(
            TerminalAgentKind::Codex,
            &TerminalAgentResume::session("thread-1")
        ),
        ["resume", "thread-1"]
    );
}

#[test]
fn maps_hook_lifecycle_and_interrupt() {
    let adapter = adapter(TerminalAgentKind::Codex);
    assert_eq!(
        adapter.observation("session.execution.started"),
        None,
        "Codex must not accept OpenCode event names"
    );
    assert_eq!(
        adapter.observation("UserPromptSubmit"),
        Some(Observation::Working)
    );
    assert_eq!(
        adapter.observation("PermissionRequest"),
        Some(Observation::WaitingForPermission {
            request: String::new()
        })
    );
    assert_eq!(
        adapter.observation("PostToolUse"),
        Some(Observation::RequestResolved {
            request: String::new()
        })
    );
    assert_eq!(adapter.observation("Stop"), Some(Observation::StopAttempt));
    assert_eq!(
        adapter.observation("Interrupt"),
        Some(Observation::Interrupted)
    );
    assert_eq!(
        adapter.observation("SessionEnd"),
        Some(Observation::SessionEnded)
    );
    assert!(adapter.adopts_session("SessionStart"));
    assert!(!adapter.adopts_session("Stop"));
}

#[test]
fn hook_toml_quotes_the_command() {
    let groups = json!([{"hooks": [{"type": "command"}]}]);
    let text = toml_groups(&groups, "/tmp/it's here");
    assert!(text.contains(r#"command="/tmp/it's here""#));
}

#[test]
fn skips_hook_injection_for_modern_codex_versions() {
    let adapter = adapter(TerminalAgentKind::Codex);
    for legacy in [
        "codex-cli 0.150.0",
        "codex-cli 0.166.0",
        "codex-cli 0.173.9",
    ] {
        assert!(adapter.version_supported(legacy), "{legacy}");
        assert!(adapter.inject_hooks(legacy), "{legacy}");
    }
    for modern in ["codex-cli 0.174.0", "codex-cli 0.177.4", "0.177.4"] {
        assert!(!adapter.inject_hooks(modern), "{modern}");
    }
    assert!(adapter.version_supported("codex-cli 0.174.0"));
    assert!(adapter.version_supported("codex-cli 0.177.4"));
    assert!(adapter.version_supported("0.177.4"));
}
