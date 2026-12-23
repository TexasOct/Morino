//! Non-default SQLite VFS for display metadata. Even a READ_ONLY connection
//! otherwise opens WAL files with READWRITE|CREATE. Keep every native file
//! read-only, deny mutations, and never initialize or delete shared memory.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::OnceLock,
};

use rusqlite::ffi;

const NAME: &CStr = c"octarium-codex-display-readonly";

#[repr(C)]
struct Guard {
    original: *const ffi::sqlite3_io_methods,
    methods: ffi::sqlite3_io_methods,
}

struct Registered {
    // SQLite retains this address until process exit. The VFS is immutable
    // after registration; the underlying default VFS has the same lifetime.
    delegate: usize,
    offset: usize,
}
static REGISTERED: OnceLock<Option<Registered>> = OnceLock::new();

pub(super) fn name() -> Option<&'static CStr> {
    REGISTERED
        .get_or_init(|| {
            // SAFETY: initialization precedes registration; SQLite serializes its
            // global VFS registry. No reference to the leaked VFS is later mutated.
            unsafe {
                // Never inherit a process-selected third-party/default VFS. Apple
                // unix may select AFP/proxy/dot-file locks, which can create files.
                #[cfg(target_os = "macos")]
                let delegate = ffi::sqlite3_vfs_find(c"unix-posix".as_ptr());
                #[cfg(not(target_os = "macos"))]
                let delegate = ffi::sqlite3_vfs_find(c"unix".as_ptr());
                if delegate.is_null()
                    || (*delegate).iVersion != 3
                    || (*delegate).szOsFile < std::mem::size_of::<ffi::sqlite3_file>() as i32
                    || (*delegate).xOpen.is_none()
                {
                    return None;
                }
                let mut vfs = Box::new(*delegate);
                let align = std::mem::align_of::<Guard>();
                let offset = (vfs.szOsFile as usize).div_ceil(align) * align;
                vfs.szOsFile = i32::try_from(offset + std::mem::size_of::<Guard>()).ok()?;
                vfs.zName = NAME.as_ptr();
                vfs.pNext = std::ptr::null_mut();
                vfs.xOpen = Some(open);
                vfs.xDelete = Some(delete);
                // Callbacks cannot run until this OnceLock initialization returns:
                // only this module opens connections through this named VFS.
                let vfs = Box::into_raw(vfs);
                if ffi::sqlite3_vfs_register(vfs, 0) != ffi::SQLITE_OK {
                    drop(Box::from_raw(vfs));
                    return None;
                }
                Some(Registered {
                    delegate: delegate as usize,
                    offset,
                })
            }
        })
        .as_ref()
        .map(|_| NAME)
}

unsafe fn guard(file: *mut ffi::sqlite3_file) -> *mut Guard {
    let offset = REGISTERED.get().and_then(Option::as_ref).unwrap().offset;
    // SAFETY: our VFS reserves aligned storage after the delegate's file object.
    unsafe { file.cast::<u8>().add(offset).cast() }
}

unsafe extern "C" fn open(
    _: *mut ffi::sqlite3_vfs,
    path: *const c_char,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    output: *mut c_int,
) -> c_int {
    let Some(registered) = REGISTERED.get().and_then(Option::as_ref) else {
        return ffi::SQLITE_CANTOPEN;
    };
    if path.is_null() {
        return ffi::SQLITE_CANTOPEN;
    }
    let delegate = registered.delegate as *mut ffi::sqlite3_vfs;
    // SAFETY: delegate and file storage satisfy SQLite's VFS ABI. Force this
    // for WAL opens too, not just the main connection's flags.
    unsafe {
        let flags = (flags
            & !(ffi::SQLITE_OPEN_READWRITE
                | ffi::SQLITE_OPEN_CREATE
                | ffi::SQLITE_OPEN_DELETEONCLOSE))
            | ffi::SQLITE_OPEN_READONLY
            | ffi::SQLITE_OPEN_NOFOLLOW;
        let rc = ((*delegate).xOpen.unwrap())(delegate, path, file, flags, output);
        if rc != ffi::SQLITE_OK {
            return rc;
        }
        let original = (*file).pMethods;
        if original.is_null() {
            return ffi::SQLITE_CANTOPEN;
        }
        // Native WAL handles use v1 no-lock I/O methods; only the main DB
        // participates in the v3 POSIX shared-memory protocol.
        let main = flags & ffi::SQLITE_OPEN_MAIN_DB != 0;
        if !(1..=3).contains(&(*original).iVersion)
            || (*original).xClose.is_none()
            || (main
                && ((*original).iVersion != 3
                    || (*original).xShmMap.is_none()
                    || (*original).xShmLock.is_none()
                    || (*original).xShmBarrier.is_none()
                    || (*original).xShmUnmap.is_none()))
        {
            if let Some(close) = (*original).xClose {
                close(file);
            }
            (*file).pMethods = std::ptr::null();
            return ffi::SQLITE_CANTOPEN;
        }
        let mut methods = *original;
        methods.xClose = Some(close);
        methods.xWrite = Some(write);
        methods.xTruncate = Some(truncate);
        methods.xFileControl = Some(file_control);
        methods.xShmMap = methods.xShmMap.map(|_| shm_map as _);
        methods.xShmUnmap = methods.xShmUnmap.map(|_| shm_unmap as _);
        let storage = guard(file);
        storage.write(Guard { original, methods });
        (*file).pMethods = &(*storage).methods;
        ffi::SQLITE_OK
    }
}

unsafe extern "C" fn close(file: *mut ffi::sqlite3_file) -> c_int {
    // SAFETY: restore delegate methods before its close routine runs.
    unsafe {
        let original = (*guard(file)).original;
        (*file).pMethods = original;
        ((*original).xClose.unwrap())(file)
    }
}
extern "C" fn write(_: *mut ffi::sqlite3_file, _: *const c_void, _: c_int, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}
extern "C" fn truncate(_: *mut ffi::sqlite3_file, _: i64) -> c_int {
    ffi::SQLITE_READONLY
}
extern "C" fn delete(_: *mut ffi::sqlite3_vfs, _: *const c_char, _: c_int) -> c_int {
    ffi::SQLITE_READONLY
}
unsafe extern "C" fn file_control(
    file: *mut ffi::sqlite3_file,
    operation: c_int,
    argument: *mut c_void,
) -> c_int {
    // Only observational controls used by the pager may reach the delegate.
    // In particular deny SIZE_HINT, NULL_IO, and lock-proxy changes.
    if !matches!(
        operation,
        ffi::SQLITE_FCNTL_LOCKSTATE
            | ffi::SQLITE_FCNTL_LAST_ERRNO
            | ffi::SQLITE_FCNTL_VFSNAME
            | ffi::SQLITE_FCNTL_HAS_MOVED
            | ffi::SQLITE_FCNTL_MMAP_SIZE
    ) || unsafe { (*(*guard(file)).original).xFileControl.is_none() }
    {
        return ffi::SQLITE_NOTFOUND;
    }
    // SAFETY: the native method receives its own file and SQLite's argument.
    unsafe { ((*(*guard(file)).original).xFileControl.unwrap())(file, operation, argument) }
}
unsafe extern "C" fn shm_map(
    file: *mut ffi::sqlite3_file,
    page: c_int,
    size: c_int,
    _: c_int,
    output: *mut *mut c_void,
) -> c_int {
    // SAFETY: delegate receives its original file address. readonly_shm=1 opens
    // existing SHM read-only and refuses initialization; extend=0 also forbids
    // region growth. SQLITE_READONLY with a mapping is SQLite's success signal.
    unsafe {
        let original = (*guard(file)).original;
        let rc = ((*original).xShmMap.unwrap())(file, page, size, 0, output);
        if rc == ffi::SQLITE_OK {
            ffi::SQLITE_READONLY
        } else {
            rc
        }
    }
}
unsafe extern "C" fn shm_unmap(file: *mut ffi::sqlite3_file, _: c_int) -> c_int {
    // SAFETY: never request SHM deletion, including connection cleanup.
    unsafe { ((*(*guard(file)).original).xShmUnmap.unwrap())(file, 0) }
}
