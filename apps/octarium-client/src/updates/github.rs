//! Public GitHub Release assets are an untrusted transport for signed metadata.
#[cfg(not(feature = "ota-preview"))]
use std::{
    io::Read,
    process::{Command, Stdio},
};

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
const DOWNLOADS: &str = "https://github.com/TexasOct/minipi-ui/releases/download/";
const POINTER: &str = "ota-macos-direct-stable/channel.json";

#[cfg(not(feature = "ota-preview"))]
pub(super) fn config() -> Option<Config> {
    use nsh_platform_macos::objc2_foundation::NSProcessInfo;

    let app_id = option_env!("OCTARIUM_BUNDLE_ID").filter(|id| !id.is_empty())?;
    let publisher = option_env!("OCTARIUM_EXPECTED_TEAM_ID")
        .and_then(|team| super::publisher::Publisher::formal(team, app_id));
    let keys = option_env!("OCTARIUM_OTA_PUBLIC_KEYS")?
        .split(',')
        .map(|key| STANDARD.decode(key.trim()).ok()?.try_into().ok())
        .collect::<Option<Vec<[u8; 32]>>>()?;
    if !(1..=2).contains(&keys.len()) {
        return None;
    }
    let os = NSProcessInfo::processInfo().operatingSystemVersion();
    Some(Config {
        source: Box::new(|| fetch(download)),
        policy: Policy {
            app_id,
            channel: "macos-direct/stable",
            keys,
            installed: Version::parse(env!("CARGO_PKG_VERSION")).ok()?,
            os: Some([
                os.majorVersion as u64,
                os.minorVersion as u64,
                os.patchVersion as u64,
            ]),
            target: Target::Mac {
                release_page: RELEASES,
                archive_prefix: DOWNLOADS,
            },
        },
        now: Box::new(wall_clock),
        directory: crate::preferences::client_directory()
            .join("updates")
            .join("macos-direct-stable"),
        preview: false,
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

fn fetch(get: impl Fn(&str, usize) -> Result<Vec<u8>, CheckError>) -> Result<Feed, CheckError> {
    let pointer = get(&format!("{DOWNLOADS}{POINTER}"), 1024)?;
    let Pointer { sequence } = serde_json::from_slice(&pointer).map_err(|_| CheckError::Invalid)?;
    if sequence == 0 {
        return Err(CheckError::Invalid);
    }
    let directory = format!("{DOWNLOADS}ota-macos-{sequence}");
    Ok(Feed {
        raw: get(&format!("{directory}/latest.json"), 256 * 1024)?,
        signature: get(&format!("{directory}/latest.json.sig"), 256)?,
        expected_sequence: Some(sequence),
    })
}

#[cfg(not(feature = "ota-preview"))]
fn download(url: &str, limit: usize) -> Result<Vec<u8>, CheckError> {
    let (code, location, body) = request(url, limit)?;
    match code {
        "200" => Ok(body),
        "302" if cdn_url(&location) => {
            let (code, _, body) = request(&location, limit)?;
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
        let mut child = Command::new("/usr/bin/curl")
            .args([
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
            .args(["--write-out", "%{http_code}\n%{redirect_url}", "--", &url])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ())?;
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
fn request(url: &str, limit: usize) -> Result<(&'static str, String, Vec<u8>), CheckError> {
    // macOS ships this client. Disable user curl configuration and handle the
    // one allow-listed redirect explicitly; no shell, cookies or credentials.
    let mut child = Command::new("/usr/bin/curl")
        .args([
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
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| CheckError::Unavailable)?;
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
        _ => "other",
    };
    let body = parts
        .next()
        .filter(|body| body.len() <= limit)
        .ok_or(CheckError::Unavailable)?;
    Ok((code, location.to_owned(), body.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn pointer_selects_both_assets_in_the_same_release() {
        let urls = RefCell::new(Vec::new());
        fetch(|url, _| {
            urls.borrow_mut().push(url.to_owned());
            Ok(br#"{"sequence":42}"#.to_vec())
        })
        .unwrap();
        assert_eq!(
            urls.into_inner(),
            [
                format!("{DOWNLOADS}{POINTER}"),
                format!("{DOWNLOADS}ota-macos-42/latest.json"),
                format!("{DOWNLOADS}ota-macos-42/latest.json.sig"),
            ]
        );
        assert!(matches!(
            fetch(|_, _| Ok(br#"{"sequence":"../../other"}"#.to_vec())),
            Err(CheckError::Invalid)
        ));
    }

    #[test]
    fn redirects_are_restricted_to_https_github_asset_hosts() {
        assert!(cdn_url(
            "https://release-assets.githubusercontent.com/a?sig=123"
        ));
        for url in [
            "http://release-assets.githubusercontent.com/a",
            "https://release-assets.githubusercontent.com.example.com/a",
            "https://release-assets.githubusercontent.com@evil.test/a",
            "https://user@release-assets.githubusercontent.com/a",
        ] {
            assert!(!cdn_url(url), "{url}");
        }
    }
}
