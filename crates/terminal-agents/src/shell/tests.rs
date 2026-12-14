use std::{process::Stdio, time::Instant};

use super::*;

#[test]
fn launcher_process() {
    if let Some(socket) = std::env::var_os("OCTARIUM_TEST_LAUNCH_SOCKET") {
        let kind = match std::env::var("OCTARIUM_TEST_LAUNCH_KIND").as_deref() {
            Ok("codex") => Kind::Codex,
            _ => Kind::Pi,
        };
        let args = if kind == Kind::Codex {
            vec!["resume".into(), "thread-1".into()]
        } else {
            vec!["--session".into(), "two words".into()]
        };
        let _ = launch(
            kind,
            Path::new(&socket),
            std::env::var_os("OCTARIUM_TEST_LAUNCH_TOKEN").unwrap(),
            Path::new(&std::env::var_os("OCTARIUM_TEST_LAUNCH_BIN").unwrap()),
            args,
        );
        panic!("exec should not return");
    }
}

#[test]
fn invocation_loads_native_observer_and_preserves_shell_arguments_and_cwd() {
    let root = tempfile::tempdir().unwrap();
    let helper = root.path().join("helper");
    fs::write(&helper, format!("#!/bin/sh\nexport OCTARIUM_TEST_LAUNCH_SOCKET=\"$2\" OCTARIUM_TEST_LAUNCH_TOKEN=\"$3\" OCTARIUM_TEST_LAUNCH_BIN=\"$4\"\nexec {} --exact shell::tests::launcher_process --nocapture\n", quote(std::env::current_exe().unwrap().as_os_str()))).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let cli = root.path().join("pi");
    fs::write(&cli, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.84.4; exit; fi\nprintf '%s\\n' \"$@\" > args\nprintf '%s\\n' \"$OCTARIUM_PI_OBSERVER_SOCKET\" \"$OCTARIUM_PI_OBSERVER_TOKEN\" \"$PI_HYPERLINKS\" > endpoint\npwd > cwd\nread done\n").unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let integration = ShellIntegration::prepare(&helper).unwrap();
    let inherited = ShellIntegration::prepare(&helper).unwrap();
    let search = std::env::join_paths([
        inherited.directory.path().join("bin"),
        PathBuf::from("."),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ])
    .unwrap();
    let mut child = Command::new(integration.directory.path().join("bin/pi"))
        .env_remove("OCTARIUM_PI_BIN")
        .env_remove("PI_HYPERLINKS")
        .env("PATH", search)
        .current_dir(root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let shell = unsafe { libc::getsid(0) } as u32;
    let group = Some(unsafe { libc::getpgrp() });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut native = loop {
        if let Some(native) = integration.accept(shell, group) {
            break native;
        }
        assert!(
            Instant::now() < deadline,
            "native invocation was not accepted"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    while !root.path().join("endpoint").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let endpoint = fs::read_to_string(root.path().join("endpoint")).unwrap();
    let endpoint: Vec<_> = endpoint.lines().collect();
    assert_eq!(endpoint.len(), 3);
    assert_eq!(endpoint[2], "1");
    let arguments = fs::read_to_string(root.path().join("args")).unwrap();
    let arguments: Vec<_> = arguments.lines().collect();
    assert_eq!(arguments[0], "--extension");
    let extension = Path::new(arguments[1]);
    assert!(extension.is_file());
    let directory = extension.parent().unwrap();
    assert!(directory.join("markdown-links.mjs").is_file());
    assert!(directory.join("vendor/lezer-markdown.mjs").is_file());
    assert_eq!(&arguments[2..], ["--session", "two words"]);
    assert_eq!(
        fs::read_to_string(root.path().join("cwd")).unwrap().trim(),
        root.path().canonicalize().unwrap().to_str().unwrap()
    );
    let mut socket = UnixStream::connect(endpoint[0]).unwrap();
    socket.write_all(serde_json::to_string(&serde_json::json!({"token":endpoint[1],"event":"observer.state","state":{"working":true,"input":[],"permission":[],"session_name":"Dynamic"}})).unwrap().as_bytes()).unwrap();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    let events = native.drain();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TerminalAgentObservation::Connected { .. }))
    );
    assert!(events.iter().any(|event| matches!(event, TerminalAgentObservation::SessionName { name: Some(name) } if name == "Dynamic")));
    assert!(native.is_foreground(shell, group));
    assert_eq!(native.process_id(), child.id());
    child.stdin.take().unwrap().write_all(b"done\n").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(!native.is_alive(shell));
    drop(native);
    assert!(
        !Path::new(endpoint[0]).exists(),
        "per-invocation endpoint must retire"
    );
}

#[test]
fn machine_modes_and_config_overrides_are_not_injected() {
    for arguments in [
        vec!["--version"],
        vec!["--mode", "rpc"],
        vec!["--settings=mine"],
        vec!["exec", "prompt"],
        vec!["--no-extensions"],
    ] {
        assert!(!interactive(
            Kind::Pi,
            &arguments.iter().map(OsString::from).collect::<Vec<_>>()
        ));
    }
    assert!(interactive(Kind::Pi, &["--continue".into()]));
    assert!(interactive(
        Kind::ClaudeCode,
        &["--resume".into(), "session".into()]
    ));
    for kind in [Kind::Pi, Kind::ClaudeCode, Kind::Codex, Kind::OpenCode] {
        for args in [
            vec!["auth"],
            vec!["--print=hello"],
            vec!["--", "prompt"],
            vec!["--unknown"],
        ] {
            assert!(!interactive(
                kind,
                &args.iter().map(OsString::from).collect::<Vec<_>>()
            ));
        }
    }
}

#[test]
fn zsh_startup_redirects_and_path_resets_preserve_private_loading() {
    if !Path::new("/bin/zsh").exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let redirected = home.path().join("config");
    fs::create_dir(&redirected).unwrap();
    let trace = home.path().join("trace");
    fs::write(
        home.path().join(".zshenv"),
        format!(
            "export ZDOTDIR={}
print env >> {}
",
            quote(redirected.as_os_str()),
            quote(trace.as_os_str())
        ),
    )
    .unwrap();
    for (file, label) in [
        (".zprofile", "profile"),
        (".zshrc", "rc"),
        (".zlogin", "login"),
    ] {
        fs::write(
            redirected.join(file),
            format!(
                "export PATH=/usr/bin:/bin
print {label} >> {}
",
                quote(trace.as_os_str())
            ),
        )
        .unwrap();
    }
    let integration = ShellIntegration::prepare(Path::new("/bin/false")).unwrap();
    let (args, env) = integration
        .configure_environment(
            Path::new("/bin/zsh"),
            home.path().as_os_str().to_owned(),
            None,
        )
        .unwrap();
    let output = Command::new("/bin/zsh")
        .args(args)
        .args(["-i", "-c", "print -r -- $ZDOTDIR; command -v pi"])
        .envs(env)
        .env("HOME", home.path())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().next(), redirected.to_str());
    assert!(
        text.contains(
            integration
                .directory
                .path()
                .join("bin/pi")
                .to_str()
                .unwrap()
        ),
        "{text}"
    );
    assert_eq!(
        fs::read_to_string(trace).unwrap(),
        "env
profile
rc
login
"
    );
}

#[test]
fn bash_stays_a_real_login_shell_and_forwards_after_path_reset() {
    if !Path::new("/bin/bash").exists() {
        return;
    }
    let integration = ShellIntegration::prepare(Path::new("/bin/false")).unwrap();
    let (args, env) = integration.configure(Path::new("/bin/bash")).unwrap();
    let mut child = Command::new("/bin/bash")
        .args(args)
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"PATH=/usr/bin:/bin; shopt -q login_shell && echo login-ok; declare -F pi; exit
",
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("login-ok"), "{text}");
    assert!(text.lines().any(|line| line == "pi"), "{text}");
}

#[test]
fn modern_codex_shell_launch_skips_hook_injection_and_socket_registration() {
    let root = tempfile::tempdir().unwrap();
    let helper = root.path().join("helper");
    fs::write(
        &helper,
        format!(
            "#!/bin/sh\nexport OCTARIUM_TEST_LAUNCH_KIND=codex OCTARIUM_TEST_LAUNCH_SOCKET=\"$2\" OCTARIUM_TEST_LAUNCH_TOKEN=\"$3\" OCTARIUM_TEST_LAUNCH_BIN=\"$4\"\nexec {} --exact shell::tests::launcher_process --nocapture\n",
            quote(std::env::current_exe().unwrap().as_os_str())
        ),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let cli = root.path().join("codex");
    fs::write(
        &cli,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.177.4'; exit; fi\nprintf '%s\\n' \"$@\" > args\n",
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let integration = ShellIntegration::prepare(&helper).unwrap();
    let search = std::env::join_paths([
        root.path().to_path_buf(),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ])
    .unwrap();
    let status = Command::new(integration.directory.path().join("bin/codex"))
        .env_remove("OCTARIUM_CODEX_BIN")
        .env("PATH", search)
        .current_dir(root.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let shell = unsafe { libc::getsid(0) } as u32;
    let group = Some(unsafe { libc::getpgrp() });
    assert!(
        integration.accept(shell, group).is_none(),
        "modern codex must not register a hook observer endpoint"
    );
    let arguments = fs::read_to_string(root.path().join("args")).unwrap();
    let arguments: Vec<_> = arguments.lines().collect();
    assert_eq!(arguments, ["resume", "thread-1"]);
}
