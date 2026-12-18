use std::{process::Command, time::Duration};

use octarium_logging::{InitError, LoggingOptions, init_client};

#[test]
fn global_subscriber_installation_conflict_is_explicit_and_does_not_replace_owner() {
    const CHILD: &str = "MORINO_LOGGING_GLOBAL_INSTALLATION_TEST";
    if std::env::var_os(CHILD).is_some() {
        let options = || LoggingOptions::new().with_files(false).with_stderr(false);
        let guard = init_client(options()).unwrap();
        assert!(matches!(
            init_client(options()),
            Err(InitError::SubscriberAlreadySet)
        ));
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("global_subscriber_installation_conflict_is_explicit_and_does_not_replace_owner")
        .arg("--nocapture")
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
