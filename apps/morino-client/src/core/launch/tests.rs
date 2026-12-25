use std::{ffi::OsString, path::PathBuf};

use super::{Launch, help, parse};

fn plan(arguments: &[&str]) -> Result<Launch, String> {
    parse(arguments.iter().map(OsString::from))
}

#[test]
fn normal_startup_and_attach_only_socket_plans() {
    assert_eq!(plan(&[]), Ok(Launch::Normal { socket: None }));
    assert_eq!(
        plan(&["--socket", "relative socket.sock"]),
        Ok(Launch::Normal {
            socket: Some(PathBuf::from("relative socket.sock")),
        })
    );
    // A socket path is an opaque OS argument, even if it resembles a flag.
    assert_eq!(
        plan(&["--socket", "--help"]),
        Ok(Launch::Normal {
            socket: Some(PathBuf::from("--help")),
        })
    );
    assert_eq!(plan(&["--socket"]).unwrap_err(), "--socket requires a path");
}

#[cfg(unix)]
#[test]
fn socket_preserves_non_utf8_path() {
    use std::os::unix::ffi::OsStringExt;
    let path = OsString::from_vec(b"/tmp/socket-\xff".to_vec());
    assert_eq!(
        parse([OsString::from("--socket"), path.clone()]),
        Ok(Launch::Normal {
            socket: Some(PathBuf::from(path)),
        })
    );
}

#[test]
fn daemon_registration_plans_never_fall_back_to_managed_startup() {
    assert!(matches!(plan(&["daemons", "list"]), Ok(Launch::Daemons(_))));
    assert_eq!(
        plan(&["--daemon", "local"]),
        Ok(Launch::Registered(
            crate::daemon::ProfileId::parse("local").unwrap()
        ))
    );
    for arguments in [
        vec!["--daemon"],
        vec!["--daemon", "../bad"],
        vec!["--daemon", "a", "--socket", "/tmp/a.sock"],
        vec!["--daemon", "a", "--daemon", "b"],
        vec!["daemons", "check"],
    ] {
        assert!(plan(&arguments).is_err());
    }
}

#[test]
fn duplicates_unknown_flags_and_positional_arguments_are_rejected() {
    assert_eq!(
        plan(&["--socket", "a", "--socket", "b"]).unwrap_err(),
        "Duplicate argument: --socket"
    );
    assert_eq!(
        plan(&["--daemon", "a", "--daemon", "b"]).unwrap_err(),
        "Duplicate argument: --daemon"
    );
    for argument in [
        "--unknown",
        "--messages=1",
        "--cycles=1",
        "--scroll-memory",
        "1",
    ] {
        assert!(
            plan(&[argument])
                .unwrap_err()
                .starts_with("Unknown argument:"),
            "{argument}"
        );
    }
}

#[test]
fn help_is_safe_for_both_flag_spellings() {
    for arguments in [vec!["--help"], vec!["-h"], vec!["--help", "--socket"]] {
        assert_eq!(plan(&arguments), Ok(Launch::Help));
    }
    assert!(help().contains("--socket PATH"));
    assert!(!help().contains("--scroll-memory"));
}

#[test]
fn macos_and_nsh_runner_flags_are_ignored() {
    assert_eq!(plan(&["-psn_0_12345"]), Ok(Launch::Normal { socket: None }));
    assert_eq!(
        plan(&["-ApplePersistenceIgnoreState", "YES", "--fps"]),
        Ok(Launch::Normal { socket: None })
    );
    assert_eq!(
        plan(&[
            "-ApplePersistenceIgnoreState",
            "YES",
            "--socket",
            "/tmp/test.sock"
        ]),
        Ok(Launch::Normal {
            socket: Some(PathBuf::from("/tmp/test.sock")),
        })
    );
    assert!(matches!(
        plan(&["-ApplePersistenceIgnoreState", "YES", "daemons", "list"]),
        Ok(Launch::Daemons(_))
    ));
    assert_eq!(
        plan(&[
            "-NSShowAppCentricOpenPanelInsteadOfUntitledFile",
            "NO",
            "-ApplePersistenceIgnoreState",
            "YES",
            "-AppleWindowTabbingMode",
            "manual",
        ]),
        Ok(Launch::Normal { socket: None })
    );
}

#[test]
fn argument_validation_precedes_profile_and_native_startup() {
    // Source wiring guard, without touching the environment or the global profile.
    let source = include_str!("../../platform/startup.rs");
    let cli = source
        .split("pub(crate) fn prepare_cli(")
        .nth(1)
        .unwrap_or_else(|| panic!("startup exposes one CLI preparation entry"));
    let parse = cli
        .find("launch::parse(")
        .unwrap_or_else(|| panic!("startup parses arguments"));
    let help = cli
        .find("Launch::Help")
        .unwrap_or_else(|| panic!("startup answers help"));
    let profile = cli
        .find("managed_profile_from_environment()")
        .unwrap_or_else(|| panic!("startup resolves a profile after parsing"));
    assert!(parse < profile, "parsing must precede the profile");
    assert!(help < profile, "help must exit before the profile");
    let session = source
        .split("pub(crate) fn prepare_session(")
        .nth(1)
        .unwrap_or_else(|| panic!("startup exposes one shared session preparation"));
    let publish = session
        .find("process::publish_profile(")
        .unwrap_or_else(|| panic!("session preparation publishes the profile once"));
    assert!(
        publish > 0,
        "the profile must be published during session preparation"
    );
    for (name, source) in [
        ("appkit.rs", include_str!("../../platform/appkit.rs")),
        ("gpui.rs", include_str!("../../platform/gpui.rs")),
    ] {
        let cli = source
            .find("startup::prepare_cli(")
            .unwrap_or_else(|| panic!("{name} shares Rust CLI preparation"));
        let session = source
            .find("startup::prepare_session(")
            .unwrap_or_else(|| panic!("{name} shares session preparation"));
        let run = source
            .find("run_app(")
            .unwrap_or_else(|| panic!("{name} starts its native loop"));
        assert!(
            cli < run,
            "{name}: CLI preparation must precede the native loop"
        );
        assert!(
            session < run,
            "{name}: session preparation must precede the native loop"
        );
    }
}
