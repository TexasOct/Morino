//! Shared AppKit/GPUI command flow. No native setup or daemon startup is needed
//! for registration. `check` opens and releases a real attach-only connection;
//! it does not leave a pretend background connection after this process exits.
use std::{ffi::OsString, process::ExitCode};

use octarium_paths::UserPaths;

use crate::daemon::{
    ProfileConnections, ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore,
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::nsh) enum Command {
    List,
    Add(ProfileId, ProfileDraft),
    Edit(ProfileId, ProfileDraft),
    Remove(ProfileId),
    Check(ProfileId),
}

pub(super) fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut values = arguments.collect::<Vec<_>>().into_iter();
    let verb = values.next().ok_or(
        "daemons requires list, add-local, add-remote, add-url, edit-local, edit-remote, edit-url, remove or check",
    )?;
    let command = if verb == "list" {
        Command::List
    } else {
        let id = ProfileId::parse(text(values.next(), "profile ID")?).map_err(|e| e.to_string())?;
        if verb == "remove" {
            Command::Remove(id)
        } else if verb == "check" {
            Command::Check(id)
        } else {
            let label = text(values.next(), "label")?;
            let configuration = if verb == "add-url" || verb == "edit-url" {
                let url = text(values.next(), "url")?;
                ProfileDraft::from_url(label, &url).map_err(|e| e.to_string())?
            } else {
                let endpoint = if verb == "add-local" || verb == "edit-local" {
                    ProfileEndpoint::Unix {
                        socket: values
                            .next()
                            .ok_or("local registration requires an absolute socket path")?
                            .into(),
                    }
                } else if verb == "add-remote" || verb == "edit-remote" {
                    let host = text(values.next(), "host")?;
                    let port = text(values.next(), "port")?
                        .parse()
                        .map_err(|_| "remote port must be an integer in 1..65535")?;
                    let server_pin = values
                        .next()
                        .map(|value| {
                            value
                                .into_string()
                                .map_err(|_| "server pin must be UTF-8".to_string())
                        })
                        .transpose()?;
                    ProfileEndpoint::Remote {
                        host,
                        port,
                        server_pin,
                    }
                } else {
                    return Err("unknown daemons command; use --help".into());
                };
                ProfileDraft { label, endpoint }
            };
            if verb == "add-local" || verb == "add-remote" || verb == "add-url" {
                Command::Add(id, configuration)
            } else {
                Command::Edit(id, configuration)
            }
        }
    };
    if values.next().is_some() {
        return Err("unexpected extra argument to daemons command".into());
    }
    Ok(command)
}

fn text(value: Option<OsString>, name: &str) -> Result<String, String> {
    value
        .ok_or_else(|| format!("missing {name}"))?
        .into_string()
        .map_err(|_| format!("{name} must be UTF-8"))
}

pub(in crate::nsh) fn run(command: Command) -> ExitCode {
    let result = (|| {
        let store = ProfileStore::new(UserPaths::discover().client().to_path_buf())
            .map_err(|e| e.to_string())?;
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
    use super::*;
    fn command(values: &[&str]) -> Result<Command, String> {
        parse(values.iter().map(OsString::from))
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
            vec!["check", "a", "extra"],
        ] {
            assert!(command(&values).is_err(), "{values:?}");
        }
    }
}
