//! Windows native power (`powrprof`) and IP interface change (`iphlpapi`) signals.
//!
//! Zero external crate dependencies: calls documented Win32 C APIs directly and
//! unregisters both notification handles before releasing the boxed callback context.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};

use morino_ui_core::runtime::activity::{NetworkKind, PlatformSignal};

use super::codec::{NetworkSignalState, decode_windows_power_event};

const DEVICE_NOTIFY_CALLBACK: u32 = 2;
const AF_UNSPEC: u16 = 0;

#[repr(C)]
struct DeviceNotifySubscribeParameters {
    callback: Option<unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> u32>,
    context: *mut c_void,
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn PowerRegisterSuspendResumeNotification(
        flags: u32,
        recipient: *const DeviceNotifySubscribeParameters,
        registration_handle: *mut *mut c_void,
    ) -> u32;
    fn PowerUnregisterSuspendResumeNotification(registration_handle: *mut c_void) -> u32;
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn NotifyIpInterfaceChange(
        family: u16,
        callback: Option<unsafe extern "system" fn(*mut c_void, *mut c_void, u32)>,
        caller_context: *mut c_void,
        initial_notification: u8,
        notification_handle: *mut *mut c_void,
    ) -> u32;
    fn CancelMibChangeNotify2(notification_handle: *mut c_void) -> u32;
}

struct Context {
    emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>,
    network: Mutex<NetworkSignalState>,
}

unsafe extern "system" fn power_callback(
    context: *mut c_void,
    event_type: u32,
    _setting: *mut c_void,
) -> u32 {
    if context.is_null() {
        return 0;
    }
    let ctx = unsafe { &*context.cast::<Context>() };
    if let Some(signal) = decode_windows_power_event(event_type) {
        (ctx.emit)(signal);
    }
    0
}

unsafe extern "system" fn interface_callback(
    context: *mut c_void,
    _row: *mut c_void,
    _notification_type: u32,
) {
    if context.is_null() {
        return;
    }
    let ctx = unsafe { &*context.cast::<Context>() };
    // Force a fresh revalidation signal on IP interface change without assuming
    // link type from the opaque MIB_IPINTERFACE_ROW.
    let signal = ctx
        .network
        .lock()
        .ok()
        .and_then(|mut s| s.observe_with_fingerprint(NetworkKind::Other, Some(next_seq())));
    if let Some(signal) = signal {
        (ctx.emit)(signal);
    }
}

fn next_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(super) struct Guard {
    power_handle: *mut c_void,
    net_handle: *mut c_void,
    raw_ctx: *const Context,
}

unsafe impl Send for Guard {}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: Unregister both OS handles BEFORE reclaiming the Arc so no
        // callback can dereference `raw_ctx` after free.
        unsafe {
            if !self.power_handle.is_null() {
                let _ = PowerUnregisterSuspendResumeNotification(self.power_handle);
            }
            if !self.net_handle.is_null() {
                let _ = CancelMibChangeNotify2(self.net_handle);
            }
            if !self.raw_ctx.is_null() {
                drop(Arc::from_raw(self.raw_ctx));
            }
        }
    }
}

pub(super) fn install(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Guard {
    let ctx = Arc::new(Context {
        emit,
        network: Mutex::new(NetworkSignalState::default()),
    });
    let raw_ctx = Arc::into_raw(ctx);
    let params = DeviceNotifySubscribeParameters {
        callback: Some(power_callback),
        context: raw_ctx.cast_mut().cast::<c_void>(),
    };
    let mut power_handle: *mut c_void = std::ptr::null_mut();
    let power_ok = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            &params,
            &mut power_handle,
        ) == 0
    };
    if !power_ok {
        power_handle = std::ptr::null_mut();
    }
    let mut net_handle: *mut c_void = std::ptr::null_mut();
    let net_ok = unsafe {
        NotifyIpInterfaceChange(
            AF_UNSPEC,
            Some(interface_callback),
            raw_ctx.cast_mut().cast::<c_void>(),
            0,
            &mut net_handle,
        ) == 0
    };
    if !net_ok {
        net_handle = std::ptr::null_mut();
    }
    Guard {
        power_handle,
        net_handle,
        raw_ctx,
    }
}
