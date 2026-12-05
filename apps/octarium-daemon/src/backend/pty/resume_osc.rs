//! OSC 7577 authentication and the managed Pi resume record.

use std::{fmt::Write as _, path::Path};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};

const CLOCK_WINDOW: u64 = 60;
const RECORD_BYTES: u64 = 8192;

/// The only durable datum is an already-validated, adapter-owned locator.
#[derive(Clone)]
pub(super) struct Record(std::path::PathBuf);

impl Record {
    pub(super) fn for_terminal(
        base: &Path,
        workspace: &octarium_api::WorkspaceKey,
        terminal: &str,
    ) -> Option<Self> {
        let enabled = std::env::var("OCTARIUM_OSC7577_WORKSPACES").ok()?;
        if unsafe { libc::geteuid() } == 0
            || !enabled
                .split(',')
                .any(|id| id.trim() == workspace.workspace.as_str())
        {
            return None;
        }
        let terminal = octarium_domain::workspace::WorkspaceTerminalId::parse(terminal).ok()?;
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

    pub(super) fn consume(&self) -> anyhow::Result<Option<Option<String>>> {
        use std::{
            io::Read,
            os::unix::fs::{MetadataExt, OpenOptionsExt},
        };
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.0)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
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
        let locator = serde_json::from_slice(&bytes)?;
        // Persist a consumed marker before starting. A fresh report can replace it.
        self.save(None)?;
        Ok(Some(locator))
    }

    pub(super) fn apply(
        &self,
        update: &Update,
        locator: Option<&str>,
        root: &Path,
    ) -> anyhow::Result<bool> {
        let selection = update.selection.as_ref();
        let locator = locator.filter(|locator| {
            selection.is_some_and(|selection| {
                selection.cwd.as_deref().is_none_or(|cwd| {
                    std::fs::canonicalize(cwd)
                        .ok()
                        .zip(std::fs::canonicalize(root).ok())
                        .is_some_and(|(cwd, root)| cwd == root)
                }) && octarium_terminal_agents::verify_pi_resume_selection(
                    locator,
                    root,
                    &selection.session,
                )
            })
        });
        self.save(locator)?;
        Ok(locator.is_some())
    }

    pub(super) fn clear(&self) -> anyhow::Result<()> {
        self.save(None)
    }

    fn save(&self, locator: Option<&str>) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(&locator)?;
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
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }
}

pub(super) fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub(super) struct Token(String);

impl Token {
    pub(super) fn generate() -> Option<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    /// Unauthenticated or stale input never mutates a resume record.
    pub(super) fn verify(
        &self,
        body: &[u8],
        owner: u32,
        now: u64,
        last: u64,
        extension: Option<&std::ffi::OsStr>,
    ) -> Option<Update> {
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
            selection: pi_selection(fields, extension),
        })
    }
}

pub(super) struct Update {
    pub(super) time: u64,
    /// Omission clears the prior record, including authenticated rejections.
    pub(super) selection: Option<PiSelection>,
}

impl Update {
    pub(super) fn expired(&self) -> bool {
        unix_seconds().abs_diff(self.time) > CLOCK_WINDOW
    }
}

pub(super) struct PiSelection {
    pub(super) session: String,
    pub(super) cwd: Option<String>,
}

fn pi_selection(fields: &str, extension: Option<&std::ffi::OsStr>) -> Option<PiSelection> {
    let mut keys = std::collections::HashSet::new();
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
            // Pi's default profile is the first allowed command shape.
            "mac" | "clear" => return None,
            "need" if !value.is_empty() => return None,
            _ => {}
        }
    }
    let mut values = arguments?.split(',');
    if decode(values.next()?)? != "pi" || decode(values.next()?)? != "--session" {
        return None;
    }
    let session = decode(values.next()?)?;
    if session.is_empty() || session.len() > 4096 || session.starts_with('-') {
        return None;
    }
    if let Some(flag) = values.next() {
        // Pi repeats the managed observer extension in its resume command. We
        // rebuild that extension on restore, so only accept the live launch path.
        if decode(flag)? != "--extension"
            || Some(std::ffi::OsStr::new(&decode(values.next()?)?)) != extension
            || values.next().is_some()
        {
            return None;
        }
    }
    Some(PiSelection { session, cwd })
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

    #[test]
    fn pi_report_accepts_only_the_current_managed_extension() {
        let encode = |args: &[&str]| {
            let args = args
                .iter()
                .map(|arg| STANDARD.encode(arg))
                .collect::<Vec<_>>()
                .join(",");
            format!("argv={args}")
        };
        let owned = std::ffi::OsStr::new("/tmp/current/pi.js");
        let args = ["pi", "--session", "id", "--extension", "/tmp/current/pi.js"];
        let report = encode(&args);
        assert_eq!(pi_selection(&report, Some(owned)).unwrap().session, "id");
        assert!(pi_selection(&report, None).is_none());
        assert!(pi_selection(&report, Some(std::ffi::OsStr::new("/tmp/other/pi.js"))).is_none());
        assert!(
            pi_selection(
                &encode(&[&args[..], &["--tools", "bash"]].concat()),
                Some(owned)
            )
            .is_none()
        );
    }

    #[test]
    fn official_clear_vector_only_applies_to_the_live_owner_and_time_window() {
        let token = Token("dummy-token-replace-me".into());
        let now = 1_795_543_200;
        let report = b"pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        let update = token.verify(report, 74877, now, 0, None).unwrap();
        assert_eq!(update.time, now);
        assert!(update.selection.is_none());
        assert!(token.verify(report, 74878, now, 0, None).is_none());
        assert!(token.verify(report, 74877, now + 61, 0, None).is_none());
        assert!(token.verify(report, 74877, now, now + 1, None).is_none());
        assert!(
            Token::generate()
                .unwrap()
                .verify(report, 74877, now, 0, None)
                .is_none()
        );
    }
}
