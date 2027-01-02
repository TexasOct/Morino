//! Apple `Network.framework` (`NWPathMonitor`) observer shared by macOS and iOS.

use std::{
    ffi::{CStr, c_char, c_void},
    sync::{Arc, Mutex},
};

use block2::RcBlock;
use morino_ui_core::runtime::activity::PlatformSignal;

use super::codec::{NetworkSignalState, decode_apple_nw_path};

const NW_PATH_STATUS_SATISFIED: i32 = 1;
const NW_INTERFACE_TYPE_WIFI: i32 = 1;
const NW_INTERFACE_TYPE_CELLULAR: i32 = 2;
const NW_INTERFACE_TYPE_WIRED: i32 = 3;

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *const c_void);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_monitor_cancel(monitor: *mut c_void);
    fn nw_release(obj: *mut c_void);
    fn nw_path_get_status(path: *mut c_void) -> i32;
    fn nw_path_uses_interface_type(path: *mut c_void, interface_type: i32) -> bool;
}

#[link(name = "System")]
unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

pub(super) struct AppleNetworkMonitor {
    monitor: *mut c_void,
    queue: *mut c_void,
}

// SAFETY: NWPathMonitor and dispatch_queue_t are thread-safe Apple OS objects
// cancelled/released once in `Drop`.
unsafe impl Send for AppleNetworkMonitor {}

impl AppleNetworkMonitor {
    pub(super) fn start(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Option<Self> {
        let label = CStr::from_bytes_with_nul(b"app.morino.client.nw-path\0").ok()?;
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        if queue.is_null() {
            return None;
        }
        let monitor = unsafe { nw_path_monitor_create() };
        if monitor.is_null() {
            unsafe { dispatch_release(queue) };
            return None;
        }
        let state = Arc::new(Mutex::new(NetworkSignalState::default()));
        let handler = RcBlock::new(move |path: *mut c_void| {
            if path.is_null() {
                return;
            }
            let (satisfied, wifi, cellular, wired) = unsafe {
                (
                    nw_path_get_status(path) == NW_PATH_STATUS_SATISFIED,
                    nw_path_uses_interface_type(path, NW_INTERFACE_TYPE_WIFI),
                    nw_path_uses_interface_type(path, NW_INTERFACE_TYPE_CELLULAR),
                    nw_path_uses_interface_type(path, NW_INTERFACE_TYPE_WIRED),
                )
            };
            let kind = decode_apple_nw_path(satisfied, wifi, cellular, wired);
            let signal = state.lock().ok().and_then(|mut s| s.observe(kind));
            if let Some(signal) = signal {
                emit(signal);
            }
        });
        unsafe {
            let block_ptr: *const c_void =
                std::ptr::from_ref(&*handler).cast::<c_void>();
            nw_path_monitor_set_queue(monitor, queue);
            nw_path_monitor_set_update_handler(monitor, block_ptr);
            nw_path_monitor_start(monitor);
        }
        Some(Self { monitor, queue })
    }
}

impl Drop for AppleNetworkMonitor {
    fn drop(&mut self) {
        unsafe {
            nw_path_monitor_cancel(self.monitor);
            nw_release(self.monitor);
            dispatch_release(self.queue);
        }
    }
}
