//! Temporary recovery is bounded per document under its stable exclusive lock.
use std::{
    ffi::CString,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

use super::*;

#[test]
fn crashed_temporary_is_reclaimed_without_accumulating_or_changing_the_receipt() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("private");
    let directory = Directory::open(&path).unwrap();
    let _lock = directory.lock("ledger", true).unwrap().unwrap();
    directory.write("ledger", b"original receipt").unwrap();
    for _ in 0..64 {
        // Model the only residue of a killed writer, before rename. The next
        // exclusive owner must reclaim it, never adopt it as a receipt.
        let temporary = path.join(".ledger.tmp");
        fs::write(&temporary, vec![b'x'; 4096]).unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            fs::read(path.join("ledger.json")).unwrap(),
            b"original receipt"
        );
        directory.write("ledger", b"original receipt").unwrap();
        assert!(
            !temporary.exists(),
            "crashed writes must not grow the private namespace"
        );
        assert_eq!(
            fs::read_dir(&path).unwrap().count(),
            2,
            "only document and stable lock remain"
        );
    }
}

#[test]
fn unsafe_temporary_is_never_followed_truncated_or_removed() {
    for kind in ["symlink", "hardlink", "public", "directory", "fifo"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("private");
        let directory = Directory::open(&path).unwrap();
        let _lock = directory.lock("ledger", true).unwrap().unwrap();
        directory.write("ledger", b"original receipt").unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"outside content").unwrap();
        let temporary = path.join(".ledger.tmp");
        match kind {
            "symlink" => symlink(&outside, &temporary).unwrap(),
            "hardlink" => fs::hard_link(&outside, &temporary).unwrap(),
            "public" => {
                fs::write(&temporary, b"untrusted").unwrap();
                fs::set_permissions(&temporary, fs::Permissions::from_mode(0o644)).unwrap();
            }
            "directory" => fs::create_dir(&temporary).unwrap(),
            "fifo" => {
                use std::os::unix::ffi::OsStrExt;
                let name = CString::new(temporary.as_os_str().as_bytes()).unwrap();
                // SAFETY: the NUL-terminated temporary path is valid for the call.
                assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            }
            _ => unreachable!(),
        }
        assert!(directory.write("ledger", b"replacement").is_err(), "{kind}");
        assert!(
            fs::symlink_metadata(&temporary).is_ok(),
            "{kind} must not be removed"
        );
        assert_eq!(fs::read(&outside).unwrap(), b"outside content");
        assert_eq!(
            fs::read(path.join("ledger.json")).unwrap(),
            b"original receipt"
        );
    }
}
