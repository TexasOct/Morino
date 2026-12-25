//! Canonical adapter entrypoints must not become alternate neutral-type owners.
use std::path::Path;

fn compact_source(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path))
        .unwrap()
        .split_whitespace()
        .collect()
}

#[test]
fn process_and_command_owners_have_no_compatibility_forwarders() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(!root.join("src/runtime_resolution.rs").exists());
    assert!(!compact_source(root, "src/lib.rs").contains("pubmodruntime_resolution;"));
    let runtime = compact_source(root, "src/runtime.rs");
    for forwarding in ["pubusecrate::process", "pubusecrate::agent::commands"] {
        assert!(
            !runtime.contains(forwarding),
            "runtime resolution must not forward process or command exports"
        );
    }
    assert!(
        !compact_source(root, "src/agent/runtime.rs").contains("pubuse"),
        "host adaptation must not forward the command owner's exports"
    );
}

#[test]
fn shared_values_are_imported_from_their_neutral_owners() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in [
        "src/protocol.rs",
        "src/activity.rs",
        "src/history/entry.rs",
        "src/instrumentation.rs",
    ] {
        let source = compact_source(root, path);
        for forwarding in [
            "pubusemorino_domain",
            "pubusemorino_agent_protocol",
            "pubusecrate::domain",
        ] {
            assert!(
                !source.contains(forwarding),
                "{path} must not re-export neutral values through Pi"
            );
        }
    }
}
