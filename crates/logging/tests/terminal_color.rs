//! Real redirected stderr must remain plain even with the public Always option.
use std::{process::Command, time::Duration};

use octarium_logging::{ColorChoice, LoggingOptions};

#[test]
fn public_always_redirected_stderr_remains_plain() {
    const CHILD: &str = "MORINO_COLOR_REDIRECT_TEST";
    if std::env::var_os(CHILD).is_some() {
        let guard = octarium_logging::start(
            LoggingOptions::new()
                .with_files(false)
                .with_color(ColorChoice::Always),
        )
        .unwrap();
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        return;
    }
    for (no_color, term) in [
        (None, "xterm-256color"),
        (Some("1"), "xterm-256color"),
        (None, "dumb"),
    ] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "public_always_redirected_stderr_remains_plain",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("TERM", term)
            .env_remove("NO_COLOR");
        if let Some(value) = no_color {
            command.env("NO_COLOR", value);
        }
        let output = command.output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("logging.started"));
        assert!(
            !output.stderr.contains(&27),
            "public Always bypassed non-TTY gate"
        );
    }
}
