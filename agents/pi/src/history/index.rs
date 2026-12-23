use std::{
    cmp::Reverse,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

use anyhow::{Context as _, Result};
use octarium_domain::{self as domain, RuntimeState, SessionId, SessionSummary};
use serde_json::Value;

use super::SessionHeaderWire;

pub fn default_session_root(workspace: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let encoded = workspace
        .to_string_lossy()
        .trim_start_matches(['/', '\\'])
        .replace(['/', '\\', ':'], "-");
    Some(
        home.join(".pi/agent/sessions")
            .join(format!("--{encoded}--")),
    )
}

/// Resolve a recorded session locator against the roots a session file can live
/// in today.
///
/// Stores recorded absolute paths, so moving the session root — another host, a
/// copied data directory, a renamed deployment — left the history behind a path
/// that no longer exists. The file name is the stable part of a Pi session, so
/// the same session is found under whichever root holds it now.
pub(crate) fn resolve_session_file(recorded: &Path, roots: &[&Path]) -> PathBuf {
    if recorded.is_file() {
        return recorded.to_path_buf();
    }
    let Some(name) = recorded.file_name() else {
        return recorded.to_path_buf();
    };
    roots
        .iter()
        .map(|root| root.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| recorded.to_path_buf())
}

pub fn discover_sessions(workspace: &Path, session_root: &Path) -> Result<Vec<SessionSummary>> {
    let canonical_workspace = workspace
        .canonicalize()
        .with_context(|| format!("workspace {} is unavailable", workspace.display()))?;
    let entries = match fs::read_dir(session_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("failed to read Pi session directory"),
    };

    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
            continue;
        }
        if let Some(session) = read_session_summary(&path, &canonical_workspace)? {
            sessions.push(session);
        }
    }
    sessions.sort_by_key(|session| Reverse(session.last_activity));
    Ok(sessions)
}

/// Read the identity Pi will load with `--session`, without scanning history.
/// Invalid or incomplete headers have no trustworthy identity.
pub(crate) fn session_file_identity(path: &Path) -> Result<Option<SessionId>> {
    let file = File::open(path)
        .with_context(|| format!("failed to read Pi session {}", path.display()))?;
    let mut lines = BufReader::new(file).lines();
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    Ok(parse_session_header(&line?).map(|(id, _)| id))
}

fn parse_session_header(line: &str) -> Option<(SessionId, PathBuf)> {
    let raw: Value = serde_json::from_str(line).ok()?;
    raw.as_object()?;
    let header: SessionHeaderWire = serde_json::from_value(raw).ok()?;
    if header.record_type.as_deref() != Some("session") {
        return None;
    }
    let id = header.id?;
    if id.is_empty() {
        return None;
    }
    let cwd = header.cwd?;
    Some((SessionId::new(id), PathBuf::from(cwd)))
}

fn read_session_summary(path: &Path, workspace: &Path) -> Result<Option<SessionSummary>> {
    let file = File::open(path)
        .with_context(|| format!("failed to read Pi session {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let Some((id, cwd)) = parse_session_header(&line) else {
        return Ok(None);
    };
    if cwd.canonicalize().ok().as_deref() != Some(workspace) {
        return Ok(None);
    }

    let mut name = None;
    let mut first_message = None;
    loop {
        line.clear();
        // As with BufRead::lines, a body read error ends the scan, while a
        // malformed JSON record can be skipped.
        if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
            break;
        }
        let needs_title = first_message.is_none();
        // Any spelling of these ASCII type values other than the literal
        // quoted value must contain a Unicode escape. Keep those lines on
        // the full parser so escaped strings and duplicate keys still work.
        if !line.contains("\"session_info\"")
            && !(needs_title && line.contains("\"message\""))
            && !line.contains("\\u")
        {
            continue;
        }
        let Ok(mut value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("session_info") {
            match value.get("name") {
                None | Some(Value::Null) => name = None,
                Some(Value::String(next)) => {
                    name = domain::session::catalog::explicit_name(Some(next))
                }
                _ => {}
            }
        }
        if needs_title && value.get("type").and_then(Value::as_str) == Some("message") {
            let message = crate::protocol::normalize_message(
                value
                    .get_mut("message")
                    .map(Value::take)
                    .unwrap_or(Value::Null),
            );
            first_message =
                domain::session::catalog::first_user_display_title(&message).map(Arc::from);
        }
    }

    let last_activity = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let name_display = name
        .as_deref()
        .map(|s| Arc::from(domain::session::catalog::display_title(s)));
    Ok(Some(SessionSummary {
        id,
        session_file: Some(path.to_path_buf()),
        workspace_root: workspace.to_path_buf(),
        name,
        name_display,
        first_message,
        last_activity,
        runtime_state: RuntimeState::Dormant,
        unread_activity: false,
    }))
}

#[cfg(test)]
mod tests {
    use octarium_domain::SessionId;
    use serde_json::{Value, json};

    use super::{discover_sessions, resolve_session_file, session_file_identity};

    #[test]
    fn generated_skill_discovery_title_preserves_history_bytes() {
        for suffix in ["", "\n\nActual request"] {
            let workspace = tempfile::tempdir().unwrap();
            let sessions = tempfile::tempdir().unwrap();
            let text = format!(
                "<skill name=\"design\" location=\"/tmp/design.md\">\nReferences are relative to /tmp.\n\nSECRET\n</skill>{suffix}"
            );
            let raw = json!({"role":"user", "content":text});
            let bytes = format!(
                "{}\n{}\n",
                json!({"type":"session","id":"skill","cwd":workspace.path()}),
                json!({"type":"message","message":raw})
            );
            let path = sessions.path().join("skill.jsonl");
            std::fs::write(&path, &bytes).unwrap();
            let summaries = discover_sessions(workspace.path(), sessions.path()).unwrap();
            assert_eq!(
                summaries[0].display_name_or("empty"),
                if suffix.is_empty() {
                    "/skill:design"
                } else {
                    "Actual request"
                }
            );
            assert_eq!(std::fs::read_to_string(path).unwrap(), bytes);
        }
    }

    #[test]
    fn shared_sdk_title_fixtures_match_discovery_without_writes() {
        let fixtures: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/pi-session-titles.json"))
                .unwrap();
        for fixture in fixtures.as_array().unwrap() {
            let workspace = tempfile::tempdir().unwrap();
            let sessions = tempfile::tempdir().unwrap();
            let mut entries =
                vec![json!({"type":"session","id":fixture["id"],"cwd":workspace.path()})];
            for message in fixture["messages"].as_array().unwrap() {
                entries.push(json!({"type":"message","message":message}));
            }
            for name in fixture["names"].as_array().into_iter().flatten() {
                entries.push(if name.is_null() {
                    json!({"type":"session_info"})
                } else {
                    json!({"type":"session_info","name":name})
                });
            }
            let bytes = entries.iter().map(|e| format!("{e}\n")).collect::<String>();
            let path = sessions.path().join("session.jsonl");
            std::fs::write(&path, &bytes).unwrap();
            let summaries = discover_sessions(workspace.path(), sessions.path()).unwrap();
            let summary = &summaries[0];
            assert_eq!(
                summary.display_name_or("(no messages)"),
                fixture["display"].as_str().unwrap_or("(no messages)"),
                "{}",
                fixture["id"]
            );
            let expected_name =
                octarium_domain::session::catalog::explicit_name(fixture["name"].as_str());
            assert_eq!(summary.name, expected_name);
            let raw_first = fixture["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|m| {
                    octarium_domain::session::catalog::first_user_text(
                        &crate::protocol::normalize_message(m.clone()),
                    )
                });
            assert_eq!(
                raw_first.as_deref().unwrap_or("(no messages)"),
                fixture["firstMessage"].as_str().unwrap()
            );
            assert_eq!(std::fs::read_to_string(path).unwrap(), bytes);
        }
    }

    #[test]
    fn discovery_uses_the_file_header_identity_not_the_filename() {
        let workspace = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let path = sessions.path().join("different-name.jsonl");
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({"type":"session","id":"canonical","cwd":workspace.path()}),
                json!({"type":"session_info","name":"A name"})
            ),
        )
        .unwrap();
        let discovered = discover_sessions(workspace.path(), sessions.path()).unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, SessionId::new("canonical"));
        assert_eq!(discovered[0].session_file.as_deref(), Some(path.as_path()));
        assert_eq!(discovered[0].name.as_deref(), Some("A name"));
        assert_eq!(
            session_file_identity(&path).unwrap(),
            Some(discovered[0].id.clone())
        );
    }

    #[test]
    fn summary_preserves_escaped_types_late_titles_and_last_duplicate_key() {
        let workspace = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let path = sessions.path().join("escaped.jsonl");
        let header = json!({"type":"session","id":"escaped","cwd":workspace.path()});
        let prefix = [
            r#"{"type":"message","message":{"role":"assistant","content":"Not a title"}}"#,
            r#"{"type":"ignored","type":"m\u0065ssage","message":{"role":"user","content":"First request"}}"#,
            r#"{"type":"message","message":{"role":"user","content":"Later request"}}"#,
            r#"{"type":"session_info","name":"Wrong type","type":"custom"}"#,
            r#"{"type":"session_info","name":"Old name"}"#,
            r#"{"type":"session_info","name":"Malformed""#,
            r#"{"type":"session_info","name":123}"#,
            r#"{"type":"ignored","type":"session\u005finfo","name":"Late rename"}"#,
        ].join("\r\n");
        for (suffix, expected) in [
            ("", Some("Late rename")),
            ("\r\n{\"type\":\"session_info\",\"name\":null}", None),
        ] {
            let bytes = format!("{header}\r\n{prefix}{suffix}");
            std::fs::write(&path, bytes.as_bytes()).unwrap();
            let summaries = discover_sessions(workspace.path(), sessions.path()).unwrap();
            assert_eq!(summaries[0].name.as_deref(), expected);
            assert_eq!(summaries[0].first_message.as_deref(), Some("First request"));
            assert_eq!(std::fs::read(&path).unwrap(), bytes.as_bytes());
        }
    }

    #[test]
    fn invalid_utf8_in_the_body_ends_discovery_before_later_title_edits() {
        let workspace = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let path = sessions.path().join("invalid-body.jsonl");
        let header = json!({"type":"session","id":"invalid-body","cwd":workspace.path()});
        let mut bytes =
            format!("{header}\n{{\"type\":\"session_info\",\"name\":\"Kept\"}}\n").into_bytes();
        bytes.extend_from_slice(
            b"{\"type\":\"custom\",\"payload\":\"\xff\"}\n{\"type\":\"session_info\"}\n",
        );
        std::fs::write(&path, bytes).unwrap();
        let summaries = discover_sessions(workspace.path(), sessions.path()).unwrap();
        assert_eq!(summaries[0].name.as_deref(), Some("Kept"));
    }

    #[test]
    fn invalid_header_is_not_a_session_identity() {
        let workspace = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        for (index, header) in [
            json!({"type":"message","id":"wrong","cwd":workspace.path()}),
            json!({"type":"session","id":"","cwd":workspace.path()}),
            json!({"type":"session","id":"missing-cwd"}),
            json!({"type":"session","id":42,"cwd":workspace.path()}),
            json!({"type":"session","id":"wrong-cwd","cwd":42}),
            json!(["session", "sequence", workspace.path(), 3]),
        ]
        .into_iter()
        .enumerate()
        {
            let path = sessions.path().join(format!("{index}.jsonl"));
            std::fs::write(&path, format!("{header}\n")).unwrap();
            assert_eq!(session_file_identity(&path).unwrap(), None);
        }
        assert!(
            discover_sessions(workspace.path(), sessions.path())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_recorded_session_file_survives_the_session_root_moving() {
        let gone = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        let name = "2026-11-26T01-09-49-776Z_01a21566.jsonl";
        let recorded = gone.path().join(name);
        std::fs::write(gone.path().join("other.jsonl"), b"").unwrap();
        // The recorded root is gone: the same session is the same file name under
        // whichever root holds it now.
        assert_eq!(
            resolve_session_file(&recorded, &[moved.path()]),
            recorded,
            "nothing to fall back to keeps the recorded path, so the error names it"
        );
        std::fs::write(moved.path().join(name), b"").unwrap();
        assert_eq!(
            resolve_session_file(&recorded, &[moved.path()]),
            moved.path().join(name)
        );
        // A root that still holds the recorded path wins over any other candidate.
        std::fs::write(&recorded, b"").unwrap();
        assert_eq!(resolve_session_file(&recorded, &[moved.path()]), recorded);
    }
}
