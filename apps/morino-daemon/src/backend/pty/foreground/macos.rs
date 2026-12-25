//! libproc group inventory and bounded argv entry lookup. Never read environment.
use std::{ffi::CStr, mem};

use super::{MAX_ARGUMENT_BYTES, MAX_PROCESSES, Process};

pub(super) fn processes(group: i32) -> Option<Vec<Process>> {
    // PROC_PGRP_ONLY is in the macOS SDK's sys/proc_info.h, not libc.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0i32; MAX_PROCESSES + 1];
    // SAFETY: pids is writable for exactly the supplied byte count.
    let count = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group as u32,
            pids.as_mut_ptr().cast(),
            mem::size_of_val(&pids) as i32,
        )
    };
    if count <= 0 || count as usize >= mem::size_of_val(&pids) {
        return None;
    }
    let count = count as usize / mem::size_of::<i32>();
    let mut processes = Vec::new();
    for &pid in &pids[..count] {
        if pid <= 0 {
            continue;
        }
        let info = info(pid)?;
        if info.pbi_pgid != group as u32 {
            return None;
        }
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: path is writable for exactly path.len() bytes.
        let length =
            unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if length <= 0 {
            return None;
        }
        let executable = CStr::from_bytes_until_nul(&path)
            .ok()?
            .to_str()
            .ok()?
            .to_owned();
        let arguments = if matches!(super::binary(&executable), "node" | "nodejs" | "bun") {
            arguments(pid)?
        } else {
            Vec::new()
        };
        // Check start identity again after path/argv reads, so PID recycling
        // cannot splice facts from two processes into a recognized identity.
        let after = info_for_same_process(pid, &info)?;
        if after.pbi_pgid != group as u32 {
            return None;
        }
        processes.push(Process {
            pid: pid as u32,
            parent: info.pbi_ppid,
            group,
            started: (info.pbi_start_tvsec, info.pbi_start_tvusec),
            executable,
            arguments,
        });
    }
    Some(processes)
}

fn info(pid: i32) -> Option<libc::proc_bsdinfo> {
    // SAFETY: proc_bsdinfo is a C POD record, all-zero is a valid initial value.
    let mut info: libc::proc_bsdinfo = unsafe { mem::zeroed() };
    // SAFETY: output points to one writable full proc_bsdinfo record.
    let count = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            mem::size_of_val(&info) as i32,
        )
    };
    (count == mem::size_of_val(&info) as i32 && info.pbi_pid == pid as u32).then_some(info)
}

fn info_for_same_process(pid: i32, before: &libc::proc_bsdinfo) -> Option<libc::proc_bsdinfo> {
    let after = info(pid)?;
    (after.pbi_start_tvsec == before.pbi_start_tvsec
        && after.pbi_start_tvusec == before.pbi_start_tvusec)
        .then_some(after)
}

fn arguments(pid: i32) -> Option<Vec<String>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut bytes = vec![0u8; MAX_ARGUMENT_BYTES];
    let mut length = bytes.len();
    // SAFETY: mib and bytes have the lengths supplied, no new values are written.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            bytes.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || length > bytes.len() {
        return None;
    }
    bytes.truncate(length);
    parse_arguments(&bytes)
}

fn parse_arguments(bytes: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?);
    if argc <= 0 {
        return None;
    }
    let mut rest = &bytes[4..];
    // Executable path, then padding, then exactly argc argv strings. Stop after
    // argv[1]; anything after argv[argc-1] is environment and must not be parsed.
    rest = rest.get(rest.iter().position(|byte| *byte == 0)? + 1..)?;
    while rest.first() == Some(&0) {
        rest = &rest[1..];
    }
    let mut args = Vec::new();
    for _ in 0..argc.min(2) {
        let end = rest.iter().position(|byte| *byte == 0)?;
        args.push(std::str::from_utf8(&rest[..end]).ok()?.to_owned());
        rest = &rest[end + 1..];
    }
    Some(args)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_only_entry_arguments_not_prompt_or_environment() {
        let mut bytes = 3i32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(b"/bin/node\0\0node\0/pkg/entry.js\0secret prompt\0SECRET=value\0");
        assert_eq!(
            super::parse_arguments(&bytes).unwrap(),
            ["node", "/pkg/entry.js"]
        );
        assert!(super::parse_arguments(&[0; 3]).is_none());
    }
}
