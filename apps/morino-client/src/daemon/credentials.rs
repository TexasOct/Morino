//! Owner-only per-device mTLS credential storage for paired remote hosts.
//!
//! Credentials live under the caller-selected owner-only directory as
//! `<device_id>.json` with `0700` directory and `0600` file permissions, written
//! atomically via temp file and rename. They are deleted when the corresponding
//! profile is removed.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use morino_paths::private::{ensure_private_directory, validate_private_directory};
use morino_wire::pairing::{
    WireDeviceRouteBundle, WireDirectRoute, WireRelayGrant, WireRelayGrantTarget,
};
use serde::{Deserialize, Serialize};

const MAX_CREDENTIAL_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PairedCredentials {
    pub(crate) device_id: String,
    pub(crate) server_pin: String,
    pub(crate) client_cert_der_b64: String,
    pub(crate) client_key_der_b64: String,
    #[serde(default)]
    pub(crate) route_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) direct: Option<WireDirectRoute>,
    #[serde(default)]
    pub(crate) relays: Vec<WireRelayGrant>,
    /// Legacy singular relay field accepted on load and folded into `relays`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "morino_wire::pairing::deserialize_legacy_relay_grant_opt"
    )]
    pub(crate) relay: Option<WireRelayGrant>,
}

impl PairedCredentials {
    pub(crate) fn normalize(&mut self) {
        if let Some(legacy) = self.relay.take()
            && !self
                .relays
                .iter()
                .any(|existing| existing.endpoint_id == legacy.endpoint_id)
        {
            self.relays.push(legacy);
        }
        self.relays.sort_by_key(|grant| grant.priority);
    }

    pub(crate) fn effective_relays(&self) -> Vec<WireRelayGrant> {
        let mut list = self.relays.clone();
        if let Some(legacy) = &self.relay
            && !list
                .iter()
                .any(|existing| existing.endpoint_id == legacy.endpoint_id)
        {
            list.push(legacy.clone());
        }
        list.sort_by_key(|grant| grant.priority);
        list
    }
}

/// Strictly validate `device_id` before joining it to the credentials directory.
pub(crate) fn validate_device_id(id: &str) -> Result<(), &'static str> {
    if id.is_empty() || id.len() > 64 {
        return Err("paired device id must be 1..=64 ASCII characters");
    }
    if id.contains("..") {
        return Err("paired device id must not contain path traversal");
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("paired device id must contain only ASCII letters, digits, '-' or '_'");
    }
    Ok(())
}

pub(crate) struct CredentialStore {
    dir: PathBuf,
}

impl CredentialStore {
    pub(crate) fn new(directory: &Path) -> Self {
        Self {
            dir: directory.to_path_buf(),
        }
    }

    fn path_for(&self, device_id: &str) -> io::Result<PathBuf> {
        validate_device_id(device_id)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        Ok(self.dir.join(format!("{device_id}.json")))
    }

    pub(crate) fn save(&self, creds: &PairedCredentials) -> io::Result<()> {
        let mut normalized = creds.clone();
        normalized.normalize();
        let target = self.path_for(&normalized.device_id)?;
        ensure_private_directory(&self.dir)?;
        let bytes = serde_json::to_vec_pretty(&normalized).map_err(io::Error::other)?;
        if bytes.len() > MAX_CREDENTIAL_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "paired credentials exceed 64 KiB",
            ));
        }
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let mut suffix = String::with_capacity(24);
        for b in nonce {
            suffix.push_str(&format!("{b:02x}"));
        }
        let tmp = self.dir.join(format!(".{}-{suffix}.tmp", creds.device_id));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &target)?;
            File::open(&self.dir).and_then(|dir| dir.sync_all())
        })();
        let _ = fs::remove_file(&tmp);
        result
    }

    pub(crate) fn load(&self, device_id: &str) -> io::Result<PairedCredentials> {
        let target = self.path_for(device_id)?;
        validate_private_directory(&self.dir)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&target)?;
        let metadata = file.metadata()?;
        // SAFETY: geteuid takes no arguments and owns no memory.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "paired credentials must be a regular, single-link, owner-only file",
            ));
        }
        let mut bytes = Vec::new();
        file.take((MAX_CREDENTIAL_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_CREDENTIAL_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "paired credentials exceed 64 KiB",
            ));
        }
        let mut creds: PairedCredentials =
            serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if creds.device_id != device_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "paired credential device id mismatch",
            ));
        }
        creds.normalize();
        Ok(creds)
    }

    pub(crate) fn apply_route_bundle(
        &self,
        device_id: &str,
        bundle: &WireDeviceRouteBundle,
    ) -> io::Result<PairedCredentials> {
        if bundle.device_id != device_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "route bundle device id mismatch",
            ));
        }
        let mut creds = self.load(device_id)?;
        if creds.route_revision > 0 && bundle.route_revision <= creds.route_revision {
            return Ok(creds);
        }
        creds.route_revision = bundle.route_revision;
        creds.direct = bundle.direct.clone();
        creds.relays = bundle.relays.clone();
        creds.relay = None;
        self.save(&creds)?;
        Ok(creds)
    }

    pub(crate) fn remove(&self, device_id: &str) -> io::Result<()> {
        let target = self.path_for(device_id)?;
        match fs::remove_file(target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn relay_address_for_device(credentials_dir: &Path, device_id: &str) -> Option<String> {
    let creds = CredentialStore::new(credentials_dir).load(device_id).ok()?;
    let first = creds.effective_relays().into_iter().next()?;
    match first.target {
        WireRelayGrantTarget::MorinoRelay { url, .. } => {
            let trimmed = url.trim().trim_end_matches('/');
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        WireRelayGrantTarget::Tailscale { target, port, .. } => {
            let trimmed = target.trim();
            (!trimmed.is_empty()).then(|| format!("{trimmed}:{port}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn round_trip_private_mode_and_path_traversal_rejection() {
        let root = tempfile::tempdir().unwrap();
        let store = CredentialStore::new(root.path());
        let creds = PairedCredentials {
            device_id: "dev-abc123_4".into(),
            server_pin: format!("sha256:{}", "ab".repeat(32)),
            client_cert_der_b64: "AQID".into(),
            client_key_der_b64: "BAUG".into(),
            route_revision: 1,
            direct: None,
            relays: Vec::new(),
            relay: None,
        };
        store.save(&creds).unwrap();
        let mode = fs::metadata(store.dir.join("dev-abc123_4.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode = fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(store.load("dev-abc123_4").unwrap(), creds);
        store.remove("dev-abc123_4").unwrap();
        assert!(store.load("dev-abc123_4").is_err());
        store.remove("dev-abc123_4").unwrap();

        for bad in ["", "../escape", "a/b", "a..b", "bad space", "bad.json"] {
            assert!(
                validate_device_id(bad).is_err(),
                "expected reject for {bad}"
            );
            assert!(store.load(bad).is_err());
        }
    }

    #[test]
    fn loads_and_normalizes_legacy_v1_flat_relay_credentials() {
        let root = tempfile::tempdir().unwrap();
        let store = CredentialStore::new(root.path());
        ensure_private_directory(root.path()).unwrap();
        let device_id = "dev-c4cc195bef8d1f9d";
        let host_id = "18".repeat(32);
        let raw = serde_json::json!({
            "device_id": device_id,
            "server_pin": format!("sha256:{host_id}"),
            "client_cert_der_b64": "AQID",
            "client_key_der_b64": "BAUG",
            "relay": {
                "kind": "cloudflare_worker",
                "url": "https://relay.morino.app",
                "host_id": host_id,
                "device_id": device_id,
                "device_relay_key_b64": "a2V5"
            }
        });
        let path = root.path().join(format!("{device_id}.json"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(&serde_json::to_vec_pretty(&raw).unwrap())
            .unwrap();
        drop(file);

        let loaded = store.load(device_id).unwrap();
        assert!(loaded.relay.is_none());
        assert_eq!(loaded.relays.len(), 1);
        let grant = &loaded.relays[0];
        assert_eq!(grant.endpoint_id, "relay-primary");
        assert_eq!(grant.label, "relay.morino.app");
        assert_eq!(grant.priority, 100);
        assert!(matches!(
            &grant.target,
            WireRelayGrantTarget::MorinoRelay { url, device_id: dev, .. }
            if url == "https://relay.morino.app" && dev == device_id
        ));

        store.save(&loaded).unwrap();
        assert_eq!(store.load(device_id).unwrap(), loaded);
    }
}
