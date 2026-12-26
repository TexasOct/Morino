use std::{ffi::OsString, path::PathBuf};

use clap::{ArgAction, Parser, Subcommand, error::ErrorKind};

use crate::{daemon::ProfileId, management::LocalProfile};

pub(crate) mod daemons;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Launch {
    Help(String),
    Normal { socket: Option<PathBuf> },
    Registered(ProfileId),
    Daemons(daemons::Command),
}

#[derive(Debug, Parser)]
#[command(
    name = "morino",
    about = "Start the Morino NSH client.",
    long_about = "Start the Morino NSH client. Default startup manages the local daemon through its adjacent daemon and supervisor companions. An explicit --socket is attach-only; failed business operations are never replayed.",
    version,
    args_conflicts_with_subcommands = true,
    disable_help_subcommand = true
)]
struct Cli {
    /// Attach directly to an existing daemon Unix socket without starting local services.
    #[arg(
        long,
        value_name = "PATH",
        allow_hyphen_values = true,
        conflicts_with = "daemon"
    )]
    socket: Option<PathBuf>,

    /// Open a previously verified daemon registration by profile ID.
    #[arg(
        long,
        value_name = "ID",
        value_parser = parse_profile_id,
        allow_hyphen_values = true,
        conflicts_with = "socket"
    )]
    daemon: Option<ProfileId>,

    #[command(subcommand)]
    command: Option<ClientCommand>,
}

#[derive(Debug, Subcommand)]
enum ClientCommand {
    /// Manage offline daemon registrations.
    Daemons(daemons::DaemonsArgs),
}

#[derive(Debug, Parser)]
#[command(
    no_binary_name = true,
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    ignore_errors = true
)]
struct TsxCli {
    #[arg(long, value_name = "PATH", action = ArgAction::Append, allow_hyphen_values = true)]
    socket: Vec<PathBuf>,

    #[arg(long, value_name = "ID", action = ArgAction::Append, allow_hyphen_values = true)]
    daemon: Vec<String>,
}

pub(crate) fn parse_profile_id(raw: &str) -> Result<ProfileId, String> {
    ProfileId::parse(raw.to_owned()).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) fn help() -> String {
    use clap::CommandFactory;
    Cli::command().render_long_help().to_string()
}

pub(crate) fn registered_profile(id: &ProfileId) -> Result<LocalProfile, String> {
    crate::daemon::profile_store()
        .and_then(|store| store.local_profile(id))
        .map_err(|e| e.to_string())
}

fn is_psn_arg(argument: &OsString) -> bool {
    argument
        .to_str()
        .is_some_and(|text| text.starts_with("-psn_"))
}

fn is_macos_defaults_value_flag(argument: &OsString) -> bool {
    matches!(
        argument.to_str(),
        Some(
            "-ApplePersistenceIgnoreState"
                | "-NSShowAppCentricOpenPanelInsteadOfUntitledFile"
                | "-AppleWindowTabbingMode"
        )
    )
}

fn strip_platform_args(arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut filtered = Vec::new();
    let mut iter = arguments.into_iter();
    let mut passthrough = false;
    while let Some(argument) = iter.next() {
        if passthrough {
            filtered.push(argument);
            continue;
        }
        if argument == "--" || argument == "daemons" {
            filtered.push(argument);
            passthrough = true;
            continue;
        }
        if is_psn_arg(&argument) || argument == "--fps" {
            continue;
        }
        if is_macos_defaults_value_flag(&argument) {
            let _ = iter.next();
            continue;
        }
        if argument == "--socket" || argument == "--daemon" {
            filtered.push(argument);
            if let Some(value) = iter.next() {
                filtered.push(value);
            }
            continue;
        }
        filtered.push(argument);
    }
    filtered
}

// Parsing only returns a launch plan: no profile, environment policy or native setup.
pub(crate) fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let argv = std::iter::once(OsString::from("morino")).chain(strip_platform_args(arguments));
    match Cli::try_parse_from(argv) {
        Ok(cli) => {
            if let Some(ClientCommand::Daemons(args)) = cli.command {
                return args.into_command().map(Launch::Daemons);
            }
            if let Some(id) = cli.daemon {
                return Ok(Launch::Registered(id));
            }
            Ok(Launch::Normal { socket: cli.socket })
        }
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            Ok(Launch::Help(error.to_string()))
        }
        Err(error) => Err(error.to_string()),
    }
}

fn extract_tsx_args(arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut extracted = Vec::new();
    let mut iter = arguments.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--socket" || arg == "--daemon" {
            if let Some(value) = iter.next() {
                extracted.push(arg);
                extracted.push(value);
            }
        } else if let Some(text) = arg.to_str()
            && (text.starts_with("--socket=") || text.starts_with("--daemon="))
        {
            extracted.push(arg);
        }
    }
    extracted
}

/// Extracts an explicit `--socket` or `--daemon` launch override when running
/// under an NSH TSX runner whose own flags may precede or follow ours.
pub(crate) fn parse_tsx_profile(arguments: impl IntoIterator<Item = OsString>) -> Option<Launch> {
    let cli = TsxCli::try_parse_from(extract_tsx_args(arguments)).ok()?;
    if let Some(id) = cli
        .daemon
        .into_iter()
        .find_map(|value| ProfileId::parse(value).ok())
    {
        return Some(Launch::Registered(id));
    }
    cli.socket.into_iter().next().map(|socket| Launch::Normal {
        socket: Some(socket),
    })
}

#[cfg(test)]
mod tests;
