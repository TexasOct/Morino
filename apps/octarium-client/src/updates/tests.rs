use std::sync::{
    Barrier,
    atomic::{AtomicUsize, Ordering},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};

use super::{fixture, manifest::CONTEXT, *};

fn now() -> DateTime<Utc> {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

fn signed(ios: bool, change: impl FnOnce(&mut Value)) -> (Policy, Feed) {
    let mut policy = fixture::policy(ios);
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    policy
        .keys
        .push(key.public_key().as_ref().try_into().unwrap());
    let mut json: Value =
        serde_json::from_slice(if ios { fixture::IOS.0 } else { fixture::MAC.0 }).unwrap();
    change(&mut json);
    let raw = serde_json::to_vec(&json).unwrap();
    let signature = STANDARD
        .encode(key.sign(&[CONTEXT, &raw].concat()).as_ref())
        .into_bytes();
    (
        policy,
        Feed {
            raw,
            signature,
            expected_sequence: None,
            target_override: None,
        },
    )
}

#[test]
fn update_channel_switch_persists_and_uses_the_selected_feed() {
    let root = tempfile::tempdir().unwrap();
    let preference = root.path().join("updates/channel-v1");
    let open = || {
        let config = |channel| Config {
            source: Box::new(move || Err(channel)),
            policy: fixture::policy(false),
            directory: root.path().to_owned(),
            now: Box::new(now),
            transfer: None,
            verify_publisher: None,
        };
        Updates::with_channels(
            config(CheckError::Offline),
            config(CheckError::Signature),
            preference.clone(),
            false,
        )
    };
    let updates = open();
    updates.set_automatic(false);
    assert_eq!(updates.snapshot().nightly_channel, Some(false));
    assert!(matches!(updates.fetch(), Err(CheckError::Offline)));
    assert!(updates.set_nightly_channel(true));
    assert_eq!(updates.snapshot().nightly_channel, Some(true));
    assert!(matches!(updates.fetch(), Err(CheckError::Signature)));
    drop(updates);
    let reopened = open();
    reopened.set_automatic(false);
    assert_eq!(reopened.snapshot().nightly_channel, Some(true));
    assert!(reopened.set_nightly_channel(false));
    assert_eq!(open().snapshot().nightly_channel, Some(false));
}

#[test]
fn github_updates_prefer_the_signed_zip_and_keep_legacy_dmg_support() {
    const API: &str = "https://api.github.com/repos/TexasOct/Octarium/releases/assets/";
    const RELEASES: &str = "https://github.com/TexasOct/Octarium/releases";
    for zip_url in [
        None,
        Some(format!("{API}42")),
        Some(format!("{API}41")),
        Some("https://example.com/42".into()),
    ] {
        let (mut policy, feed) = signed(false, |manifest| {
            manifest["platforms"]["macos-aarch64"]["url"] = json!(format!("{API}41"));
            manifest["octarium"]["manual_url"] = json!(RELEASES);
            if let Some(url) = &zip_url {
                manifest["platforms"]["macos-aarch64-zip"] = json!({
                    "url": url, "size": 17, "sha256": "ab".repeat(32),
                });
            }
        });
        policy.target = manifest::Target::Mac {
            release_page: RELEASES,
            archive_prefix: API,
            asset_ids: true,
            nightly_build: None,
        };
        let verified = policy.verify(&feed.raw, &feed.signature, now());
        match zip_url.as_deref() {
            None => assert!(verified.unwrap().candidate.unwrap().has_dmg()),
            Some(url) if url.ends_with("/assets/42") => {
                let candidate = verified.unwrap().candidate.unwrap();
                assert!(!candidate.has_dmg());
                assert!(candidate.can_open_page());
                let artifact = candidate.artifact.unwrap();
                assert_eq!(artifact.url.as_str(), url);
                assert_eq!(artifact.size, 17);
                assert_eq!(artifact.sha256, [0xab; 32]);
            }
            Some(_) => assert!(matches!(verified, Err(CheckError::Invalid))),
        }
    }
}

#[test]
fn manifest_reports_whether_packaging_retained_installed_services() {
    for (retained, expected) in [(Some(true), true), (None, false)] {
        let (policy, feed) = signed(false, |manifest| {
            if let Some(retained) = retained {
                manifest["octarium"]["retains_services"] = json!(retained);
            }
        });
        let verified = policy.verify(&feed.raw, &feed.signature, now()).unwrap();
        assert_eq!(
            verified
                .candidate
                .expect("a newer release")
                .retains_services,
            expected
        );
    }
}

#[test]
fn same_version_nightly_requires_a_higher_build_and_the_nightly_channel() {
    for (version, build, channel, offered) in [
        ("0.1.0", 9, "macos-direct/nightly", true),
        ("0.1.0", 8, "macos-direct/nightly", false),
        ("0.2.0", 7, "macos-direct/nightly", false),
        ("0.0.9", 9, "macos-direct/nightly", false),
        ("0.1.0", 9, "macos-direct/stable", false),
    ] {
        let (mut policy, feed) = signed(false, |manifest| {
            manifest["version"] = json!(version);
            manifest["octarium"]["build"] = json!(build);
            manifest["octarium"]["channel"] = json!(channel);
            manifest["octarium"]["manual_url"] =
                json!("https://github.com/TexasOct/Octarium/releases/tag/nightly-fixture");
            manifest["platforms"]["macos-aarch64"]["url"] =
                json!("https://api.github.com/repos/TexasOct/Octarium/releases/assets/123");
        });
        policy.channel = "macos-direct/nightly";
        policy.installed = Version::new(0, 1, 0);
        policy.target = manifest::Target::Mac {
            release_page: "https://github.com/TexasOct/Octarium/releases",
            archive_prefix: "https://api.github.com/repos/TexasOct/Octarium/releases/assets/",
            asset_ids: true,
            nightly_build: Some(8),
        };
        let result = policy.verify(&feed.raw, &feed.signature, now());
        if channel != policy.channel {
            assert!(matches!(result, Err(CheckError::Invalid)));
        } else {
            assert_eq!(result.unwrap().candidate.is_some(), offered);
        }
    }
}

#[test]
fn signed_fixtures_match_platform_and_never_offer_ios_install_or_link() {
    for (ios, (raw, signature)) in [(false, fixture::MAC), (true, fixture::IOS)] {
        let offer = fixture::policy(ios)
            .verify(raw, signature, now())
            .unwrap()
            .candidate
            .unwrap();
        assert_eq!(offer.build, ios.then_some(2)); // local version is also 0.1.0 on iOS
        assert_eq!(offer.can_open_page(), !ios);
    }
    let (raw, sig) = fixture::MAC;
    let mut tampered = raw.to_vec();
    tampered.push(b' ');
    assert!(matches!(
        fixture::policy(false).verify(&tampered, sig, now()),
        Err(CheckError::Signature)
    ));
}

#[test]
fn signed_wrong_identity_channel_platform_or_url_are_rejected() {
    for (key, value) in [
        ("/id", json!("other.app")),
        ("/octarium/channel", json!("ios-appstore/stable")),
        (
            "/platforms",
            json!({ "ios": { "url": "https://apps.apple.com/app/id1" } }),
        ),
        (
            "/octarium/manual_url",
            json!("https://github.com/other/repo/releases"),
        ),
        ("/platforms/macos-aarch64/sha256", Value::Null),
    ] {
        let (policy, feed) = signed(false, |j| *j.pointer_mut(key).unwrap() = value);
        assert!(
            matches!(
                policy.verify(&feed.raw, &feed.signature, now()),
                Err(CheckError::Invalid)
            ),
            "{key}"
        );
    }
}

#[test]
fn expiry_and_ineligible_builds_are_not_offered() {
    let (policy, feed) = signed(false, |j| {
        j["octarium"]["expires_at"] = json!("2026-01-01T00:00:00Z")
    });
    assert!(matches!(
        policy.verify(&feed.raw, &feed.signature, now()),
        Err(CheckError::Expired)
    ));
    for change in [
        |j: &mut Value| j["octarium"]["build"] = json!(1),
        |j: &mut Value| j["octarium"]["min_os"] = json!("99.1"),
    ] {
        let (mut policy, feed) = signed(true, change);
        policy.os = Some([18, 0, 0]);
        assert!(
            policy
                .verify(&feed.raw, &feed.signature, now())
                .unwrap()
                .candidate
                .is_none()
        );
    }
}

#[test]
fn withdrawal_advances_persistent_sequence_and_conflicts_fail_closed() {
    let folder = tempfile::tempdir().unwrap();
    let directory = folder.path().join("updates");
    let (raw, sig) = fixture::MAC;
    let first = fixture::policy(false).verify(raw, sig, now()).unwrap();
    store::accept(&directory, &first).unwrap();
    store::accept(&directory, &first).unwrap();
    let (policy, feed) = signed(false, |j| {
        j["platforms"] = json!({});
        j["octarium"]["sequence"] = json!(2);
        j["octarium"]["withdrawn"] = json!(true);
    });
    let withdrawn = policy.verify(&feed.raw, &feed.signature, now()).unwrap();
    assert!(withdrawn.candidate.is_none());
    store::accept(&directory, &withdrawn).unwrap();
    assert_eq!(store::accept(&directory, &first), Err(CheckError::Rollback));
    let (policy, feed) = signed(false, |j| j["octarium"]["sequence"] = json!(2));
    let different = policy.verify(&feed.raw, &feed.signature, now()).unwrap();
    assert_eq!(
        store::accept(&directory, &different),
        Err(CheckError::Rollback)
    );
}

#[tokio::test]
async fn checks_coalesce_keep_last_success_offline_and_disable_stale_actions() {
    let temp = tempfile::tempdir().unwrap();
    let gate = Arc::new(Barrier::new(2));
    let calls = Arc::new(AtomicUsize::new(0));
    let source: Box<Source> = Box::new({
        let (gate, calls) = (gate.clone(), calls.clone());
        move || {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            gate.wait();
            if attempt > 0 {
                return Err(CheckError::Offline);
            }
            let (raw, sig) = fixture::MAC;
            Ok(Feed {
                raw: raw.to_vec(),
                signature: sig.to_vec(),
                expected_sequence: Some(1),
                target_override: None,
            })
        }
    });
    let service = Updates::new(Some(Config {
        source,
        policy: fixture::policy(false),
        directory: temp.path().join("updates"),
        now: Box::new(now),
        transfer: None,
        verify_publisher: None,
    }));
    let mut state = service.subscribe();
    assert!(service.check_now());
    assert!(!service.check_now());
    gate.wait();
    state
        .wait_for(|s| matches!(&s.status, Status::Available(_)))
        .await
        .unwrap();
    let Status::Available(candidate) = service.snapshot().status else {
        panic!("expected update")
    };
    assert!(
        service.perform_primary_action(candidate.id, |url| assert_eq!(
            url.as_str(),
            fixture::DOWNLOAD
        ))
    );
    assert!(service.check_now());
    assert!(!service.perform_primary_action(candidate.id, |_| panic!("stale action")));
    gate.wait();
    state
        .wait_for(|s| matches!(s.status, Status::Error(CheckError::Offline)))
        .await
        .unwrap();
    assert_eq!(service.snapshot().last_success, Some(now()));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

const IMAGE: &[u8] = b"fixture disk image";

fn signed_dmg() -> (Policy, Feed) {
    signed(false, |j| {
        let hash = ring::digest::digest(&ring::digest::SHA256, IMAGE);
        j["platforms"]["macos-aarch64"] = json!({
            "url": format!("{}v0.2.0/Octarium.dmg", fixture::ARCHIVES),
            "size": IMAGE.len(),
            "sha256": hash.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>(),
        });
    })
}

#[tokio::test]
async fn dmg_download_can_be_cancelled_and_removes_staged_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (policy, feed) = signed_dmg();
    let service = Updates::new(Some(Config {
        source: Box::new(move || {
            Ok(Feed {
                raw: feed.raw.clone(),
                signature: feed.signature.clone(),
                expected_sequence: None,
                target_override: None,
            })
        }),
        policy,
        directory: dir.path().join("update"),
        now: Box::new(now),
        verify_publisher: None,
        transfer: Some(|_, path, cancel| {
            std::fs::write(path, IMAGE).unwrap();
            let start = Instant::now();
            while !cancel.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(()) // Even a completed transfer must not become Ready after cancellation.
        }),
    }));
    let mut state = service.subscribe();
    assert!(service.check_now());
    let available = state
        .wait_for(|s| matches!(s.status, Status::Available(_)))
        .await
        .unwrap();
    let Status::Available(candidate) = &available.status else {
        unreachable!()
    };
    let id = candidate.id;
    drop(available);
    assert!(service.download_dmg(id));
    assert!(!service.download_dmg(id));
    assert!(!service.open_dmg(id));
    service.cancel_download(id);
    tokio::time::timeout(
        Duration::from_secs(6),
        state.wait_for(|s| matches!(s.status, Status::Available(_))),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!service.open_dmg(id));
    assert!(dir.path().join("update").read_dir().unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("dmg-")
    }));
}

#[tokio::test]
async fn dmg_with_valid_digest_cannot_be_opened_if_publisher_rejects_it() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().join("update");
    let (policy, feed) = signed_dmg();
    let verified = Arc::new(AtomicUsize::new(0));
    let service = Updates::new(Some(Config {
        source: Box::new(move || {
            Ok(Feed {
                raw: feed.raw.clone(),
                signature: feed.signature.clone(),
                expected_sequence: None,
                target_override: None,
            })
        }),
        policy,
        directory: directory.clone(),
        now: Box::new(now),
        transfer: Some(|_, path, _| std::fs::write(path, IMAGE).map_err(|_| ())),
        verify_publisher: Some(Box::new({
            let verified = verified.clone();
            move |path, version, _| {
                assert_eq!(std::fs::read(path).unwrap(), IMAGE);
                assert_eq!(*version, Version::new(0, 2, 0));
                verified.fetch_add(1, Ordering::SeqCst);
                Err(())
            }
        })),
    }));
    let mut state = service.subscribe();
    assert!(service.check_now());
    let id = {
        let snapshot = tokio::time::timeout(
            Duration::from_secs(5),
            state.wait_for(|s| matches!(s.status, Status::Available(_))),
        )
        .await
        .unwrap()
        .unwrap();
        let Status::Available(candidate) = &snapshot.status else {
            unreachable!()
        };
        candidate.id
    };
    assert!(service.download_dmg(id));
    tokio::time::timeout(
        Duration::from_secs(5),
        state.wait_for(|s| matches!(s.status, Status::DownloadFailed(_))),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(verified.load(Ordering::SeqCst), 1);
    assert!(!service.open_dmg(id));
    assert!(!directory.read_dir().unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("dmg-")
    }));
}

#[test]
fn verifies_disk_image_size_and_digest_and_cleans_up_failed_staging() {
    let dir = tempfile::tempdir().unwrap();
    let (policy, feed) = signed_dmg();
    let artifact = policy
        .verify(&feed.raw, &feed.signature, now())
        .unwrap()
        .candidate
        .unwrap()
        .artifact
        .unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let prepared = package::Prepared::download(
        dir.path(),
        &artifact,
        |_, path, _| std::fs::write(path, IMAGE).map_err(|_| ()),
        &cancel,
    )
    .unwrap();
    std::fs::write(&prepared.path, vec![0; IMAGE.len()]).unwrap();
    assert!(package::verify(&prepared.path, &artifact, &cancel).is_err());
    drop(prepared);
    assert!(
        package::Prepared::download(
            dir.path(),
            &artifact,
            |_, path, _| std::fs::write(path, b"wrong size").map_err(|_| ()),
            &cancel
        )
        .is_err()
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
