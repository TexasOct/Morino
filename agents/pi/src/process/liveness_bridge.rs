use std::{
    fs::{DirBuilder, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::assets::{BRIDGE, BRIDGE_ENTRY};

/// The supervisor and each physical process worker retain this source lease.
#[derive(Debug)]
pub(super) struct LivenessBridge {
    directory: PathBuf,
    extension: PathBuf,
    retained: AtomicBool,
}

impl LivenessBridge {
    pub(super) fn create() -> io::Result<Self> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "octarium-liveness-{}-{tick:x}-{sequence:x}",
            std::process::id()
        ));
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        let bridge = Self {
            extension: directory.join(BRIDGE_ENTRY),
            directory,
            retained: AtomicBool::new(false),
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        for (name, source) in BRIDGE {
            options
                .open(bridge.directory.join(name))?
                .write_all(source)?;
        }
        Ok(bridge)
    }

    pub(super) fn path(&self) -> &Path {
        &self.extension
    }

    pub(super) fn directory_path(&self) -> &Path {
        &self.directory
    }

    /// Keeps the bridge directory on disk when handing off a live Pi process
    /// across a planned daemon reload.
    pub(super) fn retain(&self) {
        self.retained.store(true, Ordering::Release);
    }
}

impl Drop for LivenessBridge {
    fn drop(&mut self) {
        if self.retained.load(Ordering::Acquire) {
            return;
        }
        for (name, _) in BRIDGE {
            let _ = std::fs::remove_file(self.directory.join(name));
        }
        let _ = std::fs::remove_dir(&self.directory);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn bridge_source_is_private_and_owned_until_the_last_process_lease() {
        let bridge = Arc::new(LivenessBridge::create().unwrap());
        let extension = bridge.path().to_path_buf();
        let directory = bridge.directory.clone();
        assert!(extension.is_file());
        assert_eq!(
            std::fs::read_dir(&directory).unwrap().count(),
            crate::assets::BRIDGE.len()
        );
        for (name, bytes) in crate::assets::BRIDGE {
            let file = directory.join(name);
            assert_eq!(std::fs::read(&file).unwrap(), *bytes, "{name}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                assert_eq!(
                    std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        assert!(directory.join("liveness.mjs").is_file());
        assert!(directory.join("subagents_bridge.mjs").is_file());
        assert!(directory.join("observer-parent.mjs").is_file());
        let observer = directory.join("observer-child.mjs");
        assert!(observer.is_file());
        assert!(!directory.join("subagents_preload.mjs").exists());
        assert!(!directory.join("pi-subagents-monitoring.mjs").exists());
        assert!(
            !directory
                .join("pi-subagents-monitoring-current.patch.json")
                .exists()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&extension).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let process_lease = Arc::clone(&bridge);
        drop(bridge);
        assert!(extension.is_file());
        assert!(observer.is_file());
        drop(process_lease);
        assert!(!extension.exists());
        assert!(!observer.exists());
        assert!(!directory.exists());
    }
}
