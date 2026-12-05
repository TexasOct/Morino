//! Public Release Asset API for the Octarium repository.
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
const RELEASE_LIST: &str = "https://api.github.com/repos/TexasOct/Octarium/releases?per_page=30";
const LATEST_STABLE: &str = "https://api.github.com/repos/TexasOct/Octarium/releases/latest";
const MAX_RELEASE_METADATA: usize = 256 * 1024;
const JSON: &str = "application/vnd.github+json";
pub(super) const OCTETS: &str = "application/octet-stream";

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

pub(super) fn package_feed(
    nightly: bool,
    mut request: impl FnMut(&str, usize, Option<&'static str>) -> Result<super::Response, CheckError>,
) -> Result<Option<Feed>, CheckError> {
    let (url, limit) = if nightly {
        (RELEASE_LIST, 1024 * 1024)
    } else {
        (LATEST_STABLE, MAX_RELEASE_METADATA)
    };
    let (code, _, body) = request(url, limit, Some(JSON))?;
    match code {
        "200" => (),
        "404" if !nightly => return Ok(None),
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
        raw: download_asset(manifest, 256 * 1024, &mut request)?,
        signature: download_asset(signature, 256, &mut request)?,
        expected_sequence: None,
        target_override: None,
    }))
}

fn has_metadata(release: &Release) -> bool {
    release
        .assets
        .iter()
        .any(|asset| matches!(asset.name.as_str(), "latest.json" | "latest.json.sig"))
}

fn asset_id(release: &Release, name: &str) -> Result<u64, CheckError> {
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let asset = matches.next().ok_or(CheckError::Unavailable)?;
    if asset.id == 0 || matches.next().is_some() {
        return Err(CheckError::Invalid);
    }
    Ok(asset.id)
}

fn download_asset(
    id: u64,
    limit: usize,
    mut request: impl FnMut(&str, usize, Option<&'static str>) -> Result<super::Response, CheckError>,
) -> Result<Vec<u8>, CheckError> {
    let url = format!("{ASSET_PREFIX}{id}");
    let (code, location, body) = request(&url, limit, Some(OCTETS))?;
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
