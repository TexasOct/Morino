//! Public, disposable preview data, deliberately isolated from production trust.
use semver::Version;

use super::manifest::{Policy, Target};
#[cfg(feature = "ota-preview")]
use super::{Config, Feed, wall_clock};

pub(super) const KEYS: &[[u8; 32]] = &[[
    0xc6, 0xec, 0x3a, 0x82, 0x94, 0x9f, 0x8b, 0x4e, 0x7f, 0x5a, 0x35, 0x6d, 0x32, 0x90, 0xc5, 0xa1,
    0x4b, 0x1f, 0x93, 0x94, 0x3f, 0xd2, 0x84, 0x6b, 0x95, 0x92, 0xcb, 0x38, 0x66, 0xa1, 0xb0, 0x7b,
]];
pub(super) const MAC: (&[u8], &[u8]) = (
    include_bytes!("updates_fixtures/macos/latest.json"),
    include_bytes!("updates_fixtures/macos/latest.json.sig"),
);
pub(super) const IOS: (&[u8], &[u8]) = (
    include_bytes!("updates_fixtures/ios/latest.json"),
    include_bytes!("updates_fixtures/ios/latest.json.sig"),
);
pub(super) const DOWNLOAD: &str = "https://github.com/TexasOct/minipi-ui/releases";
pub(super) const ARCHIVES: &str = "https://github.com/TexasOct/minipi-ui/releases/download/";
pub(super) const STORE: &str = "https://apps.apple.com/app/";

pub(super) fn policy(ios: bool) -> Policy {
    Policy {
        app_id: "com.octarium.client",
        channel: if ios {
            "ios-appstore/stable"
        } else {
            "macos-direct/stable"
        },
        keys: KEYS.to_vec(),
        // Pin the local preview identity so the sample works after real version bumps.
        installed: Version::new(0, 1, 0),
        os: None,
        target: if ios {
            Target::Ios {
                build: 1,
                store_prefix: STORE,
            }
        } else {
            Target::Mac {
                release_page: DOWNLOAD,
                archive_prefix: ARCHIVES,
                asset_ids: false,
                nightly_build: None,
            }
        },
    }
}

#[cfg(feature = "ota-preview")]
pub(super) fn config() -> Config {
    let ios = cfg!(target_os = "ios");
    let (manifest, signature) = if ios { IOS } else { MAC };
    let policy = policy(ios);
    let channel = if ios {
        "ios-appstore-stable"
    } else {
        "macos-direct-stable"
    };
    Config {
        source: Box::new(move || {
            Ok(Feed {
                raw: manifest.to_vec(),
                signature: signature.to_vec(),
                expected_sequence: None,
                target_override: None,
            })
        }),
        directory: crate::persistence::preferences::client_directory()
            .join("updates-preview")
            .join(channel),
        policy,
        now: Box::new(wall_clock),
        transfer: None,
        verify_publisher: None,
    }
}
