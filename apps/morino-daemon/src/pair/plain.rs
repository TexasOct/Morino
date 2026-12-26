//! Non-TUI line-oriented pairing flow and one-shot `status`/`devices`/`revoke` commands.
use std::{
    collections::BTreeSet,
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
    process::ExitCode,
    thread,
    time::Duration,
};

use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::{WireBackendId, WireServiceId},
    pairing::{
        WirePairedDevice, WirePairingTransportSet, WireRelayProviderConfig, WireRelayProviderKind,
        WireRelayStatus, WireTransportMode, WireTransportSnapshot,
    },
};
use serde::Serialize;

use super::{
    client::{ClientError, PairClient, RelaySummary},
    qr::render_qr,
    state::{
        format_code, format_endpoints, format_pin, format_relative_age, format_remaining,
        format_short_fingerprint,
    },
};

const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Serialize)]
struct JsonStatus<'a> {
    socket: String,
    active: &'a Option<morino_wire::pairing::WirePairingSession>,
    pending: &'a Option<morino_wire::pairing::WirePendingPair>,
    devices: &'a [WirePairedDevice],
    transport: &'a Option<WireTransportSnapshot>,
}

#[derive(Serialize)]
struct JsonTransport<'a> {
    socket: String,
    transport: &'a WireTransportSnapshot,
}

#[derive(Serialize)]
struct JsonDevices<'a> {
    socket: String,
    devices: &'a [WirePairedDevice],
}

#[derive(Serialize)]
struct JsonRevoke {
    socket: String,
    device_id: String,
    revoked: bool,
}

pub(crate) fn run_status(
    client: &mut PairClient,
    socket: &Path,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let status = match client.status() {
        Ok(status) => status,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonStatus {
            socket: socket.display().to_string(),
            active: &status.active,
            pending: &status.pending,
            devices: &status.devices,
            transport: &status.transport,
        });
    }
    let use_color = should_color(no_color);
    println!("{}", format_header(client.host_name(), use_color));
    if let Some(transport) = &status.transport {
        print_transport_summary(transport, use_color);
    }
    if let Some(active) = &status.active {
        println!(
            "  Pairing active · code {} · {} left",
            format_code(&active.code),
            format_remaining(active.expires_in_secs)
        );
        if let Some(pending) = &status.pending {
            println!(
                "  Pending request: {} ({})",
                pending.device_name, pending.request_id
            );
        }
    } else {
        println!("  Pairing inactive");
    }
    println!();
    print_device_rows(&status.devices, use_color);
    ExitCode::SUCCESS
}

pub(crate) fn run_devices(
    client: &mut PairClient,
    socket: &Path,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let status = match client.status() {
        Ok(status) => status,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonDevices {
            socket: socket.display().to_string(),
            devices: &status.devices,
        });
    }
    print_device_rows(&status.devices, should_color(no_color));
    ExitCode::SUCCESS
}

pub(crate) fn run_revoke(
    client: &mut PairClient,
    socket: &Path,
    device_id: &str,
    yes: bool,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let status = match client.status() {
        Ok(status) => status,
        Err(error) => return print_client_error(error),
    };
    let Some(device) = status
        .devices
        .iter()
        .find(|entry| entry.device_id == device_id)
        .cloned()
    else {
        if json {
            let _ = print_json(&JsonRevoke {
                socket: socket.display().to_string(),
                device_id: device_id.to_owned(),
                revoked: false,
            });
        } else {
            eprintln!("error: device not found: {device_id}");
        }
        return ExitCode::FAILURE;
    };

    if !yes && !json {
        if !io::stdin().is_terminal() {
            eprintln!(
                "error: refusing to prompt without a TTY; pass --yes to revoke {}",
                device.device_id
            );
            return ExitCode::FAILURE;
        }
        print!(
            "Revoke \"{}\" ({}) and disconnect active sessions? [y/N]: ",
            device.device_name, device.device_id
        );
        let _ = io::stdout().flush();
        if !read_yes() {
            println!("Canceled.");
            return ExitCode::from(3);
        }
    }

    let result = match client.revoke(device.device_id.clone()) {
        Ok(result) => result,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonRevoke {
            socket: socket.display().to_string(),
            device_id: device.device_id,
            revoked: result.revoked,
        });
    }
    let use_color = should_color(no_color);
    let check = if use_color {
        "\x1b[32m✓\x1b[0m"
    } else {
        "✓"
    };
    println!(
        "{check} Revoked {} ({})",
        device.device_name, device.device_id
    );
    ExitCode::SUCCESS
}

pub(crate) fn run_transport_show(
    client: &mut PairClient,
    socket: &Path,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let snapshot = match client.transport_get() {
        Ok(snapshot) => snapshot,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonTransport {
            socket: socket.display().to_string(),
            transport: &snapshot,
        });
    }
    let use_color = should_color(no_color);
    println!("{}", format_header(client.host_name(), use_color));
    print_transport_summary(&snapshot, use_color);
    ExitCode::SUCCESS
}

pub(crate) fn run_transport_direct(
    client: &mut PairClient,
    socket: &Path,
    advertise: Vec<String>,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let req = WirePairingTransportSet {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: String::new(),
            },
            epoch: 0,
        },
        mode: WireTransportMode::Direct,
        advertise_hosts: (!advertise.is_empty()).then_some(advertise),
        relay: None,
    };
    let result = match client.transport_set(req) {
        Ok(result) => result,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonTransport {
            socket: socket.display().to_string(),
            transport: &result.transport,
        });
    }
    let use_color = should_color(no_color);
    let check = if use_color {
        "\x1b[32m✓\x1b[0m"
    } else {
        "✓"
    };
    println!("{check} Switched host transport to Direct");
    print_transport_summary(&result.transport, use_color);
    ExitCode::SUCCESS
}

pub(crate) fn run_transport_relay(
    client: &mut PairClient,
    socket: &Path,
    provider: &str,
    url: Option<String>,
    secret_stdin: bool,
    json: bool,
    no_color: bool,
) -> ExitCode {
    let relay_cfg = match provider {
        "tailscale" => WireRelayProviderConfig::Tailscale {
            hostname: String::new(),
            auth_key: None,
        },
        _ => {
            let current = match client.transport_get() {
                Ok(snapshot) => snapshot,
                Err(error) => return print_client_error(error),
            };
            let resolved_url = url
                .map(|raw| raw.trim().to_owned())
                .filter(|raw| !raw.is_empty())
                .or_else(|| current.relay.url.clone());
            let Some(final_url) = resolved_url else {
                eprintln!("error: --url <URL> is required when configuring a relay server");
                return ExitCode::FAILURE;
            };
            let secret = if secret_stdin {
                let mut line = String::new();
                if let Err(error) = io::stdin().lock().read_line(&mut line) {
                    eprintln!("error: reading relay secret from stdin: {error}");
                    return ExitCode::FAILURE;
                }
                let trimmed = line.trim().to_owned();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            } else if current.relay.secret_configured && !io::stdin().is_terminal() {
                None
            } else if io::stdin().is_terminal() {
                let prompt = if current.relay.secret_configured {
                    "Relay secret (hidden, leave blank to keep saved): "
                } else {
                    "Relay secret (hidden): "
                };
                match read_secret_hidden(prompt) {
                    Ok(value) if value.is_empty() => None,
                    Ok(value) => Some(value),
                    Err(error) => {
                        eprintln!("error: could not read relay secret: {error}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                eprintln!(
                    "error: relay secret required; pass --secret-stdin or run in an interactive terminal"
                );
                return ExitCode::FAILURE;
            };
            WireRelayProviderConfig::CloudflareWorker {
                url: final_url,
                secret,
            }
        }
    };
    let req = WirePairingTransportSet {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: String::new(),
            },
            epoch: 0,
        },
        mode: WireTransportMode::Relay,
        advertise_hosts: None,
        relay: Some(relay_cfg),
    };
    let result = match client.transport_set(req) {
        Ok(result) => result,
        Err(error) => return print_client_error(error),
    };
    if json {
        return print_json(&JsonTransport {
            socket: socket.display().to_string(),
            transport: &result.transport,
        });
    }
    let use_color = should_color(no_color);
    let check = if use_color {
        "\x1b[32m✓\x1b[0m"
    } else {
        "✓"
    };
    println!("{check} Switched host transport to Relay");
    print_transport_summary(&result.transport, use_color);
    ExitCode::SUCCESS
}

fn print_transport_summary(transport: &WireTransportSnapshot, use_color: bool) {
    match transport.mode {
        WireTransportMode::Direct => {
            println!("  Mode        Direct");
            let port_label = transport
                .direct
                .listening_port
                .map(|port| format!(":{port}"))
                .unwrap_or_else(|| "idle".to_owned());
            println!("  Listen      {port_label}");
            if !transport.direct.advertise_hosts.is_empty() {
                println!(
                    "  Advertise   {}",
                    transport.direct.advertise_hosts.join(", ")
                );
            }
            if transport.direct.managed_by_env {
                println!("  Managed     env (MORINO_PAIR_ADVERTISE_HOSTS)");
            }
        }
        WireTransportMode::Relay => {
            let mode_label = match transport.relay.provider {
                Some(WireRelayProviderKind::CloudflareWorker) => "Relay · Morino Relay",
                Some(WireRelayProviderKind::Tailscale) => "Relay · Tailscale",
                None => "Relay (unconfigured)",
            };
            println!("  Mode        {mode_label}");
            if let Some(url) = &transport.relay.url {
                println!("  URL         {url}");
            }
            let status_text = match &transport.relay.status {
                WireRelayStatus::Disabled => "Disabled".to_owned(),
                WireRelayStatus::Connecting => "Connecting…".to_owned(),
                WireRelayStatus::NeedsAuth { auth_url } => format!("Needs auth ({auth_url})"),
                WireRelayStatus::Connected { endpoint_summary } => {
                    if use_color {
                        format!("\x1b[32m●\x1b[0m Connected ({endpoint_summary})")
                    } else {
                        format!("Connected ({endpoint_summary})")
                    }
                }
                WireRelayStatus::Reconnecting {
                    attempt,
                    last_error,
                } => match last_error {
                    Some(err) => format!("Reconnecting #{attempt} ({err})"),
                    None => format!("Reconnecting #{attempt}"),
                },
                WireRelayStatus::Error { message } => format!("Error: {message}"),
            };
            println!("  Status      {status_text}");
            println!("  Inbound     none (0 open ports)");
            if transport.relay.managed_by_env {
                println!("  Managed     env (MORINO_RELAY_URL / MORINO_RELAY_SECRET)");
            }
        }
    }
}

fn read_secret_hidden(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let _echo_guard = EchoOffGuard::enter()?;
    let mut line = String::new();
    let read_res = io::stdin().lock().read_line(&mut line);
    drop(_echo_guard);
    println!();
    read_res?;
    Ok(line.trim().to_owned())
}

struct EchoOffGuard {
    orig: libc::termios,
    active: bool,
}

impl EchoOffGuard {
    fn enter() -> io::Result<Self> {
        let fd = libc::STDIN_FILENO;
        // SAFETY: initializing termios via tcgetattr on valid stdin fd.
        let mut orig = unsafe {
            let mut term = std::mem::MaybeUninit::<libc::termios>::zeroed();
            if libc::tcgetattr(fd, term.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            term.assume_init()
        };
        let mut next = orig;
        next.c_lflag &= !libc::ECHO;
        // SAFETY: updating stdin termios to suppress echo during secret input.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &next) } != 0 {
            return Err(io::Error::last_os_error());
        }
        orig.c_lflag |= libc::ECHO;
        Ok(Self { orig, active: true })
    }
}

impl Drop for EchoOffGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: restoring original termios settings on stdin.
            let _ = unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.orig) };
            self.active = false;
        }
    }
}

pub(crate) fn run_plain_pair(
    mut client: PairClient,
    socket_display: &str,
    show_qr: bool,
    no_color: bool,
) -> ExitCode {
    let use_color = should_color(no_color);
    let session = match client.begin() {
        Ok(session) => session,
        Err(error) => return print_client_error(error),
    };
    let relay = RelaySummary::from_pair_uri(&session.pair_uri);
    println!("{}", format_header(client.host_name(), use_color));
    println!("  Socket      {socket_display}");
    println!();

    if show_qr {
        match render_qr(&session.pair_uri) {
            Ok(graphic) => {
                for line in graphic.to_ansi_lines(!use_color) {
                    println!("  {line}");
                }
                println!();
            }
            Err(error) => {
                eprintln!("warning: {error}");
            }
        }
    }

    println!("  Code        {}", format_code(&session.code));
    if let Some(summary) = relay {
        let mode_label = match summary {
            RelaySummary::CloudflareWorker { .. } => "Relay",
            RelaySummary::Tailscale { .. } => "Relay · Tailscale",
        };
        println!("  Mode        {mode_label}");
        println!("  Relay       {}", summary.plain_label());
        println!("  Inbound     none (0 open ports)");
    } else {
        println!("  Mode        Direct");
        println!(
            "  Listen      {}",
            format_endpoints(&session.endpoints, session.port)
        );
        println!(
            "  Discovery   UDP :{}",
            morino_wire::pairing::PAIRING_DISCOVERY_PORT
        );
    }
    println!("  SPKI Pin    {}", format_pin(&session.pin));
    println!(
        "  Expires in  {}",
        format_remaining(session.expires_in_secs)
    );
    println!();
    println!("Pairing link (copy this entire line):");
    println!("{}", session.pair_uri);
    println!();

    let is_tty = io::stdout().is_terminal();
    let mut printed_wait = false;
    loop {
        let status = match client.status() {
            Ok(status) => status,
            Err(error) => {
                let _ = client.cancel();
                client.shutdown();
                return print_client_error(error);
            }
        };
        let Some(active) = status.active else {
            if is_tty {
                println!();
            }
            println!("Pairing session expired or was locked out.");
            client.shutdown();
            return ExitCode::from(3);
        };
        if let Some(pending) = status.pending {
            if is_tty {
                println!();
            }
            println!("Incoming pairing request:");
            println!("  Device      {}", pending.device_name);
            println!("  Code        {}", format_code(&pending.verification_code));
            println!("  Request ID  {}", pending.request_id);
            if !io::stdin().is_terminal() {
                eprintln!("error: cannot approve pairing request without an interactive stdin");
                let _ = client.cancel();
                client.shutdown();
                return ExitCode::from(3);
            }
            print!("Approve \"{}\"? [y/N]: ", pending.device_name);
            let _ = io::stdout().flush();
            let approve = read_yes();
            let existing_ids: BTreeSet<String> = status
                .devices
                .iter()
                .map(|device| device.device_id.clone())
                .collect();
            if let Err(error) = client.decide(pending.request_id, approve) {
                let _ = client.cancel();
                client.shutdown();
                return print_client_error(error);
            }
            if approve {
                let device_id = client.status().ok().and_then(|after| {
                    after
                        .devices
                        .into_iter()
                        .rev()
                        .find(|device| !existing_ids.contains(&device.device_id))
                        .map(|device| device.device_id)
                });
                let id_part = device_id
                    .as_deref()
                    .map(|id| format!(" ({id})"))
                    .unwrap_or_default();
                let check = if use_color {
                    "\x1b[32m✓\x1b[0m"
                } else {
                    "✓"
                };
                println!("{check} Paired {}{id_part}", pending.device_name);
                client.shutdown();
                return ExitCode::SUCCESS;
            }
            println!("Declined {}. Continuing to wait…", pending.device_name);
            printed_wait = false;
            continue;
        }
        if is_tty {
            print!(
                "\rWaiting for device… ({} remaining, Ctrl-C to cancel)   ",
                format_remaining(active.expires_in_secs)
            );
            let _ = io::stdout().flush();
        } else if !printed_wait {
            println!("Waiting for device… (Ctrl-C to cancel)");
            let _ = io::stdout().flush();
            printed_wait = true;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

pub(crate) fn print_client_error(error: ClientError) -> ExitCode {
    eprintln!("error: {error}");
    match error {
        ClientError::Unsupported(_) | ClientError::Busy(_) => ExitCode::from(4),
        _ => ExitCode::FAILURE,
    }
}

fn print_device_rows(devices: &[WirePairedDevice], use_color: bool) {
    if devices.is_empty() {
        println!("  No paired devices.");
        return;
    }
    for device in devices {
        let (dot, state) = if device.connected {
            if use_color {
                ("\x1b[32m●\x1b[0m", "online ")
            } else {
                ("●", "online ")
            }
        } else if use_color {
            ("\x1b[90m○\x1b[0m", "offline")
        } else {
            ("○", "offline")
        };
        println!(
            "  {dot}  {:<22}  {state}  {:<20}  {:<12}  {}",
            device.device_name,
            device.device_id,
            format_relative_age(device.paired_at_unix),
            format_short_fingerprint(&device.fingerprint),
        );
    }
}

fn print_json<T: Serialize>(value: &T) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: could not encode JSON output: {error}");
            ExitCode::FAILURE
        }
    }
}

fn format_header(host_name: &str, use_color: bool) -> String {
    if use_color {
        format!("\x1b[36;1m◆\x1b[0m \x1b[1mMorino\x1b[0m · {host_name}")
    } else {
        format!("◆ Morino · {host_name}")
    }
}

fn should_color(no_color: bool) -> bool {
    !no_color
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && io::stdout().is_terminal()
}

fn read_yes() -> bool {
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}
