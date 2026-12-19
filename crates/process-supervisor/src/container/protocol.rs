//! Wire types for the frozen `supervisor.v2` JSONL-over-Unix-socket container protocol.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: &str = "supervisor.v2";
pub const PROTOCOL_VERSION_NUM: u32 = 2;
pub const MAX_META_BYTES: usize = 64 * 1024;
pub const DEFAULT_PTY_RING_BYTES: usize = 2 << 20;
pub const DEFAULT_PIPES_BUFFER_BYTES: usize = 2 << 20;
pub const STDERR_TAIL_BYTES: usize = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mode {
    Pty {
        rows: u16,
        cols: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    Pipes {
        #[serde(default = "default_pipes_limit")]
        stdout_limit_bytes: usize,
    },
}

fn default_pipes_limit() -> usize {
    DEFAULT_PIPES_BUFFER_BYTES
}

impl Mode {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Pty { .. } => "pty",
            Self::Pipes { .. } => "pipes",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    ProcSpawn {
        id: String,
        #[serde(default)]
        label: String,
        mode: Mode,
        argv: Vec<String>,
        cwd: String,
        #[serde(default)]
        env: Vec<(String, String)>,
        #[serde(default)]
        meta_b64: String,
    },
    ProcList,
    ProcAttach {
        id: String,
        from_cursor: u64,
    },
    ProcCheckpoint {
        id: String,
        ack_cursor: u64,
        meta_b64: String,
    },
    ProcClose {
        id: String,
        #[serde(default = "default_graceful_ms")]
        graceful_ms: u64,
    },
    WorkerRestart {
        planned: bool,
    },
    WorkerObserve,
    ShutdownAll,
}

fn default_graceful_ms() -> u64 {
    500
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Ok { result: Value },
    Err { code: String, detail: String },
}

impl Response {
    pub fn ok(value: impl Serialize) -> Self {
        Self::Ok {
            result: serde_json::to_value(value).expect("container response serializes"),
        }
    }

    pub fn err(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Err {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcSummary {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub mode_kind: String,
    pub pid: u32,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub first_cursor: u64,
    pub next_cursor: u64,
    pub ack_cursor: u64,
    pub clean_handoff: bool,
    pub runtime_dir: String,
    pub meta_b64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerHealth {
    Running,
    CrashLoop,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerStatus {
    pub protocol: String,
    pub health: WorkerHealth,
    pub detail: Option<String>,
    pub hosted_procs: usize,
}

/// Frames sent from supervisor to attached client after `ProcAttach` returns `Ok`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ServerFrame {
    Stdout {
        first: u64,
        next: u64,
        gap: bool,
        data_b64: String,
    },
    Stderr {
        data_b64: String,
    },
    Exited {
        code: Option<i32>,
    },
}

/// Frames sent from attached client to supervisor after `ProcAttach` returns `Ok`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ClientFrame {
    Write {
        data_b64: String,
    },
    Resize {
        rows: u16,
        cols: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    Ack {
        cursor: u64,
    },
    Signal {
        sig: i32,
    },
    Detach,
}
