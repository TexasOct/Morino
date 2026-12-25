//! The Chromium browser lives on the macOS application thread.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
mod application;
mod client;

pub use crate::component::CHROMIUM_COMPONENT;
use block2::RcBlock;
use cef::{ImplBrowser, ImplBrowserHost, library_loader::LibraryLoader};
pub use client::{Component, native_host};
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyClass};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSDefaultRunLoopMode, NSRunLoop, NSTimer};
use tokio::sync::oneshot;

// The NSH engine builds Dock elements on its own thread.
static AVAILABLE: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
    static BROWSERS: RefCell<BTreeMap<i32, cef::Browser>> = const { RefCell::new(BTreeMap::new()) };
    static MOUNTS: RefCell<Vec<Weak<client::Mount>>> = const { RefCell::new(Vec::new()) };
    static PUMPING: Cell<bool> = const { Cell::new(false) };
}

struct Runtime {
    _loader: LibraryLoader,
    timer: Retained<NSTimer>,
    shutdown: Option<Shutdown>,
}

struct Shutdown {
    deadline: Instant,
    result: oneshot::Sender<bool>,
}

fn bundle_executable() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let frameworks = exe.parent()?.parent()?.join("Frameworks");
    let framework = frameworks.join("Chromium Embedded Framework.framework");
    let helper = frameworks.join("morino Helper.app/Contents/MacOS/morino Helper");
    (framework.join("Chromium Embedded Framework").is_file()
        && framework.join("Libraries/libcef_sandbox.dylib").is_file()
        && helper.is_file())
    .then_some(exe)
}

pub fn prepare(mtm: MainThreadMarker, gpui: bool, client_dir: &Path) -> Result<(), &'static str> {
    let Some(executable) = bundle_executable() else {
        return Ok(());
    };
    application::install(mtm, gpui)?;
    let _app: Retained<NSApplication> = if gpui {
        let class =
            AnyClass::get(c"GPUIApplication").ok_or("GPUI application class is unavailable")?;
        // SAFETY: this is the same main-thread singleton GPUI creates in its runner.
        unsafe { msg_send![class, sharedApplication] }
    } else {
        NSApplication::sharedApplication(mtm)
    };
    // CEF installs CFRunLoop observers before either host enters AppKit's
    // loop. Initializing during a later mount can trap in those observers.
    initialize(&executable, client_dir)
}

pub(crate) fn available() -> bool {
    AVAILABLE.load(Ordering::Acquire)
}

fn profile_directory(client_dir: &Path) -> Result<PathBuf, &'static str> {
    let directory = client_dir.join("browser/profile");
    morino_paths::private::ensure_private_directory(&directory)
        .map_err(|_| "could not create the Chromium profile directory")?;
    Ok(directory)
}

fn initialize(executable: &Path, client_dir: &Path) -> Result<(), &'static str> {
    let loader = LibraryLoader::new(executable, false);
    if !loader.load()
        || cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0).is_null()
        || !application::conform()
    {
        return Err("CEF framework failed to load or has an incompatible API");
    }
    let profile = profile_directory(client_dir)?;
    let mut app = client::PrivateApp::new();
    let args = cef::args::Args::new();
    let settings = cef::Settings {
        command_line_args_disabled: 1,
        external_message_pump: 1,
        remote_debugging_port: 0,
        root_cache_path: cef::CefString::from(profile.to_string_lossy().as_ref()),
        // Empty cache_path selects an off-the-record global profile.
        ..Default::default()
    };
    if cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    ) != 1
    {
        return Err("CEF initialization failed");
    }
    let block = RcBlock::new(|_: NonNull<NSTimer>| tick());
    // SAFETY: the timer and the CEF API both run on the main thread.
    // AppKit owns drag and mouse-up events during native window tracking.
    // Pumping CEF in common modes can consume them before AppKit finishes
    // resizing the window or handling the green button.
    let timer = unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.01, true, &block);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSDefaultRunLoopMode);
        timer
    };
    RUNTIME.with_borrow_mut(|runtime| {
        *runtime = Some(Runtime {
            _loader: loader,
            timer,
            shutdown: None,
        });
    });
    STARTED.store(true, Ordering::Release);
    AVAILABLE.store(true, Ordering::Release);
    Ok(())
}

fn tick() {
    if PUMPING.replace(true) {
        return;
    }
    cef::do_message_loop_work();
    client::detach_closed_views();
    if available() {
        let mounts = MOUNTS.with_borrow_mut(|mounts| {
            mounts.retain(|mount| mount.strong_count() > 0);
            mounts.clone()
        });
        for mount in mounts.into_iter().filter_map(|mount| mount.upgrade()) {
            mount.tick();
        }
    }
    PUMPING.set(false);
    finish_shutdown();
}

fn watch(mount: &Rc<client::Mount>) {
    MOUNTS.with_borrow_mut(|mounts| mounts.push(Rc::downgrade(mount)));
}

fn created(browser: &cef::Browser) {
    BROWSERS.with_borrow_mut(|browsers| browsers.insert(browser.identifier(), browser.clone()));
}

fn closed(browser: &cef::Browser) {
    let removed = BROWSERS.with_borrow_mut(|browsers| browsers.remove(&browser.identifier()));
    drop(removed);
}

fn browser(id: i32) -> Option<cef::Browser> {
    BROWSERS.with_borrow(|browsers| browsers.get(&id).cloned())
}

fn close(id: i32) {
    if let Some(host) = browser(id).and_then(|browser| browser.host()) {
        host.close_dev_tools();
        host.close_browser(1);
    }
}

/// Called before handing termination to AppKit. The host event loop remains
/// active until Chromium delivers every OnBeforeClose callback.
pub async fn shutdown() -> bool {
    if !STARTED.load(Ordering::Acquire) {
        return true;
    }
    let (result, closed) = oneshot::channel();
    if nsh_core::prelude::run_on_main_thread(move || request_shutdown(result))
        .await
        .is_err()
    {
        return false;
    }
    closed.await.unwrap_or(false)
}

fn request_shutdown(result: oneshot::Sender<bool>) {
    if !STARTED.load(Ordering::Acquire) {
        let _ = result.send(true);
        return;
    }
    AVAILABLE.store(false, Ordering::Release);
    RUNTIME.with_borrow_mut(|runtime| {
        runtime.as_mut().expect("CEF runtime").shutdown = Some(Shutdown {
            deadline: Instant::now() + Duration::from_secs(5),
            result,
        });
    });
    let ids = BROWSERS.with_borrow(|browsers| browsers.keys().copied().collect::<Vec<_>>());
    for id in ids {
        close(id);
    }
    // The next pump checks OnBeforeClose after returning from CEF, even if
    // close_browser invoked one of the callbacks synchronously.
}

fn finish_shutdown() {
    let browsers_closed = BROWSERS.with_borrow(BTreeMap::is_empty);
    let shutdown = RUNTIME.with_borrow_mut(|runtime| {
        let runtime = runtime.as_mut()?;
        if !browsers_closed
            && !runtime
                .shutdown
                .as_ref()
                .is_some_and(|quit| Instant::now() >= quit.deadline)
        {
            return None;
        }
        runtime.shutdown.take()
    });
    let Some(shutdown) = shutdown else { return };
    if browsers_closed {
        let runtime = RUNTIME.with_borrow_mut(Option::take).expect("CEF runtime");
        runtime.timer.invalidate();
        MOUNTS.with_borrow_mut(Vec::clear);
        cef::shutdown();
        drop(runtime);
        STARTED.store(false, Ordering::Release);
    }
    let _ = shutdown.result.send(browsers_closed);
}

pub fn run_helper() -> std::process::ExitCode {
    let args = cef::args::Args::new();
    let mut sandbox = cef::sandbox::Sandbox::new();
    sandbox.initialize(args.as_main_args());
    let loader = cef::library_loader::LibraryLoader::new(
        &std::env::current_exe().expect("CEF helper executable path"),
        true,
    );
    if !loader.load() {
        return std::process::ExitCode::FAILURE;
    }
    cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let code = cef::execute_process(
        Some(args.as_main_args()),
        None::<&mut cef::App>,
        std::ptr::null_mut(),
    );
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
