use std::{
    fs::Permissions,
    path::{Path, PathBuf},
    process::Command,
};

use super::*;

const PHASE: &str = "MORINO_CODEX_HOME_PHASE";
const ROOT: &str = "MORINO_CODEX_HOME_ROOT";

#[test]
fn resume_uses_captured_home_despite_fresh_process_environment() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().canonicalize().unwrap();
    let other_home = workspace.join("other-home");
    std::fs::create_dir(&other_home).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/app-server.mjs");
    let launcher = workspace.join("codex fixture");
    // Passive observation only: this wrapper must not choose CODEX_HOME.
    std::fs::write(&launcher, format!(
        "#!/bin/sh\nprintf '%s' \"$CODEX_HOME\" > \"$MORINO_CODEX_HOME_ROOT/$MORINO_CODEX_HOME_PHASE.env\"\nexec node '{}' normal\n", script.display()
    )).unwrap();
    std::fs::set_permissions(&launcher, Permissions::from_mode(0o700)).unwrap();
    for (phase, ambient) in [
        ("create", workspace.as_path()),
        ("resume", other_home.as_path()),
    ] {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "resume_home::captured_home_process",
                "--nocapture",
            ])
            .env(PHASE, phase)
            .env(ROOT, &workspace)
            .env("CODEX_HOME", ambient)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{phase}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join(format!("{phase}.env"))).unwrap(),
            workspace.to_str().unwrap(),
            "child must use the recorded native authority, not ambient home"
        );
    }
}

#[test]
fn captured_home_process() {
    let Ok(phase) = std::env::var(PHASE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    if phase == "resume" {
        assert_eq!(
            std::env::var_os("CODEX_HOME").unwrap(),
            root.join("other-home")
        );
    }
    let session = SessionId::new("captured-home");
    let mut host = CodexHost::new(
        CodexConfig::new(root.join("codex fixture")).with_startup_timeout(Duration::from_secs(2)),
    );
    let (tx, wake) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let binding_file = root.join("test-binding.json");
    let mut request = AgentLaunchRequest::new(session.clone(), &root);
    request.storage_root = Some(root.join("descriptors"));
    if phase == "resume" {
        let native: NativeSessionIdentity =
            serde_json::from_slice(&std::fs::read(&binding_file).unwrap()).unwrap();
        request = request.resuming(native.locator);
    }
    let started = host.start(request).unwrap();
    assert_eq!(started.generation, 1);
    assert_eq!(started.native.authority.as_deref(), Some(root.as_path()));
    if phase == "create" {
        std::fs::write(&binding_file, serde_json::to_vec(&started.native).unwrap()).unwrap();
    } else {
        let saved: NativeSessionIdentity =
            serde_json::from_slice(&std::fs::read(&binding_file).unwrap()).unwrap();
        assert_eq!(started.native, saved);
    }
    if phase == "resume" {
        let receipt = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(&event.kind,
            AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str()))
            })
        });
        assert!(events.iter().any(|event| matches!(&event.kind,
            AgentEvent::Response(response) if matches!(&response.payload,
                ResponsePayload::History(Some(batch)) if batch.entries.len() == 2))));
    }
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, settled);
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    assert!(!root.join("descriptors").exists());
}
