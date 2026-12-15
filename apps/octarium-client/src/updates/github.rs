//! GitHub Release assets are an untrusted transport for signed metadata.
#[cfg(not(feature = "ota-preview"))]
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
};

mod releases;

#[cfg(not(feature = "ota-preview"))]
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(not(feature = "ota-preview"))]
use semver::Version;
use serde::Deserialize;
use url::Url;

#[cfg(not(feature = "ota-preview"))]
use super::{
    Config,
    manifest::{Policy, Target},
    wall_clock,
};

use super::{CheckError, Feed};

#[cfg(not(feature = "ota-preview"))]
const RELEASES: &str = "https://github.com/TexasOct/minipi-ui/releases";
#[cfg(not(feature = "ota-preview"))]
const DOWNLOADS: &str = "https://github.com/TexasOct/minipi-ui/releases/download/";
const POINTER_TAG: &str = "ota-macos-direct-stable";
const NIGHTLY_POINTER_TAG: &str = "ota-macos-direct-nightly";
type Response = (&'static str, String, Vec<u8>);

#[cfg(not(feature = "ota-preview"))]
const APP_ID: Option<&str> = option_env!("OCTARIUM_BUNDLE_ID");

#[cfg(not(feature = "ota-preview"))]
pub(super) fn publisher() -> Option<super::publisher::Publisher> {
    super::publisher::Publisher::formal(option_env!("OCTARIUM_EXPECTED_TEAM_ID")?, APP_ID?)
}

/// The installation policy. A Developer ID build keeps its Apple anchor; an
/// internal build may only replace a copy signed by the same certificate.
#[cfg(not(feature = "ota-preview"))]
pub(super) fn install_publisher(
    installed: &std::path::Path,
) -> Option<super::publisher::Publisher> {
    let bundle = APP_ID?;
    if let Some(team) = option_env!("OCTARIUM_EXPECTED_TEAM_ID") {
        return super::publisher::Publisher::formal(team, bundle);
    }
    super::publisher::Publisher::continuity(bundle, installed)
}

#[cfg(not(feature = "ota-preview"))]
fn nightly_build_marker() -> Option<&'static str> {
    option_env!("OCTARIUM_OTA_NIGHTLY_BUILD").filter(|value| !value.is_empty())
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn installed_nightly() -> bool {
    nightly_build_marker().is_some()
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn config(nightly: bool) -> Option<Config> {
    use objc2_foundation::NSProcessInfo;

    let app_id = APP_ID.filter(|id| !id.is_empty())?;
    let publisher = publisher();
    let keys = option_env!("OCTARIUM_OTA_PUBLIC_KEYS")?
        .split(',')
        .map(|key| STANDARD.decode(key.trim()).ok()?.try_into().ok())
        .collect::<Option<Vec<[u8; 32]>>>()?;
    if !(1..=2).contains(&keys.len()) {
        return None;
    }
    let os = NSProcessInfo::processInfo().operatingSystemVersion();
    let nightly_build = if nightly {
        Some(match nightly_build_marker() {
            Some(value) => value.parse::<u64>().ok().filter(|build| *build > 0)?,
            None => 0,
        })
    } else {
        None
    };
    let pointer_tag = if nightly_build.is_some() {
        NIGHTLY_POINTER_TAG
    } else {
        POINTER_TAG
    };
    Some(Config {
        source: Box::new(move || {
            if let Some(feed) = releases::package_feed(nightly, request)? {
                return Ok(feed);
            }
            if nightly {
                return Err(CheckError::Unavailable);
            }
            let mut feed = fetch(pointer_tag, |tag, name, limit| {
                download(&format!("{DOWNLOADS}{tag}/{name}"), limit)
            })?;
            feed.target_override = Some(Target::Mac {
                release_page: RELEASES,
                archive_prefix: DOWNLOADS,
                asset_ids: false,
                nightly_build: None,
            });
            Ok(feed)
        }),
        policy: Policy {
            app_id,
            channel: if nightly_build.is_some() {
                "macos-direct/nightly"
            } else {
                "macos-direct/stable"
            },
            keys,
            installed: Version::parse(env!("CARGO_PKG_VERSION")).ok()?,
            os: Some([
                os.majorVersion as u64,
                os.minorVersion as u64,
                os.patchVersion as u64,
            ]),
            target: Target::Mac {
                release_page: releases::RELEASES,
                archive_prefix: releases::ASSET_PREFIX,
                asset_ids: true,
                nightly_build,
            },
        },
        now: Box::new(wall_clock),
        directory: crate::persistence::preferences::client_directory()
            .join("updates")
            .join(pointer_tag),
        transfer: publisher
            .as_ref()
            .map(|_| transfer_dmg as super::package::Transfer),
        verify_publisher: publisher.map(|publisher| {
            Box::new(
                move |image: &std::path::Path,
                      version: &Version,
                      cancel: &std::sync::atomic::AtomicBool| {
                    publisher.verify(image, version, cancel)
                },
            ) as Box<super::package::VerifyPublisher>
        }),
    })
}

#[derive(Deserialize)]
struct Pointer {
    sequence: u64,
}

fn fetch(
    pointer_tag: &str,
    get: impl Fn(&str, &str, usize) -> Result<Vec<u8>, CheckError>,
) -> Result<Feed, CheckError> {
    let pointer = get(pointer_tag, "channel.json", 1024)?;
    let Pointer { sequence } = serde_json::from_slice(&pointer).map_err(|_| CheckError::Invalid)?;
    if sequence == 0 {
        return Err(CheckError::Invalid);
    }
    let tag = if pointer_tag == NIGHTLY_POINTER_TAG {
        format!("ota-macos-nightly-{sequence}")
    } else {
        format!("ota-macos-{sequence}")
    };
    Ok(Feed {
        raw: get(&tag, "latest.json", 256 * 1024)?,
        signature: get(&tag, "latest.json.sig", 256)?,
        expected_sequence: Some(sequence),
        target_override: None,
    })
}

#[cfg(not(feature = "ota-preview"))]
fn download(url: &str, limit: usize) -> Result<Vec<u8>, CheckError> {
    let (code, location, body) = request(url, limit, None)?;
    match code {
        "200" => Ok(body),
        "302" if cdn_url(&location) => {
            let (code, _, body) = request(&location, limit, None)?;
            if code == "200" {
                Ok(body)
            } else {
                Err(CheckError::Unavailable)
            }
        }
        _ => Err(CheckError::Unavailable),
    }
}

#[cfg(not(feature = "ota-preview"))]
fn transfer_dmg(
    artifact: &super::package::Artifact,
    path: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), ()> {
    use std::{fs, sync::atomic::Ordering, thread, time::Duration};
    let mut url = artifact.url.to_string();
    for attempt in 0..2 {
        if cancel.load(Ordering::Acquire) {
            return Err(());
        }
        let accept =
            (attempt == 0 && releases::asset_url(&artifact.url)).then_some(releases::OCTETS);
        let mut curl = Command::new("/usr/bin/curl");
        curl.args([
            "-q",
            "--silent",
            "--proto",
            "=https",
            "--globoff",
            "--max-time",
            "900",
            "--connect-timeout",
            "8",
            "--speed-limit",
            "1024",
            "--speed-time",
            "30",
            "--max-filesize",
        ])
        .arg(artifact.size.to_string())
        .arg("--output")
        .arg(path)
        .args(["--write-out", "%{http_code}\n%{redirect_url}"]);
        let mut child = spawn_curl(curl, &url, accept).map_err(|_| ())?;
        // Drain the status pipe concurrently so an oversized redirect cannot stall curl.
        let output = child.stdout.take().ok_or(())?;
        let reader = thread::spawn(move || {
            let mut status = String::new();
            output
                .take(8193)
                .read_to_string(&mut status)
                .map_err(|_| ())?;
            (status.len() <= 8192).then_some(status).ok_or(())
        });
        let exit = loop {
            if cancel.load(Ordering::Acquire)
                || fs::metadata(path).is_ok_and(|m| m.len() > artifact.size)
            {
                break None;
            }
            match child.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break None,
            }
        };
        if exit.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = reader.join().map_err(|_| ())??;
        if !exit.is_some_and(|exit| exit.success()) {
            return Err(());
        }
        let (code, redirect) = status.split_once('\n').ok_or(())?;
        match code {
            "200" => {
                // Use the normal Finder/Gatekeeper path for a network download.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| ())?;
                let quarantine = format!("0081;{:x};Octarium;", now.as_secs());
                return Command::new("/usr/bin/xattr")
                    .args(["-w", "com.apple.quarantine", &quarantine])
                    .arg(path)
                    .status()
                    .is_ok_and(|status| status.success())
                    .then_some(())
                    .ok_or(());
            }
            "302" if attempt == 0 && cdn_url(redirect) => {
                let _ = fs::remove_file(path);
                url = redirect.to_owned();
            }
            _ => return Err(()),
        }
    }
    Err(())
}

fn cdn_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            )
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

#[cfg(not(feature = "ota-preview"))]
fn spawn_curl(
    mut curl: Command,
    url: &str,
    accept: Option<&'static str>,
) -> Result<Child, CheckError> {
    // Keep signed CDN URLs off the process command line.
    // curlrc is disabled by the first argument on both callers.
    if url.chars().any(char::is_control) {
        return Err(CheckError::Unavailable);
    }
    let url = url.replace('\\', "\\\\").replace('"', "\\\"");
    let mut child = curl
        .env_remove("SSLKEYLOGFILE")
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| CheckError::Unavailable)?;
    let write = (|| {
        let mut input = child.stdin.take().expect("piped stdin");
        writeln!(input, "url = \"{url}\"")?;
        if let Some(accept) = accept {
            writeln!(input, "header = \"Accept: {accept}\"")?;
        }
        Ok::<_, std::io::Error>(())
    })();
    if write.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(CheckError::Unavailable);
    }
    Ok(child)
}

#[cfg(not(feature = "ota-preview"))]
fn request(url: &str, limit: usize, accept: Option<&'static str>) -> Result<Response, CheckError> {
    let mut curl = Command::new("/usr/bin/curl");
    curl.args([
        "-q",
        "--silent",
        "--proto",
        "=https",
        "--globoff",
        "--max-time",
        "12",
        "--connect-timeout",
        "5",
        "--write-out",
        "\n%{http_code}\n%{redirect_url}",
    ]);
    let mut child = spawn_curl(curl, url, accept)?;
    // Independently bound the body plus status and redirect trailer even if the
    // server sends no Content-Length or sends a misleading one.
    let mut bytes = Vec::new();
    let max = limit + 8192;
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take((max + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > max {
        let _ = child.kill();
        let _ = child.wait();
        return Err(CheckError::Unavailable);
    }
    let exit = child.wait().map_err(|_| CheckError::Unavailable)?;
    if !exit.success() {
        return Err(CheckError::Offline);
    }
    let mut parts = bytes.rsplitn(3, |&byte| byte == b'\n');
    let location = std::str::from_utf8(parts.next().unwrap_or_default())
        .map_err(|_| CheckError::Unavailable)?;
    let code = match parts.next() {
        Some(b"200") => "200",
        Some(b"302") => "302",
        Some(b"401") => "401",
        Some(b"403") => "403",
        Some(b"404") => "404",
        _ => "other",
    };
    let body = parts
        .next()
        .filter(|body| body.len() <= limit)
        .ok_or(CheckError::Unavailable)?;
    Ok((code, location.to_owned(), body.to_vec()))
}

#[cfg(test)]
mod tests;
