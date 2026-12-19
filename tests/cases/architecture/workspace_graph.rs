use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    process::Command,
    sync::OnceLock,
};

use serde_json::Value;

use super::scanner::workspace_root;

struct WorkspaceGraph {
    /// Non-optional normal dependencies mapped from package name to all dependency names.
    all_prod_deps: BTreeMap<String, BTreeSet<String>>,
    /// Non-optional normal dependencies restricted to workspace members.
    workspace_prod_deps: BTreeMap<String, BTreeSet<String>>,
    workspace_members: BTreeSet<String>,
}

impl WorkspaceGraph {
    /// Collect transitive workspace production dependencies starting from `root`.
    fn transitive_workspace_deps(&self, root: &str) -> BTreeSet<String> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([root.to_owned()]);
        while let Some(pkg) = queue.pop_front() {
            if let Some(deps) = self.workspace_prod_deps.get(&pkg) {
                for dep in deps {
                    if visited.insert(dep.clone()) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }
        visited
    }

    /// Collect `root` and every workspace member reachable from it via production edges.
    fn closure_with_root(&self, root: &str) -> BTreeSet<String> {
        let mut closure = self.transitive_workspace_deps(root);
        closure.insert(root.to_owned());
        closure
    }

    fn has_prod_dep(&self, pkg: &str, dep: &str) -> bool {
        self.all_prod_deps
            .get(pkg)
            .is_some_and(|deps| deps.contains(dep))
    }

    fn direct_workspace_deps(&self, pkg: &str) -> &BTreeSet<String> {
        self.workspace_prod_deps
            .get(pkg)
            .unwrap_or_else(|| panic!("missing workspace member {pkg} in cargo metadata"))
    }
}

fn graph() -> &'static WorkspaceGraph {
    static GRAPH: OnceLock<WorkspaceGraph> = OnceLock::new();
    GRAPH.get_or_init(load_workspace_graph)
}

fn load_workspace_graph() -> WorkspaceGraph {
    let manifest = workspace_root().join("Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .output()
        .expect("invoke cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let root: Value = serde_json::from_slice(&output.stdout).expect("parse cargo metadata JSON");
    let packages = root["packages"]
        .as_array()
        .expect("cargo metadata packages array");
    let workspace_members: BTreeSet<String> = packages
        .iter()
        .map(|pkg| pkg["name"].as_str().expect("package name").to_owned())
        .collect();

    let mut all_prod_deps = BTreeMap::new();
    let mut workspace_prod_deps = BTreeMap::new();
    for pkg in packages {
        let name = pkg["name"].as_str().expect("package name").to_owned();
        let deps = pkg["dependencies"]
            .as_array()
            .expect("package dependencies array");
        let mut prod = BTreeSet::new();
        let mut ws_prod = BTreeSet::new();
        for dep in deps {
            let is_normal = dep["kind"].is_null();
            let is_optional = dep["optional"].as_bool().unwrap_or(false);
            if !is_normal || is_optional {
                continue;
            }
            let dep_name = dep["name"].as_str().expect("dependency name").to_owned();
            if workspace_members.contains(&dep_name) {
                ws_prod.insert(dep_name.clone());
            }
            prod.insert(dep_name);
        }
        all_prod_deps.insert(name.clone(), prod);
        workspace_prod_deps.insert(name, ws_prod);
    }

    WorkspaceGraph {
        all_prod_deps,
        workspace_prod_deps,
        workspace_members,
    }
}

#[test]
fn l0_pure_crates_have_no_workspace_production_dependencies() {
    let graph = graph();
    for crate_name in [
        "octarium-domain",
        "octarium-protocol",
        "octarium-paths",
        "octarium-sync",
        "process-supervisor",
    ] {
        let deps = graph.direct_workspace_deps(crate_name);
        assert!(
            deps.is_empty(),
            "{crate_name} must remain L0-pure without workspace production dependencies, found {deps:?}"
        );
    }
}

#[test]
fn client_transitive_graph_excludes_backend_crates_and_watchers() {
    let graph = graph();
    let closure = graph.closure_with_root("octarium-client");
    let forbidden_crates = [
        "octarium-store",
        "octarium-host",
        "octarium-service",
        "octarium-sessions",
        "octarium-agents",
        "octarium-git",
        "octarium-terminal-agents",
        "octarium-agent-protocol",
        "octarium-pi",
        "octarium-claude",
        "octarium-codex",
        "octarium-acp",
    ];
    for forbidden in forbidden_crates {
        assert!(
            !closure.contains(forbidden),
            "octarium-client production graph must exclude {forbidden}, transitive closure: {closure:?}"
        );
    }
    for pkg in &closure {
        assert!(
            !graph.has_prod_dep(pkg, "notify"),
            "client transitive member {pkg} must not depend on file watcher crate notify in production"
        );
    }
}

#[test]
fn client_store_stays_free_of_backend_store_watchers_and_agent_protocol() {
    let graph = graph();
    let closure = graph.closure_with_root("octarium-client-store");
    for forbidden in ["octarium-store", "octarium-agent-protocol"] {
        assert!(
            !closure.contains(forbidden),
            "octarium-client-store production graph must exclude {forbidden}, found {closure:?}"
        );
    }
    for pkg in &closure {
        assert!(
            !graph.has_prod_dep(pkg, "notify"),
            "octarium-client-store transitive member {pkg} must not depend on notify"
        );
    }
}

#[test]
fn daemon_does_not_bypass_host_into_service_or_sessions() {
    let graph = graph();
    let direct = graph.direct_workspace_deps("octarium-daemon");
    for forbidden in ["octarium-service", "octarium-sessions", "octarium-agents"] {
        assert!(
            !direct.contains(forbidden),
            "octarium-daemon must compose via octarium-host instead of directly depending on {forbidden}: {direct:?}"
        );
    }
}

#[test]
fn ui_feature_crates_do_not_depend_on_transport_or_backend_store() {
    let graph = graph();
    for pkg in &graph.workspace_members {
        if !pkg.starts_with("octarium-ui-") {
            continue;
        }
        assert!(
            !graph.has_prod_dep(pkg, "octarium-store"),
            "{pkg} must depend on octarium-client-store rather than octarium-store"
        );
        if pkg != "octarium-ui-core" {
            assert!(
                !graph.has_prod_dep(pkg, "octarium-transport"),
                "{pkg} must use octarium-ui-core ports instead of directly depending on octarium-transport"
            );
        }
    }
}

#[test]
fn agent_adapters_depend_only_on_l0_and_l1() {
    let graph = graph();
    let allowed: BTreeSet<&str> = [
        "octarium-domain",
        "octarium-protocol",
        "octarium-paths",
        "octarium-sync",
        "octarium-agent-protocol",
        "octarium-logging",
    ]
    .into_iter()
    .collect();
    for adapter in [
        "octarium-pi",
        "octarium-claude",
        "octarium-codex",
        "octarium-acp",
    ] {
        let deps = graph.direct_workspace_deps(adapter);
        let unexpected: Vec<&str> = deps
            .iter()
            .map(String::as_str)
            .filter(|dep| !allowed.contains(*dep))
            .collect();
        assert!(
            unexpected.is_empty(),
            "agent adapter {adapter} must only depend on L0/L1 contracts, found {unexpected:?}"
        );
    }
}

#[test]
fn supervisor_stays_minimal() {
    let graph = graph();
    let allowed: BTreeSet<&str> = ["process-supervisor"].into_iter().collect();
    let deps = graph.direct_workspace_deps("octarium-supervisor");
    let unexpected: Vec<&str> = deps
        .iter()
        .map(String::as_str)
        .filter(|dep| !allowed.contains(*dep))
        .collect();
    assert!(
        unexpected.is_empty(),
        "octarium-supervisor must depend only on process-supervisor, found unexpected production deps {unexpected:?}"
    );
}

#[test]
fn supervisor_has_zero_business_or_ai_sdk_dependencies() {
    let graph = graph();
    let closure = graph.closure_with_root("octarium-supervisor");
    let expected: BTreeSet<String> = ["octarium-supervisor", "process-supervisor"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        closure, expected,
        "octarium-supervisor transitive workspace closure must contain only itself and process-supervisor"
    );
    for pkg in &closure {
        assert!(
            !graph.has_prod_dep(pkg, "agent-client-protocol"),
            "supervisor transitive member {pkg} must not depend on agent-client-protocol"
        );
    }
}

#[test]
fn layered_crates_depend_strictly_downward() {
    let graph = graph();
    let test_only: BTreeSet<&str> = ["octarium-test-support", "octarium-service-tests"]
        .into_iter()
        .collect();
    let ranks: HashMap<&str, u8> = [
        // L0: pure domain, protocol, paths, sync, process-supervisor
        ("octarium-domain", 0),
        ("octarium-protocol", 0),
        ("octarium-paths", 0),
        ("octarium-sync", 0),
        ("process-supervisor", 0),
        // L1: contracts, transport, logging, bootstrap
        ("octarium-api", 1),
        ("octarium-logging", 1),
        ("octarium-bootstrap", 1),
        ("octarium-transport", 1),
        ("octarium-agent-protocol", 1),
        // L2: stores, wire, quic, git, terminal-agents, telemetry, daemon-manager, i18n, agent adapters
        ("octarium-client-store", 2),
        ("octarium-store", 2),
        ("octarium-wire", 2),
        ("octarium-quic", 2),
        ("octarium-git", 2),
        ("octarium-terminal-agents", 2),
        ("octarium-telemetry", 2),
        ("octarium-daemon-manager", 2),
        ("octarium-i18n", 2),
        ("octarium-pi", 2),
        ("octarium-claude", 2),
        ("octarium-codex", 2),
        ("octarium-acp", 2),
        // L3: runtime orchestrators and UI crates
        ("octarium-agents", 3),
        ("octarium-sessions", 3),
        ("octarium-service", 3),
        ("octarium-ui-kit", 3),
        ("octarium-ui-syntax", 3),
        ("octarium-ui-text", 3),
        ("octarium-ui-surface", 3),
        ("octarium-ui-message", 3),
        ("octarium-ui-core", 3),
        ("octarium-ui-browser", 3),
        ("octarium-ui-files", 3),
        ("octarium-ui-git", 3),
        ("octarium-ui-sessions", 3),
        ("octarium-ui-settings", 3),
        ("octarium-ui-terminal", 3),
        ("octarium-ui-workspace", 3),
        // L4: process host
        ("octarium-host", 4),
        // L5: executables
        ("octarium-client", 5),
        ("octarium-daemon", 5),
        ("octarium-supervisor", 5),
    ]
    .into_iter()
    .collect();

    for member in &graph.workspace_members {
        if test_only.contains(member.as_str()) {
            continue;
        }
        let pkg_rank = *ranks.get(member.as_str()).unwrap_or_else(|| {
            panic!(
                "unclassified workspace crate {member}; assign a layer rank in workspace_graph.rs"
            )
        });
        for dep in graph.direct_workspace_deps(member) {
            assert!(
                !test_only.contains(dep.as_str()),
                "production crate {member} must not depend on test crate {dep}"
            );
            let dep_rank = *ranks
                .get(dep.as_str())
                .unwrap_or_else(|| panic!("unclassified dependency crate {dep}"));
            assert!(
                dep_rank <= pkg_rank,
                "layer violation: {member} (L{pkg_rank}) depends on {dep} (L{dep_rank})"
            );
        }
    }

    assert_acyclic(graph);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Visited,
}

fn assert_acyclic(graph: &WorkspaceGraph) {
    fn dfs<'a>(
        node: &'a str,
        graph: &'a WorkspaceGraph,
        state: &mut HashMap<&'a str, VisitState>,
        stack: &mut Vec<&'a str>,
    ) {
        if let Some(existing) = state.get(node) {
            if *existing == VisitState::Visiting {
                panic!("cycle detected in workspace production dependencies: {stack:?} -> {node}");
            }
            return;
        }
        state.insert(node, VisitState::Visiting);
        stack.push(node);
        for dep in graph.direct_workspace_deps(node) {
            dfs(dep.as_str(), graph, state, stack);
        }
        stack.pop();
        state.insert(node, VisitState::Visited);
    }

    let mut state = HashMap::new();
    let mut stack = Vec::new();
    for member in &graph.workspace_members {
        dfs(member.as_str(), graph, &mut state, &mut stack);
    }
}
