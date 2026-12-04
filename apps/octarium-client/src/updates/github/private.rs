//! Private Release Asset API transport for the Octarium repository.
use serde::Deserialize;
#[cfg(not(feature = "ota-preview"))]
use url::Url;

use super::{CheckError, cdn_url};
#[cfg(not(feature = "ota-preview"))]
use crate::updates::manifest::valid_asset_id;

#[cfg(not(feature = "ota-preview"))]
pub(super) const RELEASES: &str = "https://github.com/TexasOct/Octarium/releases";
pub(in crate::updates) const ASSET_PREFIX: &str =
    "https://api.github.com/repos/TexasOct/Octarium/releases/assets/";
const TAG_PREFIX: &str = "https://api.github.com/repos/TexasOct/Octarium/releases/tags/";
const MAX_RELEASE_METADATA: usize = 256 * 1024;
const JSON: &str = "application/vnd.github+json";
pub(super) const OCTETS: &str = "application/octet-stream";

#[cfg(not(feature = "ota-preview"))]
const ACCOUNT: &str = "TexasOct/Octarium";

#[cfg(not(feature = "ota-preview"))]
#[allow(deprecated, reason = "update login keychain generic passwords")]
pub(super) fn save_token(service: &str, token: &str) -> Result<(), CheckError> {
    use objc2_core_foundation::CFRetained;
    use objc2_security::{
        SecKeychain, SecKeychainItem, errSecItemNotFound as ERR_SEC_ITEM_NOT_FOUND,
    };
    use std::ptr::{self, NonNull};

    if !valid_token(token) {
        return Err(CheckError::Credentials);
    }
    let service_len = u32::try_from(service.len()).map_err(|_| CheckError::Credentials)?;
    let mut item = ptr::null_mut();
    // SAFETY: the strings and output pointer are live for the duration of the call.
    let status = unsafe {
        SecKeychain::find_generic_password(
            None,
            service_len,
            service.as_ptr().cast(),
            ACCOUNT.len() as u32,
            ACCOUNT.as_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut item,
        )
    };
    let status = match status {
        0 => {
            let item = NonNull::new(item).ok_or(CheckError::Credentials)?;
            // SAFETY: Security.framework returned an owned item reference and token is live.
            unsafe {
                let item = CFRetained::<SecKeychainItem>::from_raw(item);
                item.modify_attributes_and_data(
                    ptr::null(),
                    token.len() as u32,
                    token.as_ptr().cast(),
                )
            }
        }
        ERR_SEC_ITEM_NOT_FOUND => {
            // SAFETY: all buffers are live and token has been validated as nonempty.
            unsafe {
                SecKeychain::add_generic_password(
                    None,
                    service_len,
                    service.as_ptr().cast(),
                    ACCOUNT.len() as u32,
                    ACCOUNT.as_ptr().cast(),
                    token.len() as u32,
                    NonNull::from(token.as_bytes()).cast(),
                    ptr::null_mut(),
                )
            }
        }
        other => other,
    };
    (status == 0).then_some(()).ok_or(CheckError::Credentials)
}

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
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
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
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let asset = matches.next().ok_or(CheckError::Unavailable)?;
    if asset.id == 0 || matches.next().is_some() {
        return Err(CheckError::Invalid);
    }
    let url = format!("{ASSET_PREFIX}{}", asset.id);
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
