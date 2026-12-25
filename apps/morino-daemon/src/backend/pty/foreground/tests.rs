use super::*;

fn process(pid: u32, parent: u32, executable: &str, entry: Option<&str>) -> Process {
    Process {
        pid,
        parent,
        group: 42,
        started: (10, 1),
        executable: executable.into(),
        arguments: entry
            .map(|entry| vec!["node".into(), entry.into()])
            .unwrap_or_default(),
    }
}

fn target(sample: Sample) -> Option<Target> {
    match sample {
        Sample::Known(target) => target,
        Sample::Unavailable => panic!("unavailable sample"),
    }
}

#[test]
fn recognizes_only_product_executables_or_known_script_entries() {
    assert_eq!(
        identify("/bin/claude", &[]),
        Some(TerminalAgentKind::ClaudeCode)
    );
    assert_eq!(identify("/bin/codex", &[]), Some(TerminalAgentKind::Codex));
    assert_eq!(
        identify("/bin/opencode", &[]),
        Some(TerminalAgentKind::OpenCode)
    );
    assert_eq!(identify("/bin/pi", &[]), Some(TerminalAgentKind::Pi));
    for (binary, kind) in [
        ("agy", TerminalAgentKind::Antigravity),
        ("kilo", TerminalAgentKind::Kilo),
        ("cursor-agent", TerminalAgentKind::Cursor),
        ("copilot", TerminalAgentKind::Copilot),
        ("droid", TerminalAgentKind::Droid),
    ] {
        assert_eq!(identify(&format!("/bin/{binary}"), &[]), Some(kind));
        assert_eq!(
            identify(
                "/bin/node",
                &["node".into(), format!("/pkg/node_modules/.bin/{binary}")]
            ),
            Some(kind)
        );
        assert_eq!(
            identify(
                "/bin/node",
                &["node".into(), "/tmp/cli.js".into(), binary.into()]
            ),
            None
        );
    }
    assert_eq!(identify("/bin/agent", &[]), None);
    assert_eq!(identify("/bin/gemini", &[]), None);
    for entry in [
        "/pkg/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
        "/pkg/@mariozechner/pi-coding-agent/dist/cli.js",
        "/pkg/node_modules/.bin/pi",
    ] {
        assert_eq!(
            identify("/bin/node", &["node".into(), entry.into()]),
            Some(TerminalAgentKind::Pi)
        );
    }
    for args in [
        vec!["node", "-e", "claude"],
        vec!["node", "/tmp/cli.js", "pi"],
        vec!["node", "/tmp/not-pi.js"],
        vec!["node", "/pkg/node_modules/.bin/not-pi"],
        vec!["node", "/pkg/.bin/pi"],
    ] {
        assert_eq!(
            identify(
                "/bin/node",
                &args.into_iter().map(str::to_owned).collect::<Vec<_>>()
            ),
            None
        );
    }
    assert_eq!(identify("/bin/not-claude", &[]), None);
}

#[test]
fn shell_return_and_replacement_produce_distinct_targets() {
    let claude = target(select(42, vec![process(43, 1, "/bin/claude", None)])).unwrap();
    assert_eq!(
        claude,
        target(select(42, vec![process(43, 1, "/bin/claude", None)])).unwrap()
    );
    assert!(target(select(42, vec![process(42, 1, "/bin/zsh", None)])).is_none());
    let codex = target(select(42, vec![process(44, 1, "/bin/codex", None)])).unwrap();
    assert_ne!(claude, codex);
    let mut reused = process(43, 1, "/bin/claude", None);
    reused.started.0 += 1;
    assert_ne!(claude, target(select(42, vec![reused])).unwrap());
    assert_ne!(
        claude,
        target(select(42, vec![process(43, 1, "/bin/codex", None)])).unwrap()
    );
}

#[test]
fn same_product_launcher_is_one_root_but_independent_or_foreign_agents_are_ambiguous() {
    let launcher = process(42, 1, "/bin/node", Some("/pkg/@openai/codex/bin/codex.js"));
    let child = process(43, 42, "/vendor/codex", None);
    assert_eq!(target(select(42, vec![launcher, child])).unwrap().pid, 42);
    assert!(matches!(
        select(
            42,
            vec![
                process(43, 1, "/bin/pi", None),
                process(44, 1, "/bin/pi", None)
            ]
        ),
        Sample::Unavailable
    ));
    assert!(matches!(
        select(
            42,
            vec![
                process(43, 1, "/bin/claude", None),
                process(44, 43, "/bin/codex", None)
            ]
        ),
        Sample::Unavailable
    ));
    assert!(matches!(
        select(41, vec![process(43, 1, "/bin/claude", None)]),
        Sample::Unavailable
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn real_group_inventory_is_readable_without_an_agent_installation() {
    let group = unsafe { libc::getpgrp() };
    let processes = macos::processes(group).expect("own foreground group inventory");
    assert!(
        processes
            .iter()
            .any(|process| process.pid == std::process::id())
    );
    assert!(processes.iter().all(|process| process.group == group));
}
