//! OSC 7577 authentication and the managed Pi resume record.

use std::{
    collections::HashSet,
    fmt::Write as _,
    fs::OpenOptions,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CLOCK_WINDOW: u64 = 60;
const RECORD_BYTES: u64 = 8192;

/// The only durable datum is an already-validated, adapter-owned locator.
#[derive(Clone)]
pub(super) struct Record(PathBuf);

impl Record {
    pub(super) fn for_terminal(
        base: &Path,
        workspace: &WorkspaceKey,
        terminal: &str,
    ) -> Option<Self> {
        let enabled = std::env::var("MORINO_OSC7577_WORKSPACES").ok()?;
        if unsafe { libc::geteuid() } == 0
            || !enabled
                .split(',')
                .any(|id| id.trim() == workspace.workspace.as_str())
        {
            return None;
        }
        let terminal = WorkspaceTerminalId::parse(terminal).ok()?;
        let mut scope = Sha256::new();
        scope.update(workspace.backend.as_str());
        scope.update([0]);
        scope.update(workspace.workspace.as_str());
        scope.update([0]);
        scope.update(terminal.as_str());
        let mut name = String::with_capacity(64);
        for byte in scope.finalize() {
            write!(name, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Some(Self(base.join(name)))
    }

    pub(super) fn exists(&self) -> bool {
        self.0.is_file()
    }

    pub(super) fn consume(&self) -> anyhow::Result<Option<Option<Selection>>> {
        use std::{
            io::Read,
            os::unix::fs::{MetadataExt, OpenOptionsExt},
        };
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.0)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
            || metadata.len() > RECORD_BYTES
        {
            anyhow::bail!("unsafe OSC 7577 resume record");
        }
        let mut bytes = Vec::new();
        file.take(RECORD_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > RECORD_BYTES {
            anyhow::bail!("oversized OSC 7577 resume record");
        }
        let selection = serde_json::from_slice(&bytes)?;
        // Persist a consumed marker before starting. A fresh report can replace it.
        self.save(None)?;
        Ok(Some(selection))
    }

    /// A validated resume command, or an adapter-owned locator that already
    /// names the exact native session. Neither is executed without policy.
    pub(super) fn apply(
        &self,
        update: &Update,
        locator: Option<&str>,
        kind: TerminalAgentKind,
        root: &Path,
    ) -> anyhow::Result<bool> {
        let selection = update.selection.as_ref().and_then(|selection| {
            let locator = locator.filter(|locator| {
                pi_session(&selection.argv).is_some_and(|session| {
                    octarium_terminal_agents::verify_pi_resume_selection(locator, root, session)
                })
            });
            if kind == TerminalAgentKind::Pi {
                // Pi restores through its adapter so the managed observer and
                // exact session checks stay in force.
                return locator.map(|locator| Selection::Locator(locator.to_owned()));
            }
            selection.policy(root).then(|| Selection::Command {
                argv: selection.argv.clone(),
                cwd: root.to_path_buf(),
            })
        });
        self.save(selection.as_ref())?;
        Ok(selection.is_some())
    }

    pub(super) fn clear(&self) -> anyhow::Result<()> {
        self.save(None)
    }

    fn save(&self, selection: Option<&Selection>) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(&selection)?;
        if bytes.len() as u64 > RECORD_BYTES {
            anyhow::bail!("oversized OSC 7577 resume record");
        }
        let parent = self
            .0
            .parent()
            .ok_or_else(|| anyhow::anyhow!("resume record directory missing"))?;
        std::fs::create_dir_all(parent)?;
        octarium_store::persistence::base::atomic::write_atomic_private(&self.0, &bytes)?;
        Ok(())
    }

    pub(super) fn remove(&self) -> anyhow::Result<()> {
        match std::fs::remove_file(&self.0) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }
}

pub(super) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub(super) struct Token(String);

impl Token {
    pub(super) fn generate() -> Option<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub(super) fn from_raw(raw: String) -> Option<Self> {
        (!raw.is_empty() && raw.len() <= 128).then_some(Self(raw))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    /// Unauthenticated or stale input never mutates a resume record.
    pub(super) fn verify(&self, body: &[u8], owner: u32, now: u64, last: u64) -> Option<Update> {
        let marker = b":mac=";
        let index = body.len().checked_sub(marker.len() + 64)?;
        let raw = body.get(..index)?;
        let hex = body.get(index..)?.strip_prefix(marker)?;
        let mut claimed = [0u8; 32];
        for ([high, low], byte) in hex.as_chunks::<2>().0.iter().zip(&mut claimed) {
            *byte = (hex_nibble(*high)? << 4) | hex_nibble(*low)?;
        }
        let mut hash = Sha256::new();
        hash.update(raw);
        hash.update(b":");
        hash.update(self.as_str());
        let expected = hash.finalize();
        if !crate::ipc::auth::constant_time_eq(&expected, &claimed) {
            return None;
        }
        let fields = std::str::from_utf8(raw).ok()?;
        let mut pid = None;
        let mut time = None;
        for (key, value) in fields.split(':').filter_map(|pair| pair.split_once('=')) {
            match key {
                "pid" => pid = decimal(value),
                "time" => time = decimal(value),
                _ => {}
            }
        }
        let time = time?;
        if pid != Some(u64::from(owner)) || now.abs_diff(time) > CLOCK_WINDOW || time < last {
            return None;
        }
        Some(Update {
            time,
            selection: reported(fields),
        })
    }
}

pub(super) struct Update {
    pub(super) time: u64,
    /// Omission clears the prior record, including authenticated rejections.
    pub(super) selection: Option<Reported>,
}

impl Update {
    pub(super) fn expired(&self) -> bool {
        unix_seconds().abs_diff(self.time) > CLOCK_WINDOW
    }
}

/// Durable, already-validated resume intent. Locators belong to an adapter;
/// commands are executed directly and never through a shell string.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Selection {
    Locator(String),
    Command { argv: Vec<String>, cwd: PathBuf },
}

/// A program's reported resume command, before policy accepts it.
pub(super) struct Reported {
    pub(super) argv: Vec<String>,
    pub(super) cwd: Option<String>,
}

impl Reported {
    /// The workspace root, a known product program, and the protocol's own
    /// bounds decide whether this command may be offered for restore.
    fn policy(&self, root: &Path) -> bool {
        let Some(cwd) = &self.cwd else { return false };
        let same_root = std::fs::canonicalize(cwd)
            .ok()
            .zip(std::fs::canonicalize(root).ok())
            .is_some_and(|(cwd, root)| cwd == root);
        same_root
            && self.argv.first().is_some_and(|program| {
                Path::new(program)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| octarium_terminal_agents::kind_for_program(name).is_some())
            })
    }
}

fn reported(fields: &str) -> Option<Reported> {
    let mut keys = HashSet::new();
    let mut arguments = None;
    let mut cwd = None;
    for pair in fields.split(':') {
        let (key, value) = pair.split_once('=')?;
        if key.is_empty()
            || !key.bytes().all(|byte| byte.is_ascii_lowercase())
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.,+/=-".contains(&byte))
            || !keys.insert(key)
        {
            return None;
        }
        match key {
            "pid" | "time" => {
                decimal(value)?;
            }
            "argv" => arguments = Some(value),
            "cwd" => {
                let value = decode(value)?;
                if !Path::new(&value).is_absolute() {
                    return None;
                }
                cwd = Some(value);
            }
            "mac" | "clear" => return None,
            "need" if !value.is_empty() => return None,
            _ => {}
        }
    }
    let argv = arguments?
        .split(',')
        .map(decode)
        .collect::<Option<Vec<_>>>()?;
    if argv.is_empty()
        || argv.len() > 64
        || argv
            .iter()
            .any(|argument| argument.is_empty() || argument.len() > 4096)
    {
        return None;
    }
    Some(Reported { argv, cwd })
}

/// Pi names its native session after `--session`; other profiled products use
/// their adapter locator instead of argv inspection.
fn pi_session(argv: &[String]) -> Option<&str> {
    let [program, flag, session, ..] = argv else {
        return None;
    };
    (program == "pi" && flag == "--session" && !session.is_empty() && !session.starts_with('-'))
        .then_some(session.as_str())
}

fn decimal(text: &str) -> Option<u64> {
    if text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn decode(text: &str) -> Option<String> {
    let bytes = STANDARD
        .decode(text)
        .or_else(|_| STANDARD_NO_PAD.decode(text))
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(args: &[&str], cwd: &Path) -> String {
        let args = args
            .iter()
            .map(|arg| STANDARD.encode(arg))
            .collect::<Vec<_>>()
            .join(",");
        format!("argv={args}:cwd={}", STANDARD.encode(cwd.to_str().unwrap()))
    }

    #[test]
    fn a_reported_command_needs_a_known_program_and_the_workspace_root() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let report = reported(&encode(&["kilo", "--resume", "abc"], root)).unwrap();
        assert!(report.policy(root));
        assert!(pi_session(&report.argv).is_none());

        let other = tempfile::tempdir().unwrap();
        assert!(!report.policy(other.path()), "cwd must be this workspace");

        assert!(
            !reported(&encode(&["definitely-not-a-product", "resume"], root))
                .unwrap()
                .policy(root)
        );

        assert!(
            reported(&format!(
                "argv={}:cwd={}",
                STANDARD.encode("kilo"),
                STANDARD.encode("workspace")
            ))
            .is_none(),
            "cwd must be absolute"
        );
    }

    #[test]
    fn protocol_bounds_limit_argv_entries() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let many: Vec<&str> = std::iter::repeat_n("x", 65).collect();
        assert!(reported(&encode(&many, root)).is_none());
        let long = "y".repeat(4097);
        assert!(reported(&encode(&["kilo", long.as_str()], root)).is_none());
    }

    #[test]
    fn pi_still_names_its_native_session_for_the_locator_check() {
        assert_eq!(
            pi_session(&["pi".into(), "--session".into(), "id".into()]),
            Some("id")
        );
        assert!(pi_session(&["kilo".into(), "resume".into(), "id".into()]).is_none());
    }

    #[test]
    fn official_clear_vector_only_applies_to_the_live_owner_and_time_window() {
        let token = Token("dummy-token-replace-me".into());
        let now = 1_795_543_200;
        let report = b"pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        let update = token.verify(report, 74877, now, 0).unwrap();
        assert_eq!(update.time, now);
        assert!(update.selection.is_none());
        assert!(token.verify(report, 74878, now, 0).is_none());
        assert!(token.verify(report, 74877, now + 61, 0).is_none());
        assert!(token.verify(report, 74877, now, now + 1).is_none());
        assert!(
            Token::generate()
                .unwrap()
                .verify(report, 74877, now, 0)
                .is_none()
        );
    }
}
