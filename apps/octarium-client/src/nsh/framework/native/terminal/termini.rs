//! Local opt-in Termini projection. The AppKit grid remains the input owner.
use std::{
    ffi::{CString, c_char, c_int, c_void},
    sync::{Arc, OnceLock},
};

use objc2::rc::Retained;
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};

use octarium_ui_terminal::termini::Stream;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

struct Api {
    create: unsafe extern "C" fn() -> *mut NSView,
    feed: unsafe extern "C" fn(*const NSView, *const u8, usize),
    size: unsafe extern "C" fn(*const NSView, *mut u16) -> bool,
    visible: unsafe extern "C" fn(*const NSView, bool),
    font: unsafe extern "C" fn(*const NSView, *const c_char, f64),
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        use std::os::unix::ffi::OsStrExt as _;
        let path = std::env::var_os("OCTARIUM_TERMINI_BRIDGE")?;
        let path = std::path::Path::new(&path);
        if !path.is_absolute() {
            eprintln!("Termini: OCTARIUM_TERMINI_BRIDGE must be an absolute path; using Alacritty");
            return None;
        }
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: explicitly opted-in dylib, C strings and a versioned ABI. A
        // successful handle lives for the process (Swift/AppKit retain classes).
        unsafe {
            const RTLD_NOW_LOCAL: c_int = 0x2 | 0x4;
            let handle = dlopen(path.as_ptr(), RTLD_NOW_LOCAL);
            if handle.is_null() {
                eprintln!("Termini: could not load bridge; using Alacritty");
                return None;
            }
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let symbol = dlsym(handle, $name.as_ptr());
                    if symbol.is_null() {
                        dlclose(handle);
                        eprintln!("Termini: incompatible bridge; using Alacritty");
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, $ty>(symbol)
                }};
            }
            Some(Api {
                create: symbol!(
                    c"octarium_termini_create_v1",
                    unsafe extern "C" fn() -> *mut NSView
                ),
                feed: symbol!(
                    c"octarium_termini_feed_v1",
                    unsafe extern "C" fn(*const NSView, *const u8, usize)
                ),
                size: symbol!(
                    c"octarium_termini_size_v1",
                    unsafe extern "C" fn(*const NSView, *mut u16) -> bool
                ),
                visible: symbol!(
                    c"octarium_termini_visible_v1",
                    unsafe extern "C" fn(*const NSView, bool)
                ),
                font: symbol!(
                    c"octarium_termini_font_v1",
                    unsafe extern "C" fn(*const NSView, *const c_char, f64)
                ),
            })
        }
    })
    .as_ref()
}

pub(super) fn enabled() -> bool {
    api().is_some()
}

#[derive(Default)]
pub(super) struct Projection {
    stream: Option<Arc<Stream>>,
    surface: Option<Retained<NSView>>,
    epoch: u64,
    offset: usize,
    mount: u64,
    failed: bool,
}

impl Projection {
    pub(super) fn tick(
        &mut self,
        parent: &NSView,
        mount: u64,
        font: Option<&super::protocol::Font>,
    ) {
        let Some(api) = api() else { return };
        if self.mount != mount {
            self.clear();
            self.mount = mount;
            self.stream = octarium_ui_terminal::view::mailbox::termini(mount);
            self.failed = false;
        }
        let Some(stream) = &self.stream else { return };
        let read = stream.read(self.epoch, self.offset, false);
        // Missing bytes and local mutations require the native Alacritty
        // frame for the rest of this journal epoch.
        if read.missed || read.has_clear {
            self.clear();
            self.epoch = read.epoch;
            self.failed = true;
            return;
        }
        let (epoch, bytes) = (read.epoch, read.bytes);
        if self.epoch != epoch {
            self.clear();
            self.epoch = epoch;
            self.failed = false;
        }
        if self.failed || epoch == 0 || parent.window().is_none() {
            return;
        }
        if self.surface.is_none() {
            // SAFETY: AppKit main thread; the bridge returns an owned NSView (+1).
            let Some(surface) = (unsafe { Retained::from_raw((api.create)()) }) else {
                self.failed = true;
                eprintln!("Termini: surface creation failed; using Alacritty");
                return;
            };
            surface.setFrame(parent.bounds());
            surface.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            self.surface = Some(surface);
            self.font(font);
            parent.addSubview(self.surface.as_deref().expect("new surface"));
        }
        let surface = self.surface.as_deref().expect("active surface");
        if !bytes.is_empty() {
            // SAFETY: Swift copies the bytes before returning; the view is retained.
            unsafe { (api.feed)(surface, bytes.as_ptr(), bytes.len()) };
            self.offset = read.offset;
        }
    }

    fn clear(&mut self) {
        if let Some(surface) = self.surface.take() {
            surface.removeFromSuperview();
        }
        self.offset = 0;
    }

    pub(super) fn visible(&self, active: bool) {
        if let (Some(api), Some(surface)) = (api(), self.surface.as_deref()) {
            unsafe { (api.visible)(surface, active) };
        }
    }

    pub(super) fn font(&self, font: Option<&super::protocol::Font>) {
        if let (Some(api), Some(surface)) = (api(), self.surface.as_deref()) {
            let size = font.and_then(|font| font.size).unwrap_or_default();
            let family = font
                .and_then(|font| font.family.as_deref())
                .and_then(|family| CString::new(family).ok());
            unsafe {
                (api.font)(
                    surface,
                    family
                        .as_ref()
                        .map_or(std::ptr::null(), |family| family.as_ptr()),
                    size,
                )
            };
        }
    }

    pub(super) fn size(&self) -> Option<(u16, u16, u16, u16)> {
        let (api, surface) = (api()?, self.surface.as_deref()?);
        let mut size = [0u16; 4];
        // SAFETY: result points to four writable u16s; view is retained.
        (unsafe { (api.size)(surface, size.as_mut_ptr()) })
            .then_some((size[0], size[1], size[2], size[3]))
    }
}

impl Drop for Projection {
    fn drop(&mut self) {
        self.clear();
    }
}
