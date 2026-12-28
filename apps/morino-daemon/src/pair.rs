//! Headless remote device pairing CLI (`morino-daemon pair`).
//!
//! Acts as a short-lived authenticated local control client against a running
//! daemon Unix socket without touching the backend store or opening logs.
use std::{
    io::{self, IsTerminal},
    process::ExitCode,
};

use crate::cli::{PairAction, PairCommand, TransportCommand};

mod client;
mod plain;
mod qr;
mod socket;
mod state;
#[cfg(test)]
mod tests;
mod tui;

pub(crate) fn run(action: PairAction) -> ExitCode {
    let resolved = match socket::resolve(action.socket.as_deref()) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("error: {error:#}");
            return ExitCode::FAILURE;
        }
    };
    let mut client = match client::PairClient::connect(&resolved.path) {
        Ok(client) => client,
        Err(error) => return plain::print_client_error(error),
    };
    match action.command {
        PairCommand::Status => {
            plain::run_status(&mut client, &resolved.path, action.json, action.no_color)
        }
        PairCommand::Devices => {
            plain::run_devices(&mut client, &resolved.path, action.json, action.no_color)
        }
        PairCommand::Revoke { device_id, yes } => plain::run_revoke(
            &mut client,
            &resolved.path,
            &device_id,
            yes,
            action.json,
            action.no_color,
        ),
        PairCommand::Transport(sub) => match sub {
            TransportCommand::List => {
                plain::run_transport_list(&mut client, &resolved.path, action.json, action.no_color)
            }
            TransportCommand::Direct { enable, advertise } => plain::run_transport_direct(
                &mut client,
                &resolved.path,
                enable,
                advertise,
                action.json,
                action.no_color,
            ),
            TransportCommand::Add {
                provider,
                url,
                public_url,
                secret_stdin,
                relay_only,
                hostname,
                tailnet,
                label,
            } => plain::run_transport_add(
                &mut client,
                &resolved.path,
                &provider,
                url,
                public_url,
                secret_stdin,
                relay_only,
                hostname,
                tailnet,
                label,
                action.json,
                action.no_color,
            ),
            TransportCommand::Update {
                endpoint_id,
                enable,
                label,
                priority,
                allow_p2p,
            } => plain::run_transport_update(
                &mut client,
                &resolved.path,
                endpoint_id,
                enable,
                label,
                priority,
                allow_p2p,
                action.json,
                action.no_color,
            ),
            TransportCommand::Remove { endpoint_id } => plain::run_transport_remove(
                &mut client,
                &resolved.path,
                endpoint_id,
                action.json,
                action.no_color,
            ),
        },
        PairCommand::Interactive {
            plain: force_plain,
            show_qr,
        } => {
            let socket_display = socket::display_path(&resolved.path);
            let dumb_term = std::env::var("TERM").is_ok_and(|term| term == "dumb");
            let use_plain = force_plain
                || !io::stdin().is_terminal()
                || !io::stdout().is_terminal()
                || dumb_term;
            if use_plain {
                plain::run_plain_pair(client, &socket_display, show_qr, action.no_color)
            } else {
                tui::run(client, socket_display, show_qr, action.no_color)
            }
        }
    }
}
