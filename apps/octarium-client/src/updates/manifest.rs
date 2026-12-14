use std::{cmp::Ordering, collections::BTreeMap};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use ring::{digest, signature};
use semver::Version;
use serde::Deserialize;
use url::Url;

use super::{Candidate, CheckError, ReleaseId, package::Artifact};

pub(super) const CONTEXT: &[u8] = b"nsh-updater-manifest\0";

pub(super) struct Policy {
    pub app_id: &'static str,
    pub channel: &'static str,
    pub keys: Vec<[u8; 32]>,
    pub installed: Version,
    pub os: Option<[u64; 3]>,
    pub target: Target,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Mac {
        release_page: &'static str,
        archive_prefix: &'static str,
        asset_ids: bool,
        nightly_build: Option<u64>,
    },
    #[cfg(any(
        test,
        all(
            feature = "ota-preview",
            any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "ios", target_abi = "sim")
            )
        )
    ))]
    Ios {
        build: u64,
        store_prefix: &'static str,
    },
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    version: String,
    platforms: BTreeMap<String, Asset>,
    octarium: Extension,
}

#[derive(Deserialize)]
struct Asset {
    url: String,
    size: Option<u64>,
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct Extension {
    schema: u32,
    channel: String,
    sequence: u64,
    expires_at: String,
    build: Option<u64>,
    min_os: Option<String>,
    manual_url: Option<String>,
    #[serde(default)]
    withdrawn: bool,
}

pub(super) struct Verified {
    pub sequence: u64,
    pub id: ReleaseId,
    pub candidate: Option<Candidate>,
}

impl Policy {
    #[cfg(test)]
    pub(super) fn verify(
        &self,
        raw: &[u8],
        detached: &[u8],
        now: DateTime<Utc>,
    ) -> Result<Verified, CheckError> {
        self.verify_for_target(raw, detached, now, self.target)
    }

    pub(super) fn verify_for_target(
        &self,
        raw: &[u8],
        detached: &[u8],
        now: DateTime<Utc>,
        target: Target,
    ) -> Result<Verified, CheckError> {
        if raw.len() > 256 * 1024 || detached.len() > 256 {
            return Err(CheckError::Invalid);
        }
        let detached = std::str::from_utf8(detached).map_err(|_| CheckError::Signature)?;
        let sig = STANDARD
            .decode(detached.trim())
            .map_err(|_| CheckError::Signature)?;
        let framed = [CONTEXT, raw].concat();
        if !self.keys.iter().any(|key| {
            signature::UnparsedPublicKey::new(&signature::ED25519, key)
                .verify(&framed, &sig)
                .is_ok()
        }) {
            return Err(CheckError::Signature);
        }
        let Manifest {
            id,
            version,
            platforms,
            octarium: meta,
        } = serde_json::from_slice(raw).map_err(|_| CheckError::Invalid)?;
        let version = Version::parse(&version).map_err(|_| CheckError::Invalid)?;
        if meta.schema != 1
            || meta.sequence == 0
            || id != self.app_id
            || meta.channel != self.channel
        {
            return Err(CheckError::Invalid);
        }
        let expires_at = meta
            .expires_at
            .parse::<DateTime<Utc>>()
            .map_err(|_| CheckError::Invalid)?;
        if expires_at <= now {
            return Err(CheckError::Expired);
        }
        let id = ReleaseId(
            digest::digest(&digest::SHA256, raw)
                .as_ref()
                .try_into()
                .unwrap(),
        );
        let mut verified = Verified {
            sequence: meta.sequence,
            id,
            candidate: None,
        };
        if meta.withdrawn {
            return Ok(verified);
        }
        let (build, action, artifact) = match target {
            Target::Mac {
                release_page,
                archive_prefix,
                asset_ids,
                nightly_build,
            } => {
                let asset = platforms.get("macos-aarch64").ok_or(CheckError::Invalid)?;
                if !asset.size.is_some_and(|n| n > 0)
                    || !asset
                        .sha256
                        .as_ref()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                    || match nightly_build {
                        Some(_) => !meta.build.is_some_and(|build| build > 0),
                        None => meta.build.is_some(),
                    }
                {
                    return Err(CheckError::Invalid);
                }
                let archive = allowed_url(&asset.url)?;
                let is_dmg = if asset_ids {
                    if !archive
                        .as_str()
                        .strip_prefix(archive_prefix)
                        .is_some_and(valid_asset_id)
                    {
                        return Err(CheckError::Invalid);
                    }
                    true
                } else {
                    let is_dmg = archive.path().ends_with(".dmg");
                    if !matches_prefix(&archive, archive_prefix)
                        || !(is_dmg || archive.path().ends_with(".tar.gz"))
                    {
                        return Err(CheckError::Invalid);
                    }
                    is_dmg
                };
                let manual = allowed_url(meta.manual_url.as_deref().ok_or(CheckError::Invalid)?)?;
                let allowed = if nightly_build.is_some() {
                    let tag = format!("{release_page}/tag/");
                    manual.as_str().strip_prefix(&tag).is_some_and(|tail| {
                        tail.starts_with("nightly-")
                            && tail.len() > 8
                            && tail.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                } else {
                    manual.as_str() == release_page
                        || (asset_ids
                            && manual.as_str() == format!("{release_page}/tag/v{version}"))
                };
                if !allowed {
                    return Err(CheckError::Invalid);
                }
                let zip = if asset_ids {
                    platforms.get("macos-aarch64-zip")
                } else {
                    None
                };
                let (asset, archive) = if let Some(zip) = zip {
                    let url = allowed_url(&zip.url)?;
                    if url == archive
                        || !url
                            .as_str()
                            .strip_prefix(archive_prefix)
                            .is_some_and(valid_asset_id)
                        || !zip
                            .size
                            .is_some_and(|size| (1..=super::package::MAX_DMG_BYTES).contains(&size))
                        || !zip.sha256.as_ref().is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        return Err(CheckError::Invalid);
                    }
                    (zip, url)
                } else {
                    (asset, archive)
                };
                let dmg = is_dmg.then(|| {
                    std::sync::Arc::new(Artifact {
                        zip: zip.is_some(),
                        url: archive,
                        size: asset.size.unwrap(),
                        sha256: std::array::from_fn(|i| {
                            u8::from_str_radix(
                                &asset.sha256.as_ref().unwrap()[i * 2..i * 2 + 2],
                                16,
                            )
                            .unwrap()
                        }),
                    })
                });
                (meta.build, Some(manual), dmg)
            }
            #[cfg(any(
                test,
                all(
                    feature = "ota-preview",
                    any(
                        all(target_os = "macos", target_arch = "aarch64"),
                        all(target_os = "ios", target_abi = "sim")
                    )
                )
            ))]
            Target::Ios { store_prefix, .. } => {
                let build = meta.build.filter(|b| *b > 0).ok_or(CheckError::Invalid)?;
                let asset = platforms.get("ios").ok_or(CheckError::Invalid)?;
                let url = allowed_url(&asset.url)?;
                if asset.sha256.is_some()
                    || asset.size.is_some()
                    || !matches_prefix(&url, store_prefix)
                {
                    return Err(CheckError::Invalid);
                }
                // This target is preview-only until an authenticated device distribution exists.
                (Some(build), None, None)
            }
        };
        let compatible = meta
            .min_os
            .as_deref()
            .map(os_version)
            .transpose()?
            .is_none_or(|minimum| self.os.is_some_and(|installed| installed >= minimum));
        let version_order = version.cmp_precedence(&self.installed);
        let eligible = match target {
            Target::Mac {
                nightly_build: Some(local),
                ..
            } => version_order != Ordering::Less && build > Some(local),
            Target::Mac { .. } => version_order == Ordering::Greater,
            #[cfg(any(
                test,
                all(
                    feature = "ota-preview",
                    any(
                        all(target_os = "macos", target_arch = "aarch64"),
                        all(target_os = "ios", target_abi = "sim")
                    )
                )
            ))]
            Target::Ios { build: local, .. } => {
                version_order.then_with(|| build.cmp(&Some(local))) == Ordering::Greater
            }
        };
        if compatible && eligible {
            verified.candidate = Some(Candidate {
                id,
                version,
                build,
                expires_at,
                action,
                artifact,
            });
        }
        Ok(verified)
    }
}

fn os_version(version: &str) -> Result<[u64; 3], CheckError> {
    let mut result = [0; 3];
    for (index, part) in version.split('.').enumerate() {
        let slot = result.get_mut(index).ok_or(CheckError::Invalid)?;
        if part.is_empty() || !part.bytes().all(|ch| ch.is_ascii_digit()) {
            return Err(CheckError::Invalid);
        }
        *slot = part.parse().map_err(|_| CheckError::Invalid)?;
    }
    Ok(result)
}

fn allowed_url(raw: &str) -> Result<Url, CheckError> {
    let url = Url::parse(raw).map_err(|_| CheckError::Invalid)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CheckError::Invalid);
    }
    Ok(url)
}

pub(super) fn valid_asset_id(id: &str) -> bool {
    id.as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'1'..=b'9'))
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok()
}

fn matches_prefix(url: &Url, prefix: &str) -> bool {
    // All configured prefixes terminate at a path boundary (a trailing slash).
    url.as_str()
        .strip_prefix(prefix)
        .is_some_and(|tail| !tail.is_empty())
        && !url.path().contains('%')
}
