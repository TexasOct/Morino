//! End-to-end tests for the daemon loopback Streamable HTTP MCP server and all 11 tools.
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::Command as StdCommand,
    sync::{Arc, Mutex},
    time::Duration,
};

use morino_agent_protocol::{
    AgentAvailability, AgentCapabilities, AgentCommandError, AgentEnvelope, AgentFactory,
    AgentIdentity, AgentKey, AgentLaunchRequest, AgentProfile, AgentRegistration, AgentRegistry,
    AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus, AgentStopOutcome,
    AgentVersion, ExtensionReply, ModelCatalog, NativeSessionIdentity, NativeSessionRef, Receipt,
    SessionIntent,
};
use morino_api::{Command, CommandResult, WorkspaceKey, identity::allocate_service_id};
use morino_domain::{
    SessionId,
    workspace::{WorkspaceDefinition, WorkspaceId},
};
use morino_host::{RuntimeDependencies, StartupConfig};
use morino_pi::agent::catalog::PiCatalog;
use morino_protocol::Epoch;
use morino_wire::host_agents::{WireAgentPreset, WireAgentProbeStatus};
use serde_json::{Value, json};
use tokio::runtime::Builder;

use super::{AgentToolService, tokens::MAX_ORCHESTRATION_DEPTH};
use crate::backend::{host::Host, state::DaemonState};

struct FakeProfile {
    key: &'static str,
}

impl AgentProfile for FakeProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(self.key),
            display_name: "Pi Fake".into(),
            version: AgentVersion::default(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::default()
    }

    fn availability(&self) -> AgentAvailability {
        AgentAvailability::Ready
    }
}

#[derive(Clone, Default)]
struct FakeFactory {
    launches: Arc<Mutex<Vec<AgentLaunchRequest>>>,
}

struct FakeRuntime {
    launches: Arc<Mutex<Vec<AgentLaunchRequest>>>,
    running: Option<SessionId>,
}

impl AgentFactory for FakeFactory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(FakeRuntime {
            launches: Arc::clone(&self.launches),
            running: None,
        })
    }
}

impl AgentRuntimeHost for FakeRuntime {
    fn status(&self, session_id: &SessionId) -> AgentStatus {
        if self.running.as_ref() == Some(session_id) {
            AgentStatus::Running { generation: 1 }
        } else {
            AgentStatus::NotRunning
        }
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        self.running = Some(request.session.clone());
        let native = NativeSessionIdentity::new(
            request.session.clone(),
            NativeSessionRef::opaque("fake", request.session.0.clone()),
        );
        self.launches.lock().unwrap().push(request);
        Ok(AgentStartResult::new(1, native))
    }

    fn send(
        &mut self,
        _session_id: &SessionId,
        _command: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new("fake-receipt"))
    }

    fn extension_response_typed(
        &mut self,
        _session_id: &SessionId,
        _response: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Ok(())
    }

    fn stop(&mut self, session_id: &SessionId, _timeout: Duration) -> AgentStopOutcome {
        self.running = None;
        AgentStopOutcome::NotRunning {
            session_id: session_id.clone(),
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        Vec::new()
    }
}

fn init_git_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let run = |args: &[&str]| {
        let status = StdCommand::new("git")
            .current_dir(path)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Morino Test")
            .env("GIT_AUTHOR_EMAIL", "test@morino.local")
            .env("GIT_COMMITTER_NAME", "Morino Test")
            .env("GIT_COMMITTER_EMAIL", "test@morino.local")
            .status()
            .expect("git available");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-b", "main"]);
    fs::write(path.join("README.md"), "hello\n").unwrap();
    run(&["add", "README.md"]);
    run(&["commit", "-m", "initial"]);
    run(&["branch", "existing-feat"]);
}

struct Harness {
    _dir: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
    service: Arc<AgentToolService>,
    state: Arc<DaemonState>,
    workspace: WorkspaceKey,
    project_id: String,
    caller_session: SessionId,
    token: String,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project_root = dir.path().join("repo");
        init_git_repo(&project_root);

        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        let service = Arc::new(AgentToolService::start(runtime.handle().clone()).unwrap());
        let mut registry = AgentRegistry::new();
        let catalog = Arc::new(PiCatalog::with_model_reader(Arc::new(|_| {
            Ok(ModelCatalog::default())
        })));
        let factory = FakeFactory::default();
        registry
            .register(
                AgentRegistration::new(Arc::new(FakeProfile { key: "pi" }), Arc::new(factory))
                    .with_catalog(catalog),
            )
            .unwrap();
        let deps = RuntimeDependencies::from_registry(registry, AgentKey::new("pi"))
            .unwrap()
            .with_session_mcp_provider({
                let svc = Arc::clone(&service);
                Arc::new(move |ws, sess| svc.mcp_servers_for_session(ws, sess))
            });
        let host = Host::open(
            StartupConfig {
                session_root_override: Some(dir.path().join("sessions")),
                data_dir: dir.path().join("data"),
                runtime_history_dir: None,
                worktrees_dir: Some(dir.path().join("worktrees")),
            },
            Epoch(1),
            deps,
        )
        .unwrap();
        let (owner, info, capabilities) = host.into_parts();
        let service_id = allocate_service_id(owner.backend_id().clone()).unwrap();
        let state = Arc::new(
            DaemonState::new(owner, info, capabilities, service_id)
                .with_worktrees_root(dir.path().join("worktrees")),
        );
        service.attach_state(Arc::clone(&state));

        let CommandResult::ProjectRegistered(project) = state
            .registry_command(Command::RegisterProject {
                root: project_root,
                display_name: "Demo Repo".into(),
                description: Some("Test repository".into()),
            })
            .unwrap()
        else {
            panic!("expected registered project");
        };
        let project_id = project.id.as_path().to_string_lossy().into_owned();
        let CommandResult::WorkspaceRegistered(workspace) = state
            .registry_command(Command::RegisterWorkspace {
                definition: WorkspaceDefinition {
                    id: WorkspaceId::parse("caller-workspace").unwrap(),
                    project_id: project.id,
                    checkout: None,
                    name: "Caller".into(),
                    session_ids: vec![],
                },
            })
            .unwrap()
        else {
            panic!("expected registered workspace");
        };
        let caller_session = SessionId::new("caller-session-1");
        let token = service.mcp_servers_for_session(&workspace, &caller_session)[0]
            .bearer_token
            .clone();
        Self {
            _dir: dir,
            _runtime: runtime,
            service,
            state,
            workspace,
            project_id,
            caller_session,
            token,
        }
    }

    fn http_request(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: &str,
        chunked: bool,
    ) -> (u16, String) {
        let addr = self
            .service
            .url()
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/mcp")
            .unwrap();
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
        if let Some(tok) = token {
            request.push_str(&format!("Authorization: Bearer {tok}\r\n"));
        }
        if chunked {
            request
                .push_str("Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n");
            request.push_str(&format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len()));
        } else {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ));
        }
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap();
        let status_line = head.lines().next().unwrap();
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (code, resp_body.to_owned())
    }

    fn rpc(&self, method: &str, params: Value) -> (u16, Value) {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })
        .to_string();
        let (status, resp) = self.http_request("POST", "/mcp", Some(&self.token), &body, false);
        let parsed = if resp.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&resp).unwrap()
        };
        (status, parsed)
    }

    fn call_tool(&self, name: &str, arguments: Value) -> (bool, Value) {
        let (status, rpc) = self.rpc(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        );
        assert_eq!(status, 200, "unexpected HTTP status for {name}: {rpc}");
        let result = &rpc["result"];
        let is_error = result["isError"].as_bool().unwrap_or(false);
        if is_error {
            (true, result["content"][0]["text"].clone())
        } else {
            (false, result["structuredContent"].clone())
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.service.shutdown();
        let _ = self.state.shutdown();
    }
}

#[test]
fn mcp_http_auth_handshake_and_catalog() {
    let h = Harness::new();

    // Missing token, wrong token, wrong path.
    let (status, _) = h.http_request("POST", "/mcp", None, "{}", false);
    assert_eq!(status, 401);
    let (status, _) = h.http_request("POST", "/mcp", Some(&"0".repeat(64)), "{}", false);
    assert_eq!(status, 401);
    let (status, _) = h.http_request("POST", "/other", Some(&h.token), "{}", false);
    assert_eq!(status, 404);

    // Token issuance is idempotent per session.
    let second_tok = h
        .service
        .mcp_servers_for_session(&h.workspace, &h.caller_session)[0]
        .bearer_token
        .clone();
    assert_eq!(second_tok, h.token);

    // Method handling & notifications.
    let (status, _) = h.http_request("GET", "/mcp", Some(&h.token), "", false);
    assert_eq!(status, 405);
    let (status, _) = h.http_request("DELETE", "/mcp", Some(&h.token), "", false);
    assert_eq!(status, 200);
    let (status, _) = h.http_request(
        "POST",
        "/mcp",
        Some(&h.token),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        false,
    );
    assert_eq!(status, 202);

    // Initialize + chunked ping.
    let (status, init) = h.rpc("initialize", json!({ "protocolVersion": "2025-03-26" }));
    assert_eq!(status, 200);
    assert_eq!(init["result"]["serverInfo"]["name"], "morino");
    let ping_body = r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#;
    let (status, ping_raw) = h.http_request("POST", "/mcp", Some(&h.token), ping_body, true);
    assert_eq!(status, 200);
    assert!(serde_json::from_str::<Value>(&ping_raw).unwrap()["result"].is_object());

    // All 11 tools are listed with valid schemas.
    let (status, list) = h.rpc("tools/list", json!({}));
    assert_eq!(status, 200);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    for tool in tools {
        assert!(tool["name"].as_str().unwrap().starts_with("morino_"));
        assert_eq!(tool["inputSchema"]["type"], "object");
    }

    // Revoked token is immediately rejected.
    h.service
        .tokens()
        .revoke_session(&h.workspace, &h.caller_session);
    let (status, _) = h.http_request("POST", "/mcp", Some(&h.token), ping_body, false);
    assert_eq!(status, 401);
}

#[test]
fn workspace_tools_cover_crud_worktree_branches_and_self_archive_guard() {
    let h = Harness::new();

    let (err, projects) = h.call_tool("morino_list_projects", json!({}));
    assert!(!err, "{projects}");
    assert_eq!(projects["current_project_id"], h.project_id);
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);

    let (err, branches) = h.call_tool("morino_list_branches", json!({}));
    assert!(!err, "{branches}");
    let branch_names: Vec<&str> = branches["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert!(branch_names.contains(&"main"));
    assert!(branch_names.contains(&"existing-feat"));

    // Invalid combination rejected.
    let (err, msg) = h.call_tool(
        "morino_create_workspace",
        json!({ "worktree": false, "branch": "feat/bad" }),
    );
    assert!(err);
    assert!(msg.as_str().unwrap().contains("worktree=true"));

    // Main-checkout workspace without title keeps placeholder naming.
    let (err, plain) = h.call_tool("morino_create_workspace", json!({}));
    assert!(!err, "{plain}");
    assert_eq!(plain["is_worktree"], false);
    assert_eq!(plain["placeholder_name"], true);
    let plain_id = plain["workspace_id"].as_str().unwrap().to_owned();

    // Worktree with a brand-new branch auto-enables worktree.
    let (err, wt_new) = h.call_tool(
        "morino_create_workspace",
        json!({ "branch": "feat/from-agent", "base": "main", "title": "Agent WT" }),
    );
    assert!(!err, "{wt_new}");
    assert_eq!(wt_new["is_worktree"], true);
    assert_eq!(wt_new["branch"], "feat/from-agent");
    assert_eq!(wt_new["placeholder_name"], false);

    // Worktree checking out an existing local branch auto-detects it.
    let (err, wt_existing) = h.call_tool(
        "morino_create_workspace",
        json!({ "branch": "existing-feat" }),
    );
    assert!(!err, "{wt_existing}");
    assert_eq!(wt_existing["is_worktree"], true);
    assert_eq!(wt_existing["branch"], "existing-feat");

    // Rename works on another workspace.
    let (err, renamed) = h.call_tool(
        "morino_rename_workspace",
        json!({ "workspace_id": plain_id, "name": "Renamed Plain" }),
    );
    assert!(!err, "{renamed}");
    assert_eq!(renamed["name"], "Renamed Plain");

    // Self-archive refused.
    let (err, msg) = h.call_tool(
        "morino_archive_workspace",
        json!({ "workspace_id": h.workspace.workspace.as_str() }),
    );
    assert!(err);
    assert!(msg.as_str().unwrap().contains("caller's own workspace"));

    // Archiving another workspace succeeds and shows up with include_archived=true.
    let (err, archived) = h.call_tool(
        "morino_archive_workspace",
        json!({ "workspace_id": plain_id }),
    );
    assert!(!err, "{archived}");
    assert_eq!(archived["archived"], true);

    let (err, visible) = h.call_tool("morino_list_workspaces", json!({}));
    assert!(!err, "{visible}");
    assert!(
        !visible["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ws| ws["workspace_id"] == plain_id)
    );
    let (err, all) = h.call_tool(
        "morino_list_workspaces",
        json!({ "include_archived": true }),
    );
    assert!(!err, "{all}");
    assert!(
        all["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ws| ws["workspace_id"] == plain_id && ws["archived"] == true)
    );
}

#[test]
fn agent_and_session_tools_cover_profiles_depth_limit_read_and_self_prompt_guard() {
    let h = Harness::new();
    h.state
        .agents_config
        .upsert_preset(WireAgentPreset {
            id: "reviewer".into(),
            name: "Code Reviewer".into(),
            agent: "pi".into(),
            model: "openai/gpt-5".into(),
            thinking: "high".into(),
            mode: "plan".into(),
            system_prompt: "Review carefully.".into(),
            when_to_use: "Deep code review tasks".into(),
            is_default: false,
        })
        .unwrap();

    let (err, agents) = h.call_tool("morino_list_agents", json!({}));
    assert!(!err, "{agents}");
    assert!(
        agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == "pi")
    );
    let profile = agents["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "reviewer")
        .unwrap();
    assert_eq!(profile["when_to_use"], "Deep code review tasks");
    assert_eq!(profile["has_system_prompt"], true);
    assert_eq!(agents["orchestration"]["current_depth"], 0);
    assert_eq!(
        agents["orchestration"]["max_depth"],
        MAX_ORCHESTRATION_DEPTH
    );
    assert_eq!(agents["orchestration"]["can_spawn_sessions"], true);

    // Self-prompt refused.
    let (err, msg) = h.call_tool(
        "morino_send_prompt",
        json!({
            "session_id": h.caller_session.0,
            "prompt": "loop forever"
        }),
    );
    assert!(err);
    assert!(msg.as_str().unwrap().contains("caller's own session"));

    // Create a session using profile name (case-insensitive) without starting external CLI.
    let (err, created) = h.call_tool(
        "morino_create_session",
        json!({
            "profile": "code reviewer",
            "title": "Review Task"
        }),
    );
    assert!(!err, "{created}");
    assert_eq!(created["agent"], "pi");
    assert_eq!(created["profile_id"], "reviewer");
    assert_eq!(created["depth"], 1);
    assert_eq!(created["prompt_dispatched"], false);
    let child_id = created["session_id"].as_str().unwrap().to_owned();

    // Verify child session appears in list_sessions and read_session works.
    let (err, listed) = h.call_tool("morino_list_sessions", json!({}));
    assert!(!err, "{listed}");
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session_id"] == child_id)
    );

    let (err, read) = h.call_tool(
        "morino_read_session",
        json!({ "session_id": child_id, "limit": 10 }),
    );
    assert!(!err, "{read}");
    assert_eq!(read["session_id"], child_id);
    assert_eq!(read["agent"], "pi");
    assert_eq!(read["returned_messages"], 0);

    // Depth limit enforced at MAX_ORCHESTRATION_DEPTH.
    h.service.tokens().register_spawned_session(
        &h.workspace,
        &h.caller_session,
        MAX_ORCHESTRATION_DEPTH,
    );
    let (err, msg) = h.call_tool("morino_create_session", json!({ "agent": "pi" }));
    assert!(err);
    assert!(
        msg.as_str()
            .unwrap()
            .contains("maximum agent orchestration nesting depth")
    );

    // Ensure WireAgentProbeStatus is referenced cleanly.
    let _ = WireAgentProbeStatus::Ready;
}
