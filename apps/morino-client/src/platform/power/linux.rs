//! Linux native Netlink (`NETLINK_ROUTE`) network-change and system D-Bus
//! (`org.freedesktop.login1.Manager.PrepareForSleep`) sleep/wake monitor.
//!
//! Runs on one dedicated thread parked inside `libc::poll` (zero polling timers).
//! If the system D-Bus socket is unavailable (containers / minimal Linux), it
//! degrades gracefully while `SyncClock` sleep-gap detection stays active.

use std::{
    io::{Read, Write},
    os::unix::{io::AsRawFd, net::UnixStream},
    sync::Arc,
    thread::{self, JoinHandle},
};

use morino_ui_core::runtime::activity::{NetworkKind, PlatformSignal};

use super::codec::{
    NetworkSignalState, classify_linux_sysfs_interfaces, decode_linux_netlink_msg_type,
    parse_dbus_prepare_for_sleep_frame,
};

const RTMGRP_LINK: u32 = 1;
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
const RTMGRP_IPV4_ROUTE: u32 = 0x40;
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
const RTMGRP_IPV6_ROUTE: u32 = 0x400;

pub(super) struct Guard {
    stop_write: Option<libc::c_int>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(fd) = self.stop_write.take() {
            let byte = [1u8; 1];
            unsafe {
                let _ = libc::write(fd, byte.as_ptr().cast(), 1);
                let _ = libc::close(fd);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn install(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Guard {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Guard {
            stop_write: None,
            worker: None,
        };
    }
    let stop_read = fds[0];
    let stop_write = fds[1];
    let worker = thread::Builder::new()
        .name("morino-linux-signals".into())
        .spawn(move || {
            run_monitor(stop_read, emit);
            unsafe {
                let _ = libc::close(stop_read);
            }
        })
        .ok();
    if worker.is_none() {
        unsafe {
            let _ = libc::close(stop_read);
            let _ = libc::close(stop_write);
        }
        return Guard {
            stop_write: None,
            worker: None,
        };
    }
    Guard {
        stop_write: Some(stop_write),
        worker,
    }
}

fn open_netlink_route() -> Option<libc::c_int> {
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        return None;
    }
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups =
        RTMGRP_LINK | RTMGRP_IPV4_IFADDR | RTMGRP_IPV6_IFADDR | RTMGRP_IPV4_ROUTE | RTMGRP_IPV6_ROUTE;
    let bound = unsafe {
        libc::bind(
            fd,
            (&addr as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound != 0 {
        unsafe {
            let _ = libc::close(fd);
        }
        return None;
    }
    Some(fd)
}

fn read_sysfs_network_kind() -> NetworkKind {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else {
        return NetworkKind::Unknown;
    };
    let mut collected = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let up = std::fs::read_to_string(path.join("operstate"))
            .map(|state| matches!(state.trim(), "up" | "unknown"))
            .unwrap_or(false);
        let is_wireless = path.join("wireless").exists();
        collected.push((name, up, is_wireless));
    }
    let refs: Vec<(&str, bool, bool)> = collected
        .iter()
        .map(|(n, u, w)| (n.as_str(), *u, *w))
        .collect();
    classify_linux_sysfs_interfaces(&refs)
}

fn open_logind_dbus() -> Option<UnixStream> {
    let mut stream = UnixStream::connect("/run/dbus/system_bus_socket").ok()?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_millis(500)))
        .ok()?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_millis(500)))
        .ok()?;
    let uid = unsafe { libc::getuid() };
    let uid_hex: String = uid
        .to_string()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    stream
        .write_all(format!("\0AUTH EXTERNAL {uid_hex}\r\n").as_bytes())
        .ok()?;
    let mut line = [0u8; 256];
    let n = stream.read(&mut line).ok()?;
    if !line[..n].starts_with(b"OK ") {
        return None;
    }
    stream.write_all(b"BEGIN\r\n").ok()?;
    // Send org.freedesktop.DBus.Hello (serial 1) and AddMatch (serial 2).
    let hello = dbus_method_call(
        1,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        None,
    );
    let match_rule = "type='signal',interface='org.freedesktop.login1.Manager',member='PrepareForSleep'";
    let add_match = dbus_method_call(
        2,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "AddMatch",
        Some(match_rule),
    );
    stream.write_all(&hello).ok()?;
    stream.write_all(&add_match).ok()?;
    stream.set_nonblocking(true).ok()?;
    Some(stream)
}

fn align8(buf: &mut Vec<u8>) {
    while buf.len() % 8 != 0 {
        buf.push(0);
    }
}

fn align4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn push_dbus_field_str(fields: &mut Vec<u8>, code: u8, sig: u8, value: &str) {
    align8(fields);
    fields.push(code);
    fields.push(1);
    fields.push(sig);
    fields.push(0);
    fields.extend_from_slice(&(value.len() as u32).to_le_bytes());
    fields.extend_from_slice(value.as_bytes());
    fields.push(0);
}

fn push_dbus_field_sig(fields: &mut Vec<u8>, code: u8, sig: &str) {
    align8(fields);
    fields.push(code);
    fields.push(1);
    fields.push(b'g');
    fields.push(0);
    fields.push(sig.len() as u8);
    fields.extend_from_slice(sig.as_bytes());
    fields.push(0);
}

fn dbus_method_call(
    serial: u32,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    str_arg: Option<&str>,
) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(arg) = str_arg {
        body.extend_from_slice(&(arg.len() as u32).to_le_bytes());
        body.extend_from_slice(arg.as_bytes());
        body.push(0);
    }
    let mut fields = Vec::new();
    push_dbus_field_str(&mut fields, 1, b'o', path);
    push_dbus_field_str(&mut fields, 2, b's', iface);
    push_dbus_field_str(&mut fields, 3, b's', member);
    push_dbus_field_str(&mut fields, 6, b's', dest);
    if str_arg.is_some() {
        push_dbus_field_sig(&mut fields, 8, "s");
    }
    let mut frame = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    frame.push(b'l'); // little-endian
    frame.push(1); // METHOD_CALL
    frame.push(0); // flags
    frame.push(1); // protocol version
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&serial.to_le_bytes());
    frame.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    frame.extend_from_slice(&fields);
    align4(&mut frame);
    align8(&mut frame);
    frame.extend_from_slice(&body);
    frame
}

fn run_monitor(stop_read: libc::c_int, emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) {
    let netlink_fd = open_netlink_route();
    let mut dbus = open_logind_dbus();
    if netlink_fd.is_none() && dbus.is_none() {
        return;
    }
    let mut network = NetworkSignalState::default();
    let mut dbus_buf = Vec::<u8>::new();
    let mut scratch = [0u8; 4096];

    loop {
        let mut pollfds = Vec::with_capacity(3);
        pollfds.push(libc::pollfd {
            fd: stop_read,
            events: libc::POLLIN,
            revents: 0,
        });
        let nl_idx = netlink_fd.map(|fd| {
            pollfds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            pollfds.len() - 1
        });
        let dbus_idx = dbus.as_ref().map(|stream| {
            pollfds.push(libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            pollfds.len() - 1
        });
        let ready = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, -1) };
        if ready < 0 {
            continue;
        }
        if pollfds[0].revents != 0 {
            break;
        }
        if let (Some(idx), Some(fd)) = (nl_idx, netlink_fd)
            && pollfds[idx].revents & libc::POLLIN != 0
        {
            let mut changed = false;
            loop {
                let n = unsafe {
                    libc::recv(
                        fd,
                        scratch.as_mut_ptr().cast(),
                        scratch.len(),
                        libc::MSG_DONTWAIT,
                    )
                };
                if n <= 0 {
                    break;
                }
                let mut offset = 0usize;
                let received = n as usize;
                while offset + 16 <= received {
                    let nlmsg_len = u32::from_ne_bytes(
                        scratch[offset..offset + 4].try_into().unwrap(),
                    ) as usize;
                    let nlmsg_type = u16::from_ne_bytes(
                        scratch[offset + 4..offset + 6].try_into().unwrap(),
                    );
                    if decode_linux_netlink_msg_type(nlmsg_type) {
                        changed = true;
                    }
                    if nlmsg_len < 16 {
                        break;
                    }
                    offset += (nlmsg_len + 3) & !3;
                }
            }
            if changed
                && let Some(signal) = network.observe(read_sysfs_network_kind())
            {
                emit(signal);
            }
        }
        if let Some(idx) = dbus_idx
            && pollfds[idx].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
        {
            let mut close_dbus = false;
            if let Some(stream) = dbus.as_mut() {
                loop {
                    match stream.read(&mut scratch) {
                        Ok(0) => {
                            close_dbus = true;
                            break;
                        }
                        Ok(n) => {
                            if dbus_buf.len() + n > 64 * 1024 {
                                dbus_buf.clear();
                                close_dbus = true;
                                break;
                            }
                            dbus_buf.extend_from_slice(&scratch[..n]);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            close_dbus = true;
                            break;
                        }
                    }
                }
            }
            while let Some((consumed, maybe_signal)) = parse_dbus_prepare_for_sleep_frame(&dbus_buf)
            {
                dbus_buf.drain(..consumed);
                if let Some(signal) = maybe_signal {
                    emit(signal);
                }
            }
            if close_dbus {
                dbus = None;
                if netlink_fd.is_none() {
                    break;
                }
            }
        }
    }
    if let Some(fd) = netlink_fd {
        unsafe {
            let _ = libc::close(fd);
        }
    }
}
