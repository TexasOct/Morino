//! GitHub Release assets are an untrusted transport for signed metadata.
#[cfg(not(feature = "ota-preview"))]
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
};

pub(super) mod private;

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
type ApiHeaders<'a> = Option<(Option<&'a str>, &'static str)>;

#[cfg(not(feature = "ota-preview"))]
const APP_ID: Option<&str> = option_env!("OCTARIUM_BUNDLE_ID");

#[cfg(not(feature = "ota-preview"))]
pub(super) fn publisher() -> Option<super::publisher::Publisher> {
    super::publisher::Publisher::formal(option_env!("OCTARIUM_EXPECTED_TEAM_ID")?, APP_ID?)
}

#[cfg(not(feature = "ota-preview"))]
fn nightly_build_marker() -> Option<&'static str> {
    option_env!("OCTARIUM_OTA_NIGHTLY_BUILD").filter(|value| !value.is_empty())
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn credential_service() -> Option<String> {
    if option_env!("OCTARIUM_OTA_PRIVATE_GITHUB") != Some("1") {
        return None;
    }
    let channel = if installed_nightly() {
        "nightly"
    } else {
        "stable"
    };
    Some(format!("{}.ota.macos-direct-{channel}", APP_ID?))
}

#[cfg(not(feature = "ota-preview"))]
fn private_token(service: &str) -> Result<std::borrow::Cow<'static, str>, CheckError> {
    match option_env!("OCTARIUM_NIGHTLY_READ_TOKEN") {
        Some(token) if private::valid_token(token) => Ok(std::borrow::Cow::Borrowed(token)),
        _ => private::keychain_token(service).map(std::borrow::Cow::Owned),
    }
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
    let service = credential_service();
    let private_feed = service.is_some();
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
            if let Some(service) = &service {
                let token = private_token(service)?;
                if let Some(feed) = private::package_feed(nightly, Some(&token), request)? {
                    return Ok(feed);
                }
                fetch(pointer_tag, |tag, name, limit| {
                    private::asset_bytes(tag, name, limit, &token, request)
                })
            } else {
                if let Some(feed) = private::package_feed(nightly, None, request)? {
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
            }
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
                release_page: private::RELEASES,
                archive_prefix: private::ASSET_PREFIX,
                asset_ids: true,
                nightly_build,
            },
        },
        now: Box::new(wall_clock),
        directory: crate::preferences::client_directory()
            .join("updates")
            .join(pointer_tag),
        transfer: publisher.as_ref().map(|_| {
            if private_feed {
                transfer_private_dmg as super::package::Transfer
            } else {
                transfer_public_dmg
            }
        }),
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
fn transfer_public_dmg(
    artifact: &super::package::Artifact,
    path: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), ()> {
    transfer_dmg(artifact, path, cancel, None)
}

#[cfg(not(feature = "ota-preview"))]
fn transfer_private_dmg(
    artifact: &super::package::Artifact,
    path: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), ()> {
    if !private::asset_url(&artifact.url) || cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err(());
    }
    let service = credential_service().ok_or(())?;
    let token = private_token(&service).map_err(|_| ())?;
    transfer_dmg(artifact, path, cancel, Some(&token))
}

#[cfg(not(feature = "ota-preview"))]
fn transfer_dmg(
    artifact: &super::package::Artifact,
    path: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
    token: Option<&str>,
) -> Result<(), ()> {
    use std::{fs, sync::atomic::Ordering, thread, time::Duration};
    let mut url = artifact.url.to_string();
    for attempt in 0..2 {
        if cancel.load(Ordering::Acquire) {
            return Err(());
        }
        let headers =
            (attempt == 0 && private::asset_url(&artifact.url)).then_some((token, private::OCTETS));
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
        let mut child = spawn_curl(curl, &url, headers).map_err(|_| ())?;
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
fn spawn_curl(mut curl: Command, url: &str, headers: ApiHeaders<'_>) -> Result<Child, CheckError> {
    // Keep Authorization and signed CDN URLs off the process command line.
    // curlrc is disabled by the first argument on both callers.
    if url.chars().any(char::is_control) {
        return Err(CheckError::Unavailable);
    }
    if let Some((token, accept)) = headers
        && (token.is_some_and(|token| !private::valid_token(token))
            || !private::authorization_url(url, accept))
    {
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
        if let Some((token, accept)) = headers {
            writeln!(input, "header = \"Accept: {accept}\"")?;
            if let Some(token) = token {
                writeln!(input, "header = \"Authorization: Bearer {token}\"")?;
            }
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
fn request(url: &str, limit: usize, headers: ApiHeaders<'_>) -> Result<Response, CheckError> {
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
    let mut child = spawn_curl(curl, url, headers)?;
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
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[cfg(not(feature = "ota-preview"))]
    #[tokio::test]
    #[ignore = "requires network, a disposable client directory, and the published Nightly build configuration"]
    async fn installed_public_nightly_verifies_the_published_release() {
        use crate::updates::{Status, Updates};
        use std::time::Duration;

        assert_eq!(option_env!("OCTARIUM_OTA_PRIVATE_GITHUB"), Some("0"));
        assert!(option_env!("OCTARIUM_NIGHTLY_READ_TOKEN").is_none_or(str::is_empty));
        let updates = Updates::for_app();
        assert_eq!(updates.snapshot().nightly_channel, Some(true));
        let mut state = updates.subscribe();
        assert!(updates.check_now());
        let snapshot = tokio::time::timeout(
            Duration::from_secs(45),
            state.wait_for(|s| !matches!(s.status, Status::Checking)),
        )
        .await
        .expect("update check must complete")
        .unwrap();
        assert!(matches!(snapshot.status, Status::UpToDate), "{snapshot:?}");
        assert!(snapshot.last_success.is_some());
    }

    #[test]
    fn stable_reads_the_latest_stable_manifest_without_listing_nightlies() {
        let mut requests = Vec::new();
        private::package_feed(false, None, |url, _, headers| {
            assert_eq!(headers, Some((None, if requests.is_empty() {
                "application/vnd.github+json"
            } else {
                "application/octet-stream"
            })));
            requests.push(url.to_owned());
            let body: &[u8] = match requests.len() {
                1 => br#"{"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[{"name":"latest.json","id":17},{"name":"latest.json.sig","id":18}]}"#,
                _ => b"metadata",
            };
            Ok(("200", String::new(), body.to_vec()))
        })
        .unwrap()
        .expect("published stable feed");
        assert_eq!(
            requests,
            [
                "https://api.github.com/repos/TexasOct/Octarium/releases/latest",
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/17",
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/18",
            ]
        );
    }

    #[test]
    fn nightly_reads_the_manifest_pair_from_the_newest_package_prerelease() {
        let mut urls = Vec::new();
        let feed = private::package_feed(true, None, |url, _, headers| {
            urls.push(url.to_owned());
            assert!(matches!(headers, Some((None, _))));
            let body: &[u8] = match urls.len() {
                1 => br#"[
                    {"tag_name":"nightly-202612041930-0200169523b6","draft":true,"prerelease":true,"assets":[]},
                    {"tag_name":"nightly-202612041929-0200169523b6","draft":false,"prerelease":true,"assets":[]},
                    {"tag_name":"nightly-202612041918-0200169523b6","draft":false,"prerelease":true,"assets":[{"name":"latest.json","id":1},{"name":"latest.json.sig","id":2}]},
                    {"tag_name":"nightly-202612041920-0200169523b6","draft":false,"prerelease":true,"assets":[{"name":"latest.json","id":11},{"name":"latest.json.sig","id":12}]}
                ]"#,
                2 => b"manifest bytes",
                3 => b"signature bytes",
                _ => panic!("unexpected request"),
            };
            Ok(("200", String::new(), body.to_vec()))
        })
        .unwrap()
        .expect("published package feed");
        assert_eq!(
            urls,
            [
                "https://api.github.com/repos/TexasOct/Octarium/releases?per_page=30",
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/11",
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/12",
            ]
        );
        assert_eq!(feed.raw, b"manifest bytes");
        assert_eq!(feed.signature, b"signature bytes");
        assert_eq!(feed.expected_sequence, None);
    }

    #[test]
    fn pointer_selects_both_assets_in_the_same_release() {
        let urls = RefCell::new(Vec::new());
        fetch(POINTER_TAG, |tag, name, _| {
            urls.borrow_mut().push(format!("{tag}/{name}"));
            Ok(br#"{"sequence":42}"#.to_vec())
        })
        .unwrap();
        assert_eq!(
            urls.into_inner(),
            [
                "ota-macos-direct-stable/channel.json",
                "ota-macos-42/latest.json",
                "ota-macos-42/latest.json.sig",
            ]
        );
        assert!(matches!(
            fetch(POINTER_TAG, |_, _, _| Ok(
                br#"{"sequence":"../../other"}"#.to_vec()
            )),
            Err(CheckError::Invalid)
        ));
    }

    #[test]
    fn private_release_uses_asset_ids_and_strips_auth_at_the_cdn() {
        let token = "github_pat_fixture";
        let cdn = "https://release-assets.githubusercontent.com/path?signature=fixture";
        let mut requests = Vec::new();
        let bytes = private::asset_bytes("ota-macos-direct-stable", "channel.json", 1024, token, |url, limit, auth| {
            requests.push((url.to_owned(), limit, auth));
            match requests.len() {
                1 => Ok(("200", String::new(), br#"{"tag_name":"ota-macos-direct-stable","draft":false,"assets":[{"name":"channel.json","id":123}]}"#.to_vec())),
                2 => Ok(("302", cdn.to_owned(), vec![])),
                _ => Ok(("200", String::new(), b"channel".to_vec())),
            }
        }).unwrap();
        assert_eq!(bytes, b"channel");
        assert_eq!(requests, [
            ("https://api.github.com/repos/TexasOct/Octarium/releases/tags/ota-macos-direct-stable".into(), 256 * 1024, Some((Some(token), "application/vnd.github+json"))),
            ("https://api.github.com/repos/TexasOct/Octarium/releases/assets/123".into(), 1024, Some((Some(token), "application/octet-stream"))),
            (cdn.into(), 1024, None),
        ]);
    }

    #[test]
    fn private_release_rejects_ambiguous_assets_and_unsafe_redirects() {
        let mut count = 0;
        let duplicate = br#"{"tag_name":"ota-macos-42","draft":false,"assets":[{"name":"latest.json","id":1},{"name":"latest.json","id":2}]}"#;
        let result =
            private::asset_bytes("ota-macos-42", "latest.json", 1024, "fixture", |_, _, _| {
                count += 1;
                Ok(("200", String::new(), duplicate.to_vec()))
            });
        assert!(matches!(result, Err(CheckError::Invalid)));
        assert_eq!(count, 1);

        let metadata = br#"{"tag_name":"ota-macos-42","draft":false,"assets":[{"name":"latest.json","id":1}]}"#;
        for response in [("403", ""), ("302", "https://other.example/asset")] {
            count = 0;
            let result =
                private::asset_bytes("ota-macos-42", "latest.json", 1024, "fixture", |_, _, _| {
                    count += 1;
                    match count {
                        1 => Ok(("200", String::new(), metadata.to_vec())),
                        2 => Ok((response.0, response.1.into(), Vec::new())),
                        _ => panic!("rejected responses must not trigger an extra request"),
                    }
                });
            assert!(matches!(result, Err(CheckError::Unavailable)));
        }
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
