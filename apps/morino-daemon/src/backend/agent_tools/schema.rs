//! MCP tool catalog schemas for Morino's built-in orchestration tools.
use serde_json::{Value, json};

pub(crate) const TOOL_NAMES: &[&str] = &[
    "morino_list_projects",
    "morino_list_workspaces",
    "morino_list_branches",
    "morino_create_workspace",
    "morino_rename_workspace",
    "morino_archive_workspace",
    "morino_list_agents",
    "morino_create_session",
    "morino_list_sessions",
    "morino_read_session",
    "morino_send_prompt",
];

pub(crate) fn is_known_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "morino_list_projects",
            "description": "List registered Morino projects on this host and identify the caller's current project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_archived": {
                        "type": "boolean",
                        "description": "Include archived projects in the result. Defaults to false."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_list_workspaces",
            "description": "List Morino workspaces on this host, optionally filtered by project or including archived workspaces.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": {
                        "type": "string",
                        "description": "Optional project id (path) or unique display name to filter workspaces."
                    },
                    "include_archived": {
                        "type": "boolean",
                        "description": "Include archived workspaces in the result. Defaults to false."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_list_branches",
            "description": "List Git branches available in a registered Morino project repository.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": {
                        "type": "string",
                        "description": "Optional project id or unique display name. Defaults to the caller's project."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_create_workspace",
            "description": "Create a new workspace inside a registered project, optionally backed by a daemon-managed Git worktree and branch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": {
                        "type": "string",
                        "description": "Optional project id or unique display name. Defaults to the caller's project."
                    },
                    "title": {
                        "type": "string",
                        "description": "Optional explicit workspace title. Omit to keep placeholder naming so the first session can auto-name it."
                    },
                    "worktree": {
                        "type": "boolean",
                        "description": "Create a managed Git worktree. Automatically enabled when branch, base, or create_branch is specified."
                    },
                    "branch": {
                        "type": "string",
                        "description": "Branch name for the managed worktree (existing local branch or new branch depending on create_branch/existence)."
                    },
                    "base": {
                        "type": "string",
                        "description": "Optional start point (branch, tag, or commit) when creating a new worktree branch."
                    },
                    "create_branch": {
                        "type": "boolean",
                        "description": "Set true to force creating a new branch, false to require an existing local branch, or omit to detect automatically."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_rename_workspace",
            "description": "Rename a Morino workspace. Defaults to the caller's current workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_id": {
                        "type": "string",
                        "description": "Optional workspace id to rename. Defaults to the caller's workspace."
                    },
                    "name": {
                        "type": "string",
                        "description": "New non-empty workspace name."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "morino_archive_workspace",
            "description": "Archive another Morino workspace. Cannot archive the caller's own workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_id": {
                        "type": "string",
                        "description": "Target workspace id to archive."
                    }
                },
                "required": ["workspace_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "morino_list_agents",
            "description": "List enabled session agents, probe readiness, configured agent profiles/presets with when_to_use guidance, and current orchestration nesting depth.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "morino_create_session",
            "description": "Create a new session in a workspace using an enabled agent or profile preset, and optionally dispatch its initial prompt.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_id": {
                        "type": "string",
                        "description": "Optional target workspace id. Defaults to the caller's workspace."
                    },
                    "agent": {
                        "type": "string",
                        "description": "Optional enabled session agent id. Overrides the profile's agent when both are provided."
                    },
                    "profile": {
                        "type": "string",
                        "description": "Optional preset profile id or name from morino_list_agents."
                    },
                    "title": {
                        "type": "string",
                        "description": "Optional explicit session title. Omit to allow automatic session naming."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model identifier (e.g. 'model-id' or 'provider/model-id'). Overrides profile model."
                    },
                    "thinking": {
                        "type": "string",
                        "description": "Optional thinking level (e.g. 'low', 'medium', 'high'). Overrides profile thinking."
                    },
                    "mode": {
                        "type": "string",
                        "description": "Optional session mode option value. Overrides profile mode."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Optional initial task prompt to dispatch immediately after creating the session."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_list_sessions",
            "description": "List discovered and active sessions inside a workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace_id": {
                        "type": "string",
                        "description": "Optional target workspace id. Defaults to the caller's workspace."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "morino_read_session",
            "description": "Read metadata and recent visible messages from a session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "Target session id."
                    },
                    "workspace_id": {
                        "type": "string",
                        "description": "Optional workspace id owning the session; resolved automatically when omitted."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of trailing visible messages to return (1..=100, default 20)."
                    }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "morino_send_prompt",
            "description": "Send a prompt, steering message, or follow-up to another session. Cannot target the caller's own session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "Target session id."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Non-empty prompt text to deliver."
                    },
                    "workspace_id": {
                        "type": "string",
                        "description": "Optional workspace id owning the session; resolved automatically when omitted."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["prompt", "steer", "follow_up"],
                        "description": "Delivery mode. Defaults to 'prompt'."
                    }
                },
                "required": ["session_id", "prompt"],
                "additionalProperties": false
            }
        }
    ])
}
