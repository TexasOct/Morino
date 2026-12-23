//! Client-side termination bridge for the pinned GPUI macOS delegate.
use std::{
    cell::RefCell,
    ffi::c_void,
    mem,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use objc2::{
    MainThreadMarker, ffi,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use tokio::sync::oneshot;

#[derive(Default)]
struct Gate {
    send: Option<Box<dyn Fn() -> bool>>,
    pending: bool,
    approved: bool,
}

impl Gate {
    fn request(&mut self) -> NSApplicationTerminateReply {
        if mem::take(&mut self.approved) {
            self.pending = false;
            return NSApplicationTerminateReply::TerminateNow;
        }
        if !self.pending {
            self.pending = self.send.as_ref().is_some_and(|send| send());
        }
        if self.pending {
            NSApplicationTerminateReply::TerminateCancel
        } else {
            NSApplicationTerminateReply::TerminateNow
        }
    }
}

thread_local! {
    static GATE: RefCell<Gate> = RefCell::default();
}

/// Extend the existing delegate without replacing it or overriding a method.
/// Install before AppKit assigns the delegate and caches its optional selectors.
pub(super) fn install(_mtm: MainThreadMarker) -> bool {
    let Some(class) = AnyClass::get(c"GPUIApplicationDelegate") else {
        return false;
    };
    let Some(protocol) = AnyProtocol::get(c"NSApplicationDelegate") else {
        return false;
    };
    let selector = sel!(applicationShouldTerminate:);
    if class.instance_method(selector).is_some() {
        return false;
    }
    // SAFETY: Apple's delegate protocol supplies the encoding of this optional
    // instance method. The implementation below has the same receiver,
    // selector, NSApplication argument and NSUInteger-backed result ABI.
    unsafe {
        let description =
            ffi::protocol_getMethodDescription(protocol, selector, Bool::NO, Bool::YES);
        if description.types.is_null() {
            return false;
        }
        let implementation: unsafe extern "C-unwind" fn(
            &AnyObject,
            Sel,
            &NSApplication,
        ) -> NSApplicationTerminateReply = should_terminate;
        ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            mem::transmute::<
                unsafe extern "C-unwind" fn(
                    &AnyObject,
                    Sel,
                    &NSApplication,
                ) -> NSApplicationTerminateReply,
                Imp,
            >(implementation),
            description.types,
        )
        .as_bool()
    }
}

extern "C-unwind" fn should_terminate(
    _: &AnyObject,
    _: Sel,
    _: &NSApplication,
) -> NSApplicationTerminateReply {
    GATE.with(|gate| gate.borrow_mut().request())
}

pub(in crate::nsh) fn bind(send: impl Fn() -> bool + 'static) {
    GATE.with(|gate| gate.borrow_mut().send = Some(Box::new(send)));
}

pub(in crate::nsh) fn cancel() {
    GATE.with(|gate| gate.borrow_mut().pending = false);
}

/// Wait only for the queued handoff, not for macOS teardown once it starts.
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(2);

unsafe extern "C" {
    // Address of dispatch_get_main_queue(), as in the native edit handoff.
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[derive(Default)]
struct Handoff(AtomicBool);

impl Handoff {
    /// Exactly one side can claim the attempt: main-queue job or timeout.
    fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}

struct Termination {
    handoff: Arc<Handoff>,
    returned: oneshot::Sender<()>,
}

pub(in crate::nsh) async fn terminate() {
    let handoff = Arc::new(Handoff::default());
    let (returned, mut result) = oneshot::channel();
    let job = Box::new(Termination {
        handoff: handoff.clone(),
        returned,
    });
    // SAFETY: the main queue runs this callback once; it takes back this box.
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            Box::into_raw(job).cast(),
            terminate_on_main,
        )
    };
    if tokio::time::timeout(HANDOFF_TIMEOUT, &mut result)
        .await
        .is_err()
        && !handoff.claim()
    {
        // macOS already owns the attempt. It must not compete with a retry.
        let _ = result.await;
    }
}

extern "C" fn terminate_on_main(context: *mut c_void) {
    // SAFETY: dispatch received this exact box and calls us once.
    let job = unsafe { Box::from_raw(context.cast::<Termination>()) };
    if !job.handoff.claim() {
        return;
    }
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        // Use a fresh dispatch turn, outside any GPUI borrow. Scope the approval
        // to this call, so a later Dock request cannot consume it if it returns.
        GATE.with(|gate| gate.borrow_mut().approved = true);
        app.terminate(None);
        GATE.with(|gate| {
            let mut gate = gate.borrow_mut();
            gate.approved = false;
            gate.pending = false;
        });
    }
    let _ = job.returned.send(());
}

pub(super) fn clear() {
    GATE.with(|gate| *gate.borrow_mut() = Gate::default());
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    #[test]
    fn timed_out_handoff_cannot_run_late_or_affect_retry() {
        let expired = Handoff::default();
        assert!(expired.claim()); // timeout wins
        let retry = Handoff::default();
        assert!(!expired.claim()); // delayed main-queue job loses
        assert!(retry.claim()); // new job wins
        assert!(!retry.claim()); // timeout cannot revoke a running job
    }

    #[test]
    fn native_quit_coalesces_until_cancel_or_single_approval() {
        let mut gate = Gate::default();
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateNow);
        let requests = Rc::new(Cell::new(0));
        let count = requests.clone();
        gate.send = Some(Box::new(move || {
            count.set(count.get() + 1);
            true
        }));
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateCancel);
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateCancel);
        assert_eq!(requests.get(), 1);
        gate.pending = false;
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateCancel);
        assert_eq!(requests.get(), 2);
        gate.approved = true;
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateNow);
        assert_eq!(gate.request(), NSApplicationTerminateReply::TerminateCancel);
        assert_eq!(requests.get(), 3);
    }
}
