//! Bounded /proc inventory; never read process environment or retain full argv.
use std::{fs, io::Read};

use super::{MAX_ARGUMENT_BYTES, MAX_PROCESSES, Process};

pub(super) fn processes(group: i32) -> Option<Vec<Process>> {
    let mut processes = Vec::new();
    // Inventory is bounded even on hosts with many unrelated processes.
    for (index, entry) in fs::read_dir("/proc").ok()?.enumerate() {
        if index >= 32768 {
            return None;
        }
        let entry = entry.ok()?;
        let Ok(pid) = entry.file_name().to_str()?.parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        let Ok(before) = fs::read_to_string(path.join("stat")) else {
            continue;
        };
        let (_, pgid, started) = stat(&before)?;
        if pgid != group {
            continue;
        }
        if processes.len() >= MAX_PROCESSES {
            return None;
        }
        let executable = fs::read_link(path.join("exe")).ok()?.to_str()?.to_owned();
        let arguments = if matches!(super::binary(&executable), "node" | "nodejs" | "bun") {
            let mut bytes = Vec::new();
            fs::File::open(path.join("cmdline"))
                .ok()?
                .take(MAX_ARGUMENT_BYTES as u64)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() >= MAX_ARGUMENT_BYTES {
                return None;
            }
            bytes
                .split(|byte| *byte == 0)
                .take(2)
                .map(|arg| std::str::from_utf8(arg).map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()
                .ok()?
        } else {
            Vec::new()
        };
        let after = fs::read_to_string(path.join("stat")).ok()?;
        let (parent, after_group, after_start) = stat(&after)?;
        if after_group != group || after_start != started {
            return None;
        }
        processes.push(Process {
            pid,
            parent,
            group,
            started: (started, 0),
            executable,
            arguments,
        });
    }
    Some(processes)
}

fn stat(text: &str) -> Option<(u32, i32, u64)> {
    // comm is parenthesized and may contain spaces or closing parentheses.
    let fields = text
        .get(text.rfind(')')? + 2..)?
        .split_whitespace()
        .collect::<Vec<_>>();
    Some((
        fields.get(1)?.parse().ok()?,
        fields.get(2)?.parse().ok()?,
        fields.get(19)?.parse().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn stat_handles_parentheses_and_spaces() {
        let mut fields = vec!["S", "1", "42"];
        fields.resize(20, "0");
        fields[19] = "1234";
        assert_eq!(
            super::stat(&format!("44 (name ) with space) {}", fields.join(" "))),
            Some((1, 42, 1234))
        );
    }
}
