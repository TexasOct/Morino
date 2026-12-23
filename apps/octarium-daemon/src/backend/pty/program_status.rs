//! Per-PTY OSC 7501 program status records.

use std::collections::VecDeque;

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use octarium_domain::workspace::TerminalAgentKind;
use octarium_wire::pty::{WireProgramBlock, WireProgramState, WireProgramStatus};

const MAX_RECORDS: usize = 64;

#[derive(Default)]
pub(super) struct ProgramStatus {
    // Least recently updated first.
    records: VecDeque<WireProgramStatus>,
}

impl ProgramStatus {
    pub(super) fn update(&mut self, body: &[u8]) {
        let Some((id, report)) = parse(body) else {
            return;
        };
        if let Some(report) = report {
            self.records.retain(|record| record.id != id);
            if self.records.len() == MAX_RECORDS {
                self.records.pop_front();
            }
            self.records.push_back(report);
        } else if id.is_empty() {
            self.reset();
        } else {
            self.records.retain(|record| {
                record.id != id
                    && !record
                        .id
                        .strip_prefix(&id)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
        }
    }

    pub(super) fn reset(&mut self) {
        self.records.clear();
    }

    pub(super) fn snapshot(&self) -> Vec<WireProgramStatus> {
        self.records.iter().cloned().collect()
    }

    pub(super) fn restore(&mut self, records: Vec<WireProgramStatus>) {
        self.records.clear();
        for record in records.into_iter().take(MAX_RECORDS) {
            self.records.push_back(record);
        }
    }

    pub(super) fn clear_foreground_agents(&mut self) -> bool {
        let previous = self.records.len();
        self.records.retain(|record| {
            record
                .app
                .as_deref()
                .and_then(TerminalAgentKind::from_program_status_app)
                .is_none()
        });
        self.records.len() != previous
    }

    pub(super) fn foreground_ended(&mut self) {
        self.records.retain(|record| {
            matches!(
                record.state,
                WireProgramState::Done | WireProgramState::Error
            )
        });
    }

    pub(super) fn summary(&self) -> Option<WireProgramStatus> {
        let mut report = self
            .records
            .iter()
            .max_by_key(|record| match record.state {
                WireProgramState::Idle => 0,
                WireProgramState::Done => 1,
                WireProgramState::Error => 2,
                WireProgramState::Working => 3,
                WireProgramState::Blocked => 4,
            })?
            .clone();
        let mut parent = report.id.as_str();
        while report.app.is_none() && !parent.is_empty() {
            parent = parent.rsplit_once('/').map_or("", |(head, _)| head);
            report.app = self
                .records
                .iter()
                .find(|record| record.id == parent)
                .and_then(|record| record.app.clone());
        }
        Some(report)
    }
}

fn parse(body: &[u8]) -> Option<(String, Option<WireProgramStatus>)> {
    let mut state = None;
    let mut id = None;
    let mut app = None;
    let mut kind = None;
    let mut progress = None;
    let mut title = None;
    let mut message = None;
    for pair in body.split(|&byte| byte == b':') {
        let Some(separator) = pair.iter().position(|&byte| byte == b'=') else {
            continue;
        };
        let key = pair[..separator].trim_ascii();
        let value = pair[separator + 1..].trim_ascii();
        if key.is_empty() || !key.iter().all(u8::is_ascii_lowercase) {
            continue;
        }
        if key == b"id" && !value.iter().copied().all(value_byte) {
            return None;
        }
        if !value.iter().copied().all(value_byte) {
            continue;
        }
        if key.len() > 16 {
            return None;
        }
        match key {
            b"state" => state = Some(value),
            b"id" => {
                if value.len() > 128 {
                    return None;
                }
                id = Some(value);
            }
            b"app" => {
                if value.len() > 32 {
                    return None;
                }
                app = Some(value);
            }
            b"kind" => kind = Some(value),
            b"progress" => progress = Some(value),
            b"title" => title = Some(decode_text(value, 256, 192)?),
            b"msg" => message = Some(decode_text(value, 2732, 2048)?),
            _ => {}
        }
    }

    let id = match id {
        Some(id)
            if id.split(|&byte| byte == b'/').count() <= 8
                && id.split(|&byte| byte == b'/').all(segment) =>
        {
            std::str::from_utf8(id).ok()?.to_owned()
        }
        Some(_) => return None,
        None => String::new(),
    };
    let state = match state? {
        b"clear" => return Some((id, None)),
        b"idle" => WireProgramState::Idle,
        b"working" => WireProgramState::Working,
        b"blocked" => WireProgramState::Blocked,
        b"done" => WireProgramState::Done,
        b"error" => WireProgramState::Error,
        _ => return None,
    };
    let kind = if state == WireProgramState::Blocked {
        match kind {
            Some(b"permission") => Some(WireProgramBlock::Permission),
            Some(b"question") => Some(WireProgramBlock::Question),
            Some(b"auth") => Some(WireProgramBlock::Auth),
            _ => None,
        }
    } else {
        None
    };
    let progress = if matches!(state, WireProgramState::Working | WireProgramState::Blocked) {
        progress
            .filter(|value| value.iter().all(u8::is_ascii_digit))
            .and_then(|value| std::str::from_utf8(value).ok()?.parse::<u8>().ok())
            .filter(|&value| value <= 100)
    } else {
        None
    };
    let app = app
        .filter(|value| segment(value))
        .and_then(|value| std::str::from_utf8(value).ok())
        .map(str::to_owned);
    Some((
        id.clone(),
        Some(WireProgramStatus {
            id,
            state,
            app,
            kind,
            progress,
            title,
            message,
        }),
    ))
}

fn value_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_.,+/=-".contains(&byte)
}

fn segment(value: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .iter()
            .copied()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte))
}

fn decode_text(value: &[u8], encoded: usize, decoded: usize) -> Option<String> {
    if value.len() > encoded {
        return None;
    }
    let bytes = STANDARD
        .decode(value)
        .or_else(|_| STANDARD_NO_PAD.decode(value))
        .ok()?;
    if bytes.len() > decoded {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_inherits_app_and_clearing_its_parent_preserves_other_records() {
        let mut programs = ProgramStatus::default();
        programs.update(b"state=working:app=cargo:progress=10");
        programs.update(b"state=blocked:id=build/tests:kind=permission");
        programs.update(b"state=done:id=buildkit");
        let child = programs.summary().unwrap();
        assert_eq!(child.id, "build/tests");
        assert_eq!(child.app.as_deref(), Some("cargo"));
        assert_eq!(child.kind, Some(WireProgramBlock::Permission));
        assert_eq!(child.progress, None);

        programs.update(b"state=clear:id=build");
        assert_eq!(programs.summary().unwrap().progress, Some(10));
        programs.foreground_ended();
        assert_eq!(programs.summary().unwrap().id, "buildkit");
        programs.update(b"state=clear");
        assert_eq!(programs.summary(), None);
    }

    #[test]
    fn invalid_updates_do_not_modify_records_and_valid_updates_replace_fields() {
        let mut programs = ProgramStatus::default();
        programs.update(b"state=working:app=cargo:progress=90");
        for report in [
            b"state=clear:id=../not a valid path".as_slice(),
            b"state=clear:id=wrong//path",
            b"state=blocked:msg=AA==",
            b"state=blocked:title=not_base64",
        ] {
            programs.update(report);
            assert_eq!(programs.summary().unwrap().progress, Some(90));
        }
        programs.update(b"state=idle:state=done:invalid:title=RG9uZQ");
        let report = programs.summary().unwrap();
        assert_eq!(report.state, WireProgramState::Done);
        assert_eq!(report.title.as_deref(), Some("Done"));
        assert_eq!(report.app, None);
        assert_eq!(report.progress, None);
    }
}
