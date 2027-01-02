//! Android JNI bridge (`app.morino.mobile.MorinoLifecycleBridge`) for
//! foreground/background, power, network, trim-memory, unlock, and keep-alive signals.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
};

use jni::{
    JNIEnv,
    objects::JClass,
    sys::{jboolean, jint, jlong},
};
use morino_ui_core::runtime::activity::PlatformSignal;

use super::codec::{
    NetworkSignalState, decode_android_activity, decode_android_network, decode_android_power,
    decode_android_trim_memory,
};

const MAX_PRE_INSTALL_SIGNALS: usize = 16;

#[derive(Default)]
struct BridgeSlot {
    emitter: Option<Arc<dyn Fn(PlatformSignal) + Send + Sync>>,
    pending: VecDeque<PlatformSignal>,
    network: NetworkSignalState,
}

fn slot() -> &'static Mutex<BridgeSlot> {
    static SLOT: OnceLock<Mutex<BridgeSlot>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(BridgeSlot::default()))
}

fn dispatch(signal: PlatformSignal) {
    let emitter = if let Ok(mut guard) = slot().lock() {
        if let Some(emitter) = &guard.emitter {
            Some(Arc::clone(emitter))
        } else {
            if guard.pending.len() >= MAX_PRE_INSTALL_SIGNALS {
                guard.pending.pop_front();
            }
            guard.pending.push_back(signal);
            None
        }
    } else {
        None
    };
    if let Some(emitter) = emitter {
        emitter(signal);
    }
}

pub(super) struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(mut guard) = slot().lock() {
            guard.emitter = None;
        }
    }
}

pub(super) fn install(emit: Arc<dyn Fn(PlatformSignal) + Send + Sync>) -> Guard {
    let drained: Vec<PlatformSignal> = if let Ok(mut guard) = slot().lock() {
        guard.emitter = Some(Arc::clone(&emit));
        guard.pending.drain(..).collect()
    } else {
        Vec::new()
    };
    for signal in drained {
        emit(signal);
    }
    Guard
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnActivityState(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    state: jint,
) {
    if let Some(signal) = decode_android_activity(state) {
        dispatch(signal);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnPowerState(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    code: jint,
    sleep_ms: jlong,
) {
    if let Some(signal) = decode_android_power(code, sleep_ms) {
        dispatch(signal);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnNetworkChanged(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    kind_code: jint,
    fingerprint: jlong,
) {
    let kind = decode_android_network(kind_code);
    let fp = (fingerprint != 0).then_some(fingerprint as u64);
    let signal = slot()
        .lock()
        .ok()
        .and_then(|mut guard| guard.network.observe_with_fingerprint(kind, fp));
    if let Some(signal) = signal {
        dispatch(signal);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnTrimMemory(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    level: jint,
) {
    if let Some(signal) = decode_android_trim_memory(level) {
        dispatch(signal);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnUserUnlocked(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    dispatch(PlatformSignal::ProtectedDataAvailable);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_morino_mobile_MorinoLifecycleBridge_nativeOnBackgroundKeepAlive(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    active: jboolean,
    generation: jlong,
    timed_out: jboolean,
) {
    dispatch(PlatformSignal::BackgroundKeepAliveChanged {
        active: active != 0,
        generation: generation.max(0) as u64,
        timed_out: timed_out != 0,
    });
}
