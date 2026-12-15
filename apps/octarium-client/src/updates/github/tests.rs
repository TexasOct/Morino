use super::*;
use std::cell::RefCell;

#[cfg(not(feature = "ota-preview"))]
#[tokio::test]
#[ignore = "requires network, a disposable client directory, and the published Nightly build configuration"]
async fn installed_public_nightly_verifies_the_published_release() {
    use crate::updates::{Status, Updates};
    use std::time::Duration;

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
    releases::package_feed(false, |url, _, accept| {
        assert_eq!(accept, Some(if requests.is_empty() {
            "application/vnd.github+json"
        } else {
            "application/octet-stream"
        }));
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
    let feed = releases::package_feed(true, |url, _, accept| {
        urls.push(url.to_owned());
        assert!(accept.is_some());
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
fn release_download_follows_a_github_cdn_redirect() {
    let cdn = "https://release-assets.githubusercontent.com/path?signature=fixture";
    let mut requests = Vec::new();
    let feed = releases::package_feed(false, |url, limit, accept| {
        requests.push((url.to_owned(), limit, accept));
        match requests.len() {
            1 => Ok(("200", String::new(), br#"{"tag_name":"v1.2.3","draft":false,"assets":[{"name":"latest.json","id":123},{"name":"latest.json.sig","id":124}]}"#.to_vec())),
            2 => Ok(("302", cdn.to_owned(), vec![])),
            3 => Ok(("200", String::new(), b"manifest".to_vec())),
            4 => Ok(("200", String::new(), b"signature".to_vec())),
            _ => panic!("unexpected request"),
        }
    }).unwrap().unwrap();
    assert_eq!(feed.raw, b"manifest");
    assert_eq!(feed.signature, b"signature");
    assert_eq!(
        requests,
        [
            (
                "https://api.github.com/repos/TexasOct/Octarium/releases/latest".into(),
                256 * 1024,
                Some("application/vnd.github+json")
            ),
            (
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/123".into(),
                256 * 1024,
                Some("application/octet-stream")
            ),
            (cdn.into(), 256 * 1024, None),
            (
                "https://api.github.com/repos/TexasOct/Octarium/releases/assets/124".into(),
                256,
                Some("application/octet-stream")
            ),
        ]
    );
}

#[test]
fn release_rejects_ambiguous_assets_and_unsafe_redirects() {
    let mut count = 0;
    let duplicate = br#"{"tag_name":"v1.2.3","draft":false,"assets":[{"name":"latest.json","id":1},{"name":"latest.json","id":2}]}"#;
    let result = releases::package_feed(false, |_, _, _| {
        count += 1;
        Ok(("200", String::new(), duplicate.to_vec()))
    });
    assert!(matches!(result, Err(CheckError::Invalid)));
    assert_eq!(count, 1);

    let metadata = br#"{"tag_name":"v1.2.3","draft":false,"assets":[{"name":"latest.json","id":1},{"name":"latest.json.sig","id":2}]}"#;
    for response in [("403", ""), ("302", "https://other.example/asset")] {
        count = 0;
        let result = releases::package_feed(false, |_, _, _| {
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
