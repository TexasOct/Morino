//! Inspect each package's default normal graph, not all declared optional edges.
use std::{collections::HashMap, path::Path, process::Command};

use serde_json::Value;

#[test]
fn backend_and_ui_production_dependency_graphs_exclude_concrete_adapters() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(["metadata", "--no-deps", "--format-version=1", "--offline"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages: HashMap<_, _> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| (package["name"].as_str().unwrap(), package))
        .collect();
    for name in packages.keys().filter(|name| {
        **name == "morino-host"
            || **name == "morino-service"
            || **name == "morino-agent-protocol"
            || **name == "morino-domain"
            || **name == "morino-test-support"
            || **name == "morino-client"
            || name.starts_with("morino-ui-")
    }) {
        // A declaration such as sessions' optional Pi fixture is not a
        // production edge. Resolve each root separately so workspace-wide test
        // feature unification cannot turn test-support into a false violation.
        let output = Command::new(env!("CARGO"))
            .current_dir(&root)
            .args([
                "tree",
                "-p",
                name,
                "--edges",
                "normal",
                "--prefix",
                "none",
                "--format",
                "{p}",
                "--locked",
                "--offline",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let graph = String::from_utf8(output.stdout).unwrap();
        for current in graph
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            assert!(
                !matches!(
                    current,
                    "morino-pi" | "morino-codex" | "morino-claude" | "morino-acp"
                ),
                "{name} has a production path to concrete adapter {current}"
            );
            if *name == "morino-client" {
                assert!(
                    !matches!(
                        current,
                        "morino-host"
                            | "morino-service"
                            | "morino-sessions"
                            | "morino-terminal-agents"
                            | "morino-git"
                            | "portable-pty"
                            | "rust-pty"
                    ),
                    "client production graph includes execution owner {current}"
                );
            }
        }
    }
    let routing =
        std::fs::read_to_string(root.join("crates/sessions/src/resource/routing.rs")).unwrap();
    assert!(!routing.contains("apply_pi_event"));
    assert!(!routing.contains("Into<RuntimeEvent>"));
}
