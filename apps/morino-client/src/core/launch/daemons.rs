//! Shared AppKit/GPUI command flow. No native setup or daemon startup is needed
//! for registration. `check` opens and releases a real attach-only connection;
//! it does not leave a pretend background connection after this process exits.
use std::{path::PathBuf, process::ExitCode};

use clap::{Args, Subcommand};

use crate::daemon::{
    ProfileConnections, ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    List,
    Add(ProfileId, ProfileDraft),
    Edit(ProfileId, ProfileDraft),
    Remove(ProfileId),
    Check(ProfileId),
}

#[derive(Debug, Args)]
#[command(
    about = "Manage daemon registrations (offline; no remote daemon required)",
    after_long_help = "URL profiles (tcp:// or morino://) connect over TCP without auth for now; pinned QUIC profiles remain unavailable until QUIC pairing lands. Local registrations are attach-only. Removal never stops a daemon or deletes its data.",
    disable_help_subcommand = true
)]
pub(crate) struct DaemonsArgs {
    #[command(subcommand)]
    command: DaemonsSubcommand,
}

#[derive(Debug, Subcommand)]
enum DaemonsSubcommand {
    /// List registered daemons and their current status.
    List,
    /// Register a local Unix-socket daemon.
    AddLocal(LocalProfileArgs),
    /// Update a registered local Unix-socket daemon.
    EditLocal(LocalProfileArgs),
    /// Register a daemon by URL (`tcp://HOST:PORT` or `morino://HOST:PORT`).
    AddUrl(UrlProfileArgs),
    /// Update a registered URL daemon.
    EditUrl(UrlProfileArgs),
    /// Register a remote daemon by host, port, and optional SPKI pin.
    AddRemote(RemoteProfileArgs),
    /// Update a registered remote daemon.
    EditRemote(RemoteProfileArgs),
    /// Remove a daemon registration without stopping the daemon or deleting data.
    Remove {
        /// Registration profile ID.
        #[arg(value_name = "ID", value_parser = super::parse_profile_id)]
        id: ProfileId,
    },
    /// Verify daemon identity over an attach-only connection, then disconnect.
    Check {
        /// Registration profile ID.
        #[arg(value_name = "ID", value_parser = super::parse_profile_id)]
        id: ProfileId,
    },
}

#[derive(Debug, Args)]
struct LocalProfileArgs {
    #[arg(value_name = "ID", value_parser = super::parse_profile_id)]
    id: ProfileId,
    #[arg(value_name = "LABEL")]
    label: String,
    #[arg(value_name = "SOCKET")]
    socket: PathBuf,
}

#[derive(Debug, Args)]
struct UrlProfileArgs {
    #[arg(value_name = "ID", value_parser = super::parse_profile_id)]
    id: ProfileId,
    #[arg(value_name = "LABEL")]
    label: String,
    #[arg(value_name = "URL")]
    url: String,
}

#[derive(Debug, Args)]
struct RemoteProfileArgs {
    #[arg(value_name = "ID", value_parser = super::parse_profile_id)]
    id: ProfileId,
    #[arg(value_name = "LABEL")]
    label: String,
    #[arg(value_name = "HOST")]
    host: String,
    #[arg(value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    #[arg(value_name = "SPKI_SHA256")]
    server_pin: Option<String>,
}

impl DaemonsArgs {
    pub(crate) fn into_command(self) -> Result<Command, String> {
        match self.command {
            DaemonsSubcommand::List => Ok(Command::List),
            DaemonsSubcommand::AddLocal(args) => Ok(Command::Add(
                args.id,
                ProfileDraft {
                    label: args.label,
                    endpoint: ProfileEndpoint::Unix {
                        socket: args.socket,
                    },
                },
            )),
            DaemonsSubcommand::EditLocal(args) => Ok(Command::Edit(
                args.id,
                ProfileDraft {
                    label: args.label,
                    endpoint: ProfileEndpoint::Unix {
                        socket: args.socket,
                    },
                },
            )),
            DaemonsSubcommand::AddUrl(args) => Ok(Command::Add(
                args.id,
                ProfileDraft::from_url(args.label, &args.url).map_err(|e| e.to_string())?,
            )),
            DaemonsSubcommand::EditUrl(args) => Ok(Command::Edit(
                args.id,
                ProfileDraft::from_url(args.label, &args.url).map_err(|e| e.to_string())?,
            )),
            DaemonsSubcommand::AddRemote(args) => Ok(Command::Add(
                args.id,
                ProfileDraft {
                    label: args.label,
                    endpoint: ProfileEndpoint::Remote {
                        host: args.host,
                        port: args.port,
                        server_pin: args.server_pin,
                    },
                },
            )),
            DaemonsSubcommand::EditRemote(args) => Ok(Command::Edit(
                args.id,
                ProfileDraft {
                    label: args.label,
                    endpoint: ProfileEndpoint::Remote {
                        host: args.host,
                        port: args.port,
                        server_pin: args.server_pin,
                    },
                },
            )),
            DaemonsSubcommand::Remove { id } => Ok(Command::Remove(id)),
            DaemonsSubcommand::Check { id } => Ok(Command::Check(id)),
        }
    }
}

pub(crate) fn run(command: Command) -> ExitCode {
    let result = (|| {
        let store = crate::daemon::profile_store().map_err(|e| e.to_string())?;
        execute(store, command)
    })();
    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn execute(store: ProfileStore, command: Command) -> Result<String, String> {
    let catalog = store.load().map_err(|e| e.to_string())?;
    match command {
        Command::List => {
            let mut flow = ProfileConnections::new(store);
            let rows = flow.snapshot().map_err(|e| e.to_string())?.into_iter().map(|(record, status)| {
                serde_json::json!({ "profile": record, "status": format!("{status:?}") })
            }).collect::<Vec<_>>();
            serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())
        }
        Command::Check(id) => {
            let mut flow = ProfileConnections::new(store);
            flow.connect(&id).map_err(|e| e.to_string())?;
            let service = flow
                .control(&id)
                .map_err(|e| e.to_string())?
                .daemon_service_id()
                .map_err(|e| e.to_string())?;
            flow.disconnect(&id);
            Ok(format!(
                "Verified {} (backend {}). Check connection released; use --daemon {} to open the desktop client.",
                id.as_str(),
                service.backend.as_str(),
                id.as_str()
            ))
        }
        command => {
            let edit = match command {
                Command::Add(id, configuration) => ProfileEdit::Add { id, configuration },
                Command::Edit(id, configuration) => ProfileEdit::Update { id, configuration },
                Command::Remove(id) => ProfileEdit::Remove { id },
                _ => unreachable!("list and check handled above"),
            };
            let saved = store
                .edit(catalog.revision, edit)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Daemon registrations saved (revision {}). No daemon was started or stopped.",
                saved.revision
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    #[command(no_binary_name = true)]
    struct DaemonsCli {
        #[command(flatten)]
        args: DaemonsArgs,
    }

    fn command(values: &[&str]) -> Result<Command, String> {
        DaemonsCli::try_parse_from(values.iter().map(OsString::from))
            .map_err(|e| e.to_string())?
            .args
            .into_command()
    }

    #[test]
    fn offline_command_flow_and_remote_unavailable_are_honest() {
        let root = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(root.path().join("client")).unwrap();
        let pin = "ab".repeat(32);
        execute(
            store.clone(),
            command(&[
                "add-remote",
                "remote",
                "Remote",
                "example.test",
                "7878",
                &pin,
            ])
            .unwrap(),
        )
        .unwrap();
        let rows = execute(store.clone(), Command::List).unwrap();
        assert!(rows.contains("Unsupported"));
        assert!(!rows.contains("Connected"));
        assert!(
            execute(store.clone(), command(&["check", "remote"]).unwrap())
                .unwrap_err()
                .contains("not available yet")
        );
        execute(
            store.clone(),
            command(&["edit-remote", "remote", "Renamed", "example.test", "7879"]).unwrap(),
        )
        .unwrap();
        assert_eq!(
            store.load().unwrap().profiles[0].configuration.label,
            "Renamed"
        );
        execute(
            store.clone(),
            command(&["add-url", "url-host", "URL Host", "tcp://127.0.0.1:7878"]).unwrap(),
        )
        .unwrap();
        execute(
            store.clone(),
            command(&[
                "edit-url",
                "url-host",
                "URL Host 2",
                "morino://127.0.0.1:7879",
            ])
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            store.load().unwrap().profiles[1].configuration.endpoint,
            ProfileEndpoint::Url {
                url: "morino://127.0.0.1:7879".into(),
            }
        );
        execute(store.clone(), command(&["remove", "remote"]).unwrap()).unwrap();
        execute(store.clone(), command(&["remove", "url-host"]).unwrap()).unwrap();
        assert!(store.load().unwrap().profiles.is_empty());
    }

    #[test]
    fn malformed_commands_do_not_fall_through_to_native_startup() {
        for values in [
            vec![],
            vec!["list", "extra"],
            vec!["add-local", "a"],
            vec!["remove", "../bad"],
            vec!["add-remote", "a", "A", "host", "bad"],
            vec!["add-remote", "a", "A", "host", "0"],
            vec!["check", "a", "extra"],
            vec!["help"],
        ] {
            assert!(command(&values).is_err(), "{values:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn add_local_preserves_non_utf8_socket_path() {
        use std::os::unix::ffi::OsStringExt;
        let raw_socket = OsString::from_vec(b"/tmp/local-\xff.sock".to_vec());
        let parsed = DaemonsCli::try_parse_from([
            OsString::from("add-local"),
            OsString::from("local"),
            OsString::from("Local"),
            raw_socket.clone(),
        ])
        .unwrap()
        .args
        .into_command()
        .unwrap();
        assert_eq!(
            parsed,
            Command::Add(
                ProfileId::parse("local").unwrap(),
                ProfileDraft {
                    label: "Local".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: PathBuf::from(raw_socket),
                    },
                },
            )
        );
    }
}
