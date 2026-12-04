//! Private Release Asset API transport for the Octarium repository.
use serde::Deserialize;
#[cfg(not(feature = "ota-preview"))]
use url::Url;

use super::{CheckError, Feed, cdn_url};
#[cfg(not(feature = "ota-preview"))]
use crate::updates::manifest::valid_asset_id;

#[cfg(not(feature = "ota-preview"))]
pub(super) const RELEASES: &str = "https://github.com/TexasOct/Octarium/releases";
pub(in crate::updates) const ASSET_PREFIX: &str =
    "https://api.github.com/repos/TexasOct/Octarium/releases/assets/";
const TAG_PREFIX: &str = "https://api.github.com/repos/TexasOct/Octarium/releases/tags/";
const RELEASE_LIST: &str = "https://api.github.com/repos/TexasOct/Octarium/releases?per_page=30";
const LATEST_STABLE: &str = "https://api.github.com/repos/TexasOct/Octarium/releases/latest";
const MAX_RELEASE_METADATA: usize = 256 * 1024;
const JSON: &str = "application/vnd.github+json";
pub(super) const OCTETS: &str = "application/octet-stream";

#[cfg(not(feature = "ota-preview"))]
const ACCOUNT: &str = "TexasOct/Octarium";

#[cfg(not(feature = "ota-preview"))]
#[allow(deprecated, reason = "read login keychain generic passwords")]
pub(super) fn keychain_token(service: &str) -> Result<String, CheckError> {
    use objc2_security::{SecKeychain, SecKeychainItem};
    use std::{ptr, slice};

    let account = ACCOUNT;
    let mut length = 0;
    let mut password = ptr::null_mut();
    // SAFETY: the two input buffers live through the call and their lengths
    // exclude any terminator. Both out-pointers are writable stack locals.
    let status = unsafe {
        SecKeychain::find_generic_password(
            None,
            u32::try_from(service.len()).map_err(|_| CheckError::Unavailable)?,
            service.as_ptr().cast(),
            account.len() as u32,
            account.as_ptr().cast(),
            &mut length,
            &mut password,
            ptr::null_mut(),
        )
    };
    if status != 0 || password.is_null() {
        return Err(CheckError::Credentials);
    }
    let token = if (1..=511).contains(&length) {
        // SAFETY: successful Security.framework lookup returned a live buffer
        // of `length` bytes. Copy the validated token before freeing the buffer.
        let bytes = unsafe { slice::from_raw_parts(password.cast::<u8>(), length as usize) };
        std::str::from_utf8(bytes)
            .ok()
            .filter(|token| valid_token(token))
            .map(str::to_owned)
    } else {
        None
    };
    // SAFETY: this frees the buffer allocated by find_generic_password once.
    unsafe { SecKeychainItem::free_content(ptr::null_mut(), password) };
    token.ok_or(CheckError::Credentials)
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 511
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn asset_url(url: &Url) -> bool {
    url.as_str()
        .strip_prefix(ASSET_PREFIX)
        .is_some_and(valid_asset_id)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
}

fn nightly_order(tag: &str) -> Option<(&str, u64, &str)> {
    let mut fields = tag.strip_prefix("nightly-")?.split('-');
    let stamp = fields.next()?;
    let sha = fields.next()?;
    let build = match fields.next() {
        Some(build) => build
            .parse::<u64>()
            .ok()
            .filter(|b| *b > 0 && b.to_string() == build)?,
        None => 0,
    };
    (fields.next().is_none()
        && stamp.len() == 12
        && stamp.bytes().all(|b| b.is_ascii_digit())
        && sha.len() == 12
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some((stamp, build, sha))
}

pub(super) fn package_feed<'a>(
    nightly: bool,
    token: &'a str,
    mut request: impl FnMut(
        &str,
        usize,
        Option<(&'a str, &'static str)>,
    ) -> Result<super::Response, CheckError>,
) -> Result<Option<Feed>, CheckError> {
    let (url, limit) = if nightly {
        (RELEASE_LIST, 1024 * 1024)
    } else {
        (LATEST_STABLE, MAX_RELEASE_METADATA)
    };
    let (code, _, body) = request(url, limit, Some((token, JSON)))?;
    match code {
        "200" => (),
        "404" if !nightly => return Ok(None),
        "401" | "403" | "404" => return Err(CheckError::Credentials),
        _ => return Err(CheckError::Unavailable),
    }
    let release = if nightly {
        let releases: Vec<Release> =
            serde_json::from_slice(&body).map_err(|_| CheckError::Invalid)?;
        releases
            .into_iter()
            .filter(|release| !release.draft && release.prerelease && has_metadata(release))
            .filter(|release| nightly_order(&release.tag_name).is_some())
            .max_by(|a, b| nightly_order(&a.tag_name).cmp(&nightly_order(&b.tag_name)))
    } else {
        let release: Release = serde_json::from_slice(&body).map_err(|_| CheckError::Invalid)?;
        let version = release
            .tag_name
            .strip_prefix('v')
            .and_then(|raw| semver::Version::parse(raw).ok());
        (!release.draft
            && !release.prerelease
            && has_metadata(&release)
            && version.is_some_and(|v| v.pre.is_empty() && v.build.is_empty()))
        .then_some(release)
    };
    let Some(release) = release else {
        return Ok(None);
    };
    let manifest = asset_id(&release, "latest.json")?;
    let signature = asset_id(&release, "latest.json.sig")?;
    Ok(Some(Feed {
        raw: download_asset(manifest, 256 * 1024, token, &mut request)?,
        signature: download_asset(signature, 256, token, &mut request)?,
        expected_sequence: None,
    }))
}

fn has_metadata(release: &Release) -> bool {
    release
        .assets
        .iter()
        .any(|asset| matches!(asset.name.as_str(), "latest.json" | "latest.json.sig"))
}

pub(super) fn asset_bytes<'a>(
    tag: &str,
    name: &str,
    limit: usize,
    token: &'a str,
    mut request: impl FnMut(
        &str,
        usize,
        Option<(&'a str, &'static str)>,
    ) -> Result<super::Response, CheckError>,
) -> Result<Vec<u8>, CheckError> {
    let url = format!("{TAG_PREFIX}{tag}");
    let (code, _, body) = request(&url, MAX_RELEASE_METADATA, Some((token, JSON)))?;
    match code {
        "200" => (),
        "401" | "403" | "404" if name == "channel.json" => return Err(CheckError::Credentials),
        _ => return Err(CheckError::Unavailable),
    }
    let release: Release = serde_json::from_slice(&body).map_err(|_| CheckError::Invalid)?;
    if release.draft || release.tag_name != tag {
        return Err(CheckError::Invalid);
    }
    download_asset(asset_id(&release, name)?, limit, token, request)
}

fn asset_id(release: &Release, name: &str) -> Result<u64, CheckError> {
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let asset = matches.next().ok_or(CheckError::Unavailable)?;
    if asset.id == 0 || matches.next().is_some() {
        return Err(CheckError::Invalid);
    }
    Ok(asset.id)
}

fn download_asset<'a>(
    id: u64,
    limit: usize,
    token: &'a str,
    mut request: impl FnMut(
        &str,
        usize,
        Option<(&'a str, &'static str)>,
    ) -> Result<super::Response, CheckError>,
) -> Result<Vec<u8>, CheckError> {
    let url = format!("{ASSET_PREFIX}{id}");
    let (code, location, body) = request(&url, limit, Some((token, OCTETS)))?;
    match code {
        "200" => Ok(body),
        "302" if cdn_url(&location) => {
            let ("200", _, body) = request(&location, limit, None)? else {
                return Err(CheckError::Unavailable);
            };
            Ok(body)
        }
        _ => Err(CheckError::Unavailable),
    }
}

#[cfg(not(feature = "ota-preview"))]
pub(super) fn authorization_url(url: &str, accept: &str) -> bool {
    if matches!(url, RELEASE_LIST | LATEST_STABLE) {
        return accept == JSON;
    }
    if let Some(tag) = url.strip_prefix(TAG_PREFIX) {
        return accept == JSON
            && (matches!(tag, super::POINTER_TAG | super::NIGHTLY_POINTER_TAG)
                || tag
                    .strip_prefix("ota-macos-nightly-")
                    .or_else(|| tag.strip_prefix("ota-macos-"))
                    .is_some_and(valid_asset_id));
    }
    accept == OCTETS && Url::parse(url).is_ok_and(|url| asset_url(&url))
}
