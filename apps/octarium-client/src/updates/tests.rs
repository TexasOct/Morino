use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
};

use chrono::{TimeZone, Utc};
use tempfile::TempDir;

use super::*;

const SECRET_A: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const PUBLIC_A: &str = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=";
const SECRET_B: &str = "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=";
const PUBLIC_B: &str = "gTl3Dqh9F19Wo1Rmw0x+zMuNipG07jeiXfYPW4/Js5Q=";

fn sample_runtime(
    dir: &TempDir,
    current_version: &str,
    public_key: &str,
    extra_keys: Vec<String>,
    manifest: Vec<u8>,
    signature: Vec<u8>,
    writable: bool,
) -> Updates {
    let mut base = nsh_updater::Config::default();
    base.id = "app.morino.client".into();
    base.version = current_version.into();
    base.name = Some("Morino".into());
    base.github = Some(GITHUB_REPO.into());
    base.channels
        .insert("nightly".into(), NIGHTLY_MANIFEST_URL.into());
    base.public_key = Some(public_key.into());
    base.validate().unwrap();

    let raw_bytes = serde_json::to_vec(&base).unwrap();
    let app_root = dir.path().join("Morino.app");
    let exe = app_root.join("Contents/MacOS/Morino");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"bin").unwrap();

    let runtime = RuntimeConfig {
        base,
        raw_bytes,
        extra_keys,
        platform: "macos-aarch64".into(),
        downloads_dir: dir.path().join("downloads"),
        channel_file: Some(dir.path().join("channel-v1")),
        fetch: Box::new(move |url, _| {
            if url.ends_with(".sig") {
                Ok(signature.clone())
            } else {
                Ok(manifest.clone())
            }
        }),
        download_file: Box::new(|_, dest, sha, _, _| {
            let bytes = b"fake-archive";
            assert_eq!(nsh_updater::sha256(bytes), sha);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, bytes).map_err(|_| transport::DownloadError::Failed)
        }),
        fetch_patch: Box::new(|_, _, _, _| Err(transport::DownloadError::Failed)),
        installation: Box::new(move |_, _| {
            writable
                .then(|| nsh_updater::install::Installation::directory(&app_root, &exe))
                .flatten()
        }),
        now: Box::new(|| Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap()),
    };
    Updates::from_runtime(Some(runtime))
}

fn signed_manifest(secret: &str, version: &str, url: &str, sha256: &str, size: u64) -> (Vec<u8>, Vec<u8>) {
    let raw = serde_json::to_vec(&serde_json::json!({
        "id": "app.morino.client",
        "version": version,
        "platforms": {
            "macos-aarch64": {
                "url": url,
                "sha256": sha256,
                "size": size
            }
        }
    }))
    .unwrap();
    let sig = nsh_updater::sign(secret, &raw).unwrap().into_bytes();
    (raw, sig)
}

#[test]
fn valid_signed_manifest_offers_newer_version() {
    let dir = TempDir::new().unwrap();
    let sha = nsh_updater::sha256(b"fake-archive");
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &sha,
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let (candidate, _) = updates.fetch(false).unwrap();
    let candidate = candidate.expect("newer release should be offered");
    assert_eq!(candidate.version, Version::new(0, 2, 0));
    assert!(updates.can_download(&candidate));
    assert_eq!(
        candidate.action.as_ref().map(Url::as_str),
        Some("https://github.com/TexasOct/Octarium/releases/tag/v0.2.0")
    );
}

#[test]
fn invalid_signature_is_rejected_even_with_backup_key() {
    let dir = TempDir::new().unwrap();
    let (raw, mut sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    sig[0] = if sig[0] == b'A' { b'B' } else { b'A' };
    let updates = sample_runtime(
        &dir,
        "0.1.0",
        PUBLIC_A,
        vec![PUBLIC_B.to_owned()],
        raw,
        sig,
        true,
    );
    assert_eq!(updates.fetch(false).unwrap_err(), CheckError::Signature);
}

#[test]
fn rotated_backup_key_accepts_signed_manifest() {
    let dir = TempDir::new().unwrap();
    let (raw, sig) = signed_manifest(
        SECRET_B,
        "0.2.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(
        &dir,
        "0.1.0",
        PUBLIC_A,
        vec![PUBLIC_B.to_owned()],
        raw,
        sig,
        true,
    );
    let (candidate, _) = updates.fetch(false).unwrap();
    assert_eq!(candidate.unwrap().version, Version::new(0, 2, 0));
}

#[test]
fn same_or_older_version_reports_up_to_date() {
    let dir = TempDir::new().unwrap();
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.1.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.1.0/Morino-0.1.0-macos-aarch64.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(&dir, "0.2.0", PUBLIC_A, vec![], raw, sig, true);
    let (candidate, _) = updates.fetch(false).unwrap();
    assert!(candidate.is_none());
}

#[test]
fn stable_to_nightly_switch_offers_nightly_prerelease() {
    let dir = TempDir::new().unwrap();
    let nightly_ver = "0.1.0-nightly.202612181200+abcdef123456";
    let (raw, sig) = signed_manifest(
        SECRET_A,
        nightly_ver,
        "https://github.com/TexasOct/Octarium/releases/download/nightly-202612181200-abcdef123456/Morino.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let (candidate, _) = updates.fetch(true).unwrap();
    let candidate = candidate.expect("nightly switch should offer nightly prerelease");
    assert_eq!(
        candidate.version,
        Version::parse(nightly_ver).unwrap()
    );
}

#[test]
fn nightly_to_stable_offers_release_naturally() {
    let dir = TempDir::new().unwrap();
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.1.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.1.0/Morino-0.1.0-macos-aarch64.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(
        &dir,
        "0.1.0-nightly.202612181200+abcdef123456",
        PUBLIC_A,
        vec![],
        raw,
        sig,
        true,
    );
    let (candidate, _) = updates.fetch(false).unwrap();
    assert_eq!(candidate.unwrap().version, Version::new(0, 1, 0));
}

#[test]
fn download_and_snooze_transitions_work() {
    let dir = TempDir::new().unwrap();
    let sha = nsh_updater::sha256(b"fake-archive");
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Octarium/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &sha,
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let fetched = updates.fetch(false).unwrap();
    let id = fetched.0.as_ref().unwrap().id;
    let downloads_dir = dir.path().join("downloads");
    let path = updates
        .perform_download(
            fetched.0.as_ref().unwrap(),
            &downloads_dir,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
    assert!(path.is_file());

    updates.finish(Ok(fetched), true);
    assert!(matches!(updates.snapshot().status, Status::Available(_)));
    updates.remind_later(id);
    assert!(matches!(updates.snapshot().status, Status::Idle));
}
