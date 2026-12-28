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
        download_file: Box::new(|_, dest, sha, expected, _, on_progress| {
            let bytes = b"fake-archive";
            assert_eq!(nsh_updater::sha256(bytes), sha);
            let total = expected.filter(|&n| n > 0).or(Some(bytes.len() as u64));
            on_progress(DownloadProgress {
                downloaded: 6,
                total,
            });
            on_progress(DownloadProgress {
                downloaded: bytes.len() as u64,
                total,
            });
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, bytes).map_err(|_| transport::DownloadError::Failed)
        }),
        fetch_patch: Box::new(|_, _, _, _, _| Err(transport::DownloadError::Failed)),
        installation: Box::new(move |_, _| {
            writable
                .then(|| nsh_updater::install::Installation::directory(&app_root, &exe))
                .flatten()
        }),
        now: Box::new(|| Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap()),
    };
    Updates::from_runtime(Some(runtime))
}

fn signed_manifest(
    secret: &str,
    version: &str,
    url: &str,
    sha256: &str,
    size: u64,
) -> (Vec<u8>, Vec<u8>) {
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
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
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
        Some("https://github.com/TexasOct/Morino/releases/tag/v0.2.0")
    );
}

#[test]
fn invalid_signature_is_rejected_even_with_backup_key() {
    let dir = TempDir::new().unwrap();
    let (raw, mut sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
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
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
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
        "https://github.com/TexasOct/Morino/releases/download/v0.1.0/Morino-0.1.0-macos-aarch64.tar.gz",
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
    let nightly_ver = "0.1.0-nightly.202612181200";
    let (raw, sig) = signed_manifest(
        SECRET_A,
        nightly_ver,
        "https://github.com/TexasOct/Morino/releases/download/nightly-202612181200-abcdef123456/Morino.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let (candidate, _) = updates.fetch(true).unwrap();
    let candidate = candidate.expect("nightly switch should offer nightly prerelease");
    assert_eq!(candidate.version, Version::parse(nightly_ver).unwrap());
}

#[test]
fn nightly_to_stable_offers_release_naturally() {
    let dir = TempDir::new().unwrap();
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.1.0",
        "https://github.com/TexasOct/Morino/releases/download/v0.1.0/Morino-0.1.0-macos-aarch64.tar.gz",
        &nsh_updater::sha256(b"fake-archive"),
        12,
    );
    let updates = sample_runtime(
        &dir,
        "0.1.0-nightly.202612181200",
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
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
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

#[test]
fn download_emits_progress_updates_before_ready() {
    let dir = TempDir::new().unwrap();
    let sha = nsh_updater::sha256(b"fake-archive");
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &sha,
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let fetched = updates.fetch(false).unwrap();
    let candidate = fetched.0.clone().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_cb = Arc::clone(&recorded);
    let mut base = nsh_updater::Config::default();
    base.id = "app.morino.client".into();
    base.version = "0.1.0".into();
    base.name = Some("Morino".into());
    base.github = Some(GITHUB_REPO.into());
    base.public_key = Some(PUBLIC_A.into());
    base.validate().unwrap();
    let raw_bytes = serde_json::to_vec(&base).unwrap();
    let app_root = dir.path().join("Morino2.app");
    let exe = app_root.join("Contents/MacOS/Morino");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"bin").unwrap();
    let runtime = RuntimeConfig {
        base,
        raw_bytes,
        extra_keys: vec![],
        platform: "macos-aarch64".into(),
        downloads_dir: dir.path().join("downloads2"),
        channel_file: None,
        fetch: Box::new(|_, _| Err(CheckError::Invalid)),
        download_file: Box::new(move |_, dest, sha, expected, _, on_progress| {
            let bytes = b"fake-archive";
            assert_eq!(nsh_updater::sha256(bytes), sha);
            let total = expected.filter(|&n| n > 0).or(Some(bytes.len() as u64));
            for step in [4_u64, 8_u64, bytes.len() as u64] {
                let p = DownloadProgress {
                    downloaded: step,
                    total,
                };
                recorded_cb.lock().unwrap().push(p);
                on_progress(p);
            }
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, bytes).map_err(|_| transport::DownloadError::Failed)
        }),
        fetch_patch: Box::new(|_, _, _, _, _| Err(transport::DownloadError::Failed)),
        installation: Box::new(move |_, _| {
            nsh_updater::install::Installation::directory(&app_root, &exe)
        }),
        now: Box::new(|| Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap()),
    };
    let updates2 = Updates::from_runtime(Some(runtime));
    updates2.0.snapshot.send_modify(|s| {
        s.status = Status::Downloading(
            candidate.clone(),
            DownloadProgress {
                downloaded: 0,
                total: Some(12),
            },
        );
    });
    let dest = updates2
        .perform_download(&candidate, &dir.path().join("downloads2"), &cancel)
        .unwrap();
    assert_eq!(
        *recorded.lock().unwrap(),
        vec![
            DownloadProgress {
                downloaded: 4,
                total: Some(12),
            },
            DownloadProgress {
                downloaded: 8,
                total: Some(12),
            },
            DownloadProgress {
                downloaded: 12,
                total: Some(12),
            },
        ]
    );
    assert!(matches!(
        updates2.snapshot().status,
        Status::Downloading(c, p)
            if c.id == candidate.id
                && p == DownloadProgress {
                    downloaded: 12,
                    total: Some(12),
                }
    ));
    updates2.finish_download(candidate, cancel, Ok(Ok(dest)));
    assert!(matches!(updates2.snapshot().status, Status::Ready(_)));
}

#[test]
fn transport_download_reports_content_length_progress() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    let payload = vec![b'x'; 200 * 1024];
    let sha = nsh_updater::sha256(&payload);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = payload.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = [0u8; 1024];
        let _ = stream.read(&mut req);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).unwrap();
        stream.write_all(&body).unwrap();
    });

    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("archive.bin");
    let cancel = AtomicBool::new(false);
    let events = Mutex::new(Vec::new());
    let url = format!("http://{addr}/archive.bin");
    transport::download_to_file(&url, &dest, &sha, None, &cancel, &|p| {
        events.lock().unwrap().push(p);
    })
    .unwrap();
    server.join().unwrap();

    let events = events.into_inner().unwrap();
    assert!(!events.is_empty());
    assert!(events.iter().all(|p| p.total == Some(payload.len() as u64)));
    assert_eq!(events.last().unwrap().downloaded, payload.len() as u64);
    assert_eq!(fs::read(&dest).unwrap().len(), payload.len());
}

#[test]
fn resolve_app_version_prefers_bundled_and_falls_back() {
    let fallback = option_env!("MORINO_OTA_NIGHTLY_IDENTITY")
        .filter(|v| !v.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    assert_eq!(
        resolve_app_version_from_bytes(Some(br#"{"version":"  1.2.3-nightly.202612280102  "}"#)),
        "1.2.3-nightly.202612280102"
    );
    assert_eq!(resolve_app_version_from_bytes(None), fallback);
    assert_eq!(
        resolve_app_version_from_bytes(Some(br#"{"version":"   "}"#)),
        fallback
    );
    assert_eq!(resolve_app_version_from_bytes(Some(b"not-json")), fallback);
}

#[test]
fn parse_bundled_updater_config_reads_and_dedups_extra_keys() {
    let raw = serde_json::json!({
        "id": "app.morino.client",
        "version": "1.2.3-nightly.202612280102",
        "name": "Morino",
        "github": GITHUB_REPO,
        "channels": { "nightly": NIGHTLY_MANIFEST_URL },
        "publicKey": PUBLIC_A,
        "extraPublicKeys": [PUBLIC_A, "", "  ", PUBLIC_B, PUBLIC_B],
    });
    let bytes = serde_json::to_vec(&raw).unwrap();
    let (cfg, extra) = parse_bundled_updater_config(&bytes).expect("valid config");
    assert_eq!(cfg.public_key.as_deref(), Some(PUBLIC_A));
    assert_eq!(extra, vec![PUBLIC_B.to_owned()]);
}

#[test]
fn auto_install_arms_consumes_once_and_clears_on_cancel_or_remind() {
    let dir = TempDir::new().unwrap();
    let sha = nsh_updater::sha256(b"fake-archive");
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &sha,
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let fetched = updates.fetch(false).unwrap();
    let id = fetched.0.as_ref().unwrap().id;
    updates.finish(Ok(fetched), true);

    assert!(!updates.take_auto_install(id));
    updates.0.admission.lock().unwrap().auto_install = Some(id);
    assert!(updates.take_auto_install(id));
    assert!(!updates.take_auto_install(id));

    updates.0.admission.lock().unwrap().auto_install = Some(id);
    updates.cancel_download(id);
    assert!(!updates.take_auto_install(id));

    updates.0.admission.lock().unwrap().auto_install = Some(id);
    updates.remind_later(id);
    assert!(!updates.take_auto_install(id));
}

#[test]
fn opening_and_restore_transition_from_ready_only() {
    let dir = TempDir::new().unwrap();
    let sha = nsh_updater::sha256(b"fake-archive");
    let (raw, sig) = signed_manifest(
        SECRET_A,
        "0.2.0",
        "https://github.com/TexasOct/Morino/releases/download/v0.2.0/Morino-0.2.0-macos-aarch64.tar.gz",
        &sha,
        12,
    );
    let updates = sample_runtime(&dir, "0.1.0", PUBLIC_A, vec![], raw, sig, true);
    let fetched = updates.fetch(false).unwrap();
    let candidate = fetched.0.unwrap();
    let id = candidate.id;
    updates
        .0
        .snapshot
        .send_modify(|s| s.status = Status::Ready(candidate));

    updates.mark_opening(id);
    assert!(matches!(updates.snapshot().status, Status::Opening(c) if c.id == id));

    updates.restore_ready_or_failed(id, true);
    assert!(matches!(updates.snapshot().status, Status::DownloadFailed(c) if c.id == id));
}
