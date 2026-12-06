//! Checks the notarized package and its contained app before a formal download
//! becomes Ready. This module never starts or replaces an application.
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use ring::digest;
use semver::Version;

const BINARIES: [&str; 3] = ["octarium", "octarium-daemon", "octarium-supervisor"];

/// A Developer ID build anchors on the Apple chain. An internal build cannot:
/// it only proves the candidate carries the same signing certificate as the
/// installed app, which the signed manifest already names.
#[derive(Clone)]
pub(super) struct Publisher {
    image_requirement: Option<String>,
    app_requirement: String,
    bundle: &'static str,
    continuity: Option<PathBuf>,
}

impl Publisher {
    pub(super) fn formal(team: &'static str, bundle: &'static str) -> Option<Self> {
        // Insert only validated build-time values into the codesign DSL.
        if team.len() != 10
            || !team
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || !bundle.contains('.')
            || !bundle.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        let image_requirement = format!(
            "=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"{team}\""
        );
        let app_requirement = format!("{image_requirement} and identifier \"{bundle}\"");
        Some(Self {
            image_requirement: Some(image_requirement),
            app_requirement,
            bundle,
            continuity: None,
        })
    }

    /// Internal builds have no Apple anchor to assess, so the candidate must
    /// carry the installed services unchanged.
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "ota-preview")
    ))]
    pub(super) fn requires_retained_services(&self) -> bool {
        self.continuity.is_some()
    }

    /// Self-signed Nightlies may replace only a copy signed by the certificate
    /// the running app already uses. There is no Apple anchor to assess, so the
    /// comparison against `installed` is the whole identity check.
    pub(super) fn continuity(bundle: &'static str, installed: &Path) -> Option<Self> {
        let publisher = Self {
            image_requirement: None,
            app_requirement: format!("=identifier \"{bundle}\""),
            bundle,
            continuity: Some(installed.to_owned()),
        };
        certificate(installed, &AtomicBool::new(false)).ok()?;
        Some(publisher)
    }

    pub(super) fn verify(
        &self,
        image: &Path,
        expected: &Version,
        cancel: &AtomicBool,
    ) -> Result<(), ()> {
        self.with_verified_app(image, expected, cancel, |_| Ok(()))
    }

    #[cfg(all(
        target_os = "macos",
        any(test, all(target_arch = "aarch64", not(feature = "ota-preview")))
    ))]
    pub(super) fn stage_verified_app(
        &self,
        image: &Path,
        installed: &Path,
        expected: &Version,
        cancel: &AtomicBool,
    ) -> Result<super::stage::StagedBundle, ()> {
        self.with_verified_app(image, expected, cancel, |source| {
            super::stage::StagedBundle::copy(installed, source, cancel, |copied| {
                self.verify_app(copied, expected, cancel)?;
                super::swap::check_service_pair(installed, copied).map_err(|_| ())
            })
        })
    }

    /// Inspect the app before its temporary extraction or read-only mount is removed.
    fn with_verified_app<T>(
        &self,
        image: &Path,
        expected: &Version,
        cancel: &AtomicBool,
        inspect: impl FnOnce(&Path) -> Result<T, ()>,
    ) -> Result<T, ()> {
        if image.extension().is_some_and(|ext| ext == "zip") {
            // The caller checks the archive against the signed manifest before
            // extraction. Keep Apple metadata, including the stapled ticket.
            let directory = tempfile::Builder::new()
                .prefix("extract-")
                .tempdir_in(image.parent().ok_or(())?)
                .map_err(|_| ())?;
            run(
                // BSD tar rejects unsafe paths and symlink traversal by default.
                Command::new("/usr/bin/tar")
                    .args(["-x", "-p", "--mac-metadata", "-f"])
                    .arg(image)
                    .arg("-C")
                    .arg(directory.path()),
                cancel,
            )?;
            let app = directory.path().join("Octarium.app");
            let mut entries = std::fs::read_dir(directory.path()).map_err(|_| ())?;
            if !entries
                .next()
                .is_some_and(|entry| entry.is_ok_and(|entry| entry.path() == app))
                || entries.next().is_some()
            {
                return Err(());
            }
            self.verify_app(&app, expected, cancel)?;
            return inspect(&app);
        }
        codesign(image, self.image_requirement.as_deref(), cancel)?;
        if self.continuity.is_none() {
            run(
                Command::new("/usr/sbin/spctl")
                    .args([
                        "--assess",
                        "--type",
                        "open",
                        "--context",
                        "context:primary-signature",
                    ])
                    .arg(image),
                cancel,
            )?;
        }
        let directory = tempfile::Builder::new()
            .prefix("mount-")
            .tempdir_in(image.parent().and_then(Path::parent).ok_or(())?)
            .map_err(|_| ())?;
        let mount = directory.path();
        let attached = run(
            Command::new("/usr/bin/hdiutil")
                .args([
                    "attach",
                    "-readonly",
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                ])
                .arg(mount)
                .arg(image),
            cancel,
        );
        let inspected = attached.and_then(|()| {
            let app = mount.join("Octarium.app");
            self.verify_app(&app, expected, cancel)?;
            inspect(&app)
        });
        // Also attempt cleanup when attach was cancelled or failed after mounting.
        // Do not let TempDir recursively walk a possibly still-mounted volume.
        let detached = run(
            Command::new("/usr/bin/hdiutil").arg("detach").arg(mount),
            &AtomicBool::new(false),
        );
        if detached.is_err() {
            let _ = directory.keep();
        }
        detached?;
        inspected
    }

    pub(super) fn verify_app(
        &self,
        app: &Path,
        expected: &Version,
        cancel: &AtomicBool,
    ) -> Result<(), ()> {
        for dir in [
            app.to_path_buf(),
            app.join("Contents"),
            app.join("Contents/MacOS"),
        ] {
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return Err(());
            }
        }
        self.verify_identity(app, cancel)?;
        let info = app.join("Contents/Info.plist");
        if !info
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024)
        {
            return Err(());
        }
        let version = expected.to_string();
        for (key, expected) in [
            ("CFBundleIdentifier", self.bundle),
            ("CFBundleExecutable", BINARIES[0]),
            ("CFBundlePackageType", "APPL"),
            ("CFBundleVersion", &version),
            ("CFBundleShortVersionString", &version),
        ] {
            let output = Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-expect", "string", "-o", "-"])
                .arg(&info)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|_| ())?;
            if cancel.load(Ordering::Acquire)
                || !output.status.success()
                || !std::str::from_utf8(&output.stdout)
                    .is_ok_and(|s| s.trim_end_matches('\n') == expected)
            {
                return Err(());
            }
        }
        for name in BINARIES {
            let path = app.join("Contents/MacOS").join(name);
            if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err(());
            }
            let mut header = [0; 16];
            File::open(&path)
                .and_then(|mut file| file.read_exact(&mut header))
                .map_err(|_| ())?;
            if !arm64_executable(header) {
                return Err(());
            }
            // The bundle seal covers these bytes, but each companion must
            // also meet the same Developer ID requirement as the image.
            codesign(&path, self.image_requirement.as_deref(), cancel)?;
        }
        Ok(())
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(super) fn verify_identity(&self, app: &Path, cancel: &AtomicBool) -> Result<(), ()> {
        codesign(app, Some(&self.app_requirement), cancel)?;
        if let Some(installed) = &self.continuity {
            return (certificate(app, cancel)? == certificate(installed, cancel)?)
                .then_some(())
                .ok_or(());
        }
        run(
            Command::new("/usr/sbin/spctl")
                .args(["--assess", "--type", "execute"])
                .arg(app),
            cancel,
        )
    }
}

/// SHA-1 of the leaf signing certificate, as Gatekeeper and `codesign` name it.
fn certificate(app: &Path, cancel: &AtomicBool) -> Result<Vec<u8>, ()> {
    let directory = tempfile::Builder::new()
        .prefix("identity-")
        .tempdir()
        .map_err(|_| ())?;
    let prefix = directory.path().join("leaf");
    let mut command = Command::new("/usr/bin/codesign");
    command
        .args(["-d"])
        .arg(format!("--extract-certificates={}", prefix.display()))
        .arg(app);
    run(&mut command, cancel)?;
    let leaf = std::fs::read(format!("{}0", prefix.display())).map_err(|_| ())?;
    Ok(digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &leaf)
        .as_ref()
        .to_vec())
}

fn arm64_executable(header: [u8; 16]) -> bool {
    let le = |start| u32::from_le_bytes(header[start..start + 4].try_into().unwrap());
    // Thin, little endian, 64-bit Mach-O, CPU_TYPE_ARM64, MH_EXECUTE.
    le(0) == 0xfeed_facf && le(4) == 0x0100_000c && le(12) == 2
}

fn codesign(path: &Path, requirement: Option<&str>, cancel: &AtomicBool) -> Result<(), ()> {
    let mut command = Command::new("/usr/bin/codesign");
    command.args(["--verify", "--deep", "--strict"]);
    if let Some(requirement) = requirement {
        command.args(["-R", requirement]);
    }
    run(command.arg(path), cancel)
}

pub(super) fn run(command: &mut Command, cancel: &AtomicBool) -> Result<(), ()> {
    if cancel.load(Ordering::Acquire) {
        return Err(());
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ())?;
    let start = Instant::now();
    while !cancel.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(45) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success().then_some(()).ok_or(()),
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_literal_formal_signing_identity() {
        let publisher = Publisher::formal("ABCDE12345", "com.octarium.client").unwrap();
        assert!(
            publisher
                .image_requirement
                .as_deref()
                .is_some_and(|requirement| requirement.contains("ABCDE12345"))
        );
        assert!(
            publisher
                .app_requirement
                .ends_with("identifier \"com.octarium.client\"")
        );
        assert_eq!(publisher.bundle, "com.octarium.client");
        assert!(
            publisher
                .verify(
                    Path::new("unused.dmg"),
                    &Version::new(1, 0, 0),
                    &AtomicBool::new(true)
                )
                .is_err()
        );
        for (team, app) in [
            ("", "com.octarium.client"),
            ("ABCDE12345", "com.bad\" or true"),
            ("ABCDE12345", "com..bad"),
        ] {
            assert!(Publisher::formal(team, app).is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn continuity_needs_the_installed_certificate_and_names_only_the_bundle() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("Octarium.app");
        std::fs::create_dir_all(installed.join("Contents/MacOS")).unwrap();
        // Unsigned bundles carry no certificate, so no internal replacement
        // policy can be derived from them.
        assert!(Publisher::continuity("com.octarium.client", &installed).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsigned_image_is_not_copied_to_the_installation_volume() {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("Octarium.app");
        std::fs::create_dir(&installed).unwrap();
        let image = root.path().join("unsigned.dmg");
        std::fs::write(&image, b"not a signed disk image").unwrap();
        let publisher = Publisher::formal("ABCDE12345", "com.octarium.client").unwrap();

        assert!(
            publisher
                .stage_verified_app(
                    &image,
                    &installed,
                    &Version::new(1, 0, 0),
                    &AtomicBool::new(false)
                )
                .is_err()
        );
        assert!(!root.path().join(super::super::journal::WORKSPACE).exists());
    }

    #[test]
    fn rejects_wrong_architecture_file_type_and_format() {
        let mut header = [0; 16];
        header[..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        header[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        header[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert!(arm64_executable(header));
        let mut wrong = header;
        wrong[4] = 7;
        assert!(!arm64_executable(wrong));
        let mut wrong = header;
        wrong[12] = 6;
        assert!(!arm64_executable(wrong));
        assert!(!arm64_executable([0; 16]));
    }
}
