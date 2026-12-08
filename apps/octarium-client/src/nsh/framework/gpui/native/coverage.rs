//! GPUI's native attachment must decline covered points itself: declining only
//! in its child would make NSView::hitTest return the attachment instead.
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

use objc2::{
    ClassType, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ClassBuilder, Sel},
    sel,
};
use objc2_app_kit::{NSColor, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};

type Rect = [f32; 4];
type Clip = [f32; 5];
#[derive(Clone, PartialEq)]
struct Regions {
    input_blocked: bool,
    holes: Vec<Rect>,
    clips: Vec<Clip>,
}
thread_local! {
    static REGIONS: RefCell<HashMap<usize, Regions>> = RefCell::default();
    static VISUAL_SIZES: RefCell<HashMap<usize, [f32; 2]>> = RefCell::default();
}

// GPUI Fast uses one rectangular surface bound as an input barrier, even
// where AppKit hitTest: declines. Submit a zero-area input anchor to GPUI while
// this app-owned attachment expands its visual frame. Native ancestry remains
// registered, preserving AppKit's real responder and press/drag/up capture.
unsafe extern "C-unwind" fn set_frame(this: *mut NSView, _sel: Sel, mut frame: NSRect) {
    let this = unsafe { &*this };
    let size = VISUAL_SIZES.with(|sizes| {
        sizes
            .borrow()
            .get(&(this as *const NSView as usize))
            .copied()
    });
    if frame.size.width == 0.
        && frame.size.height == 0.
        && let Some(size) = size
    {
        let parent_flipped = unsafe { this.superview() }.is_some_and(|parent| parent.isFlipped());
        if !parent_flipped {
            frame.origin.y -= f64::from(size[1]);
        }
        frame.size = NSSize::new(f64::from(size[0]), f64::from(size[1]));
    }
    // SAFETY: identical NSView ABI, no added storage or responder overrides.
    unsafe {
        let _: () = msg_send![super(this, NSView::class()), setFrame: frame];
    }
}

fn in_clip(x: f32, y: f32, r: Clip) -> bool {
    if x < r[0] || y < r[1] || x >= r[0] + r[2] || y >= r[1] + r[3] {
        return false;
    }
    let radius = r[4].max(0.).min(r[2] / 2.).min(r[3] / 2.);
    let dx = x - x.clamp(r[0] + radius, r[0] + r[2] - radius);
    let dy = y - y.clamp(r[1] + radius, r[1] + r[3] - radius);
    dx * dx + dy * dy <= radius * radius
}

unsafe extern "C-unwind" fn hit_test(this: *mut NSView, _sel: Sel, point: NSPoint) -> *mut NSView {
    // SAFETY: Objective-C dispatch supplies a live NSView on the main thread.
    let this = unsafe { &*this };
    let local = this.convertPoint_fromView(point, unsafe { this.superview() }.as_deref());
    let bounds = this.bounds();
    let x = (local.x - bounds.origin.x) as f32;
    let y = if this.isFlipped() {
        local.y - bounds.origin.y
    } else {
        bounds.origin.y + bounds.size.height - local.y
    } as f32;
    let covered = REGIONS.with(|all| {
        all.borrow()
            .get(&(this as *const NSView as usize))
            .is_some_and(|regions| {
                regions.input_blocked
                    || regions
                        .holes
                        .iter()
                        .any(|r| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3])
                    || regions.clips.iter().any(|r| !in_clip(x, y, *r))
            })
    });
    if covered {
        return std::ptr::null_mut();
    }
    // SAFETY: the only override is the ABI-compatible NSView hitTest: method.
    unsafe { msg_send![super(this, NSView::class()), hitTest: point] }
}

fn attachment_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new(c"OctariumGpuiCoveredAttachment", NSView::class())
            .expect("unique attachment class");
        // SAFETY: no ivars, identical instance size and NSView method ABIs.
        unsafe {
            class.add_method(
                sel!(hitTest:),
                hit_test as unsafe extern "C-unwind" fn(*mut NSView, Sel, NSPoint) -> *mut NSView,
            );
            class.add_method(
                sel!(setFrame:),
                set_frame as unsafe extern "C-unwind" fn(*mut NSView, Sel, NSRect),
            );
        }
        class.register()
    })
}

pub(crate) struct Coverage {
    parent: Retained<NSView>,
    layout: Option<([f32; 2], Regions)>,
    active: bool,
}
impl Coverage {
    pub(crate) fn new(parent: Retained<NSView>) -> Self {
        // This narrowly targets the plain attachment allocated by the pinned
        // GPUI macOS backend, never an input view or an arbitrary subclass.
        assert_eq!(
            parent.class(),
            NSView::class(),
            "unsupported GPUI native attachment class"
        );
        let class = attachment_class();
        assert_eq!(class.instance_size(), NSView::class().instance_size());
        // SAFETY: main-thread owned NSView, no added ivars, subclass only; no
        // concurrent class mutation or responder/IME method replacement.
        let previous = unsafe { AnyObject::set_class(&parent, class) };
        assert_eq!(previous, NSView::class());
        Self {
            parent,
            layout: None,
            active: false,
        }
    }

    pub(crate) fn set_visual_size(&self, size: [f32; 2]) {
        assert!(size.iter().all(|v| v.is_finite() && *v > 0.));
        let previous = VISUAL_SIZES.with(|sizes| {
            sizes
                .borrow_mut()
                .insert(Retained::as_ptr(&self.parent) as usize, size)
        });
        if previous.is_some_and(|old| old != size) {
            // ManagedPlatformSurface deduplicates the unchanged zero-sized
            // anchor on a size-only resize. Resize the visual frame ourselves,
            // retaining its top-left in the parent's coordinate system.
            let mut frame = self.parent.frame();
            let parent_flipped =
                unsafe { self.parent.superview() }.is_some_and(|parent| parent.isFlipped());
            if !parent_flipped {
                frame.origin.y += frame.size.height - f64::from(size[1]);
            }
            frame.size = NSSize::new(f64::from(size[0]), f64::from(size[1]));
            self.parent.setFrame(frame);
        }
    }

    /// Keep NSH's surface-wide mouse handler outside the native input area.
    /// This changes hit eligibility only; AppKit still dispatches original events.
    pub(crate) fn input_rects(&self) -> Vec<Rect> {
        let Some((size, regions)) = self.layout.as_ref().filter(|_| self.active) else {
            return Vec::new();
        };
        if regions.input_blocked {
            return Vec::new();
        }
        let mut rects = visible_rects(*size, &regions.holes);
        for &clip in &regions.clips {
            rects = rects
                .into_iter()
                .flat_map(|r| intersect_clip(r, clip))
                .collect();
        }
        rects
    }

    pub(crate) fn update(
        &mut self,
        size: [f32; 2],
        holes: &[Rect],
        clips: &[Clip],
        input_blocked: bool,
    ) {
        let regions = Regions {
            input_blocked,
            holes: holes
                .iter()
                .copied()
                .filter(|r| r.iter().all(|v| v.is_finite()) && r[2] > 0. && r[3] > 0.)
                .collect(),
            clips: clips.to_vec(),
        };
        let old = self.layout.as_ref();
        if old.is_some_and(|(old_size, old_regions)| *old_size == size && *old_regions == regions) {
            return;
        }
        let paint_changed = old.is_none_or(|(old_size, old_regions)| {
            *old_size != size
                || old_regions.holes != regions.holes
                || old_regions.clips != regions.clips
        });
        self.layout = Some((size, regions));
        if self.active {
            self.apply_layout(paint_changed);
        }
    }

    /// The caller hides the attachment before parking and restores coverage
    /// before showing it. Keep the latest layout even when no mask is mounted.
    pub(crate) fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active {
            self.apply_layout(true);
        } else {
            REGIONS.with(|all| {
                all.borrow_mut()
                    .remove(&(Retained::as_ptr(&self.parent) as usize));
            });
            self.apply_mask(None);
        }
    }

    fn apply_layout(&self, paint_changed: bool) {
        let Some((size, regions)) = &self.layout else {
            return;
        };
        REGIONS.with(|all| {
            all.borrow_mut()
                .insert(Retained::as_ptr(&self.parent) as usize, regions.clone());
        });
        // Regional holes/clips drive both paint and hit testing. A modal
        // additionally blocks all native input without erasing background paint.
        if paint_changed {
            self.apply_mask(Some((*size, regions)));
        }
    }

    fn apply_mask(&self, layout: Option<([f32; 2], &Regions)>) {
        octarium_ui_terminal::perf::count(if layout.is_some() {
            octarium_ui_terminal::perf::Counter::MaskRebuild
        } else {
            octarium_ui_terminal::perf::Counter::MaskClear
        });
        let layer: Option<Retained<AnyObject>> = unsafe { msg_send![&*self.parent, layer] };
        if let Some(layer) = layer {
            unsafe {
                let transaction =
                    AnyClass::get(c"CATransaction").expect("AppKit loaded QuartzCore");
                let _: () = msg_send![transaction, begin];
                let _: () = msg_send![transaction, setDisableActions: true];
                // GPUI's layer already clips to the attachment's bounds.
                // Keep partial or rounded clips, which change the visible area.
                let mask_geometry = layout.filter(|(size, regions)| {
                    !regions.holes.is_empty()
                        || regions.clips.iter().any(|r| !clip_covers_slot(*size, *r))
                });
                if let Some((size, regions)) = mask_geometry {
                    let class = AnyClass::get(c"CALayer").expect("AppKit loaded QuartzCore");
                    let mask: Retained<AnyObject> = msg_send![class, new];
                    let _: () = msg_send![&*mask, setFrame: NSRect::new(NSPoint::new(0.,0.), NSSize::new(f64::from(size[0]), f64::from(size[1])))];
                    let color = NSColor::blackColor().CGColor();
                    for r in visible_rects(size, &regions.holes) {
                        let tile: Retained<AnyObject> = msg_send![class, new];
                        let y = if self.parent.isFlipped() {
                            r[1]
                        } else {
                            size[1] - r[1] - r[3]
                        };
                        let _: () = msg_send![&*tile, setFrame: NSRect::new(NSPoint::new(f64::from(r[0]),f64::from(y)), NSSize::new(f64::from(r[2]),f64::from(r[3])))];
                        let _: () = msg_send![&*tile, setBackgroundColor: &*color];
                        let _: () = msg_send![&*mask, addSublayer: &*tile];
                    }
                    // Intersect the visible pieces with each real ancestor
                    // viewport. Rounded geometry is shared with hit testing.
                    let mut tail = mask.clone();
                    for r in regions
                        .clips
                        .iter()
                        .filter(|r| !clip_covers_slot(size, **r))
                    {
                        let clip: Retained<AnyObject> = msg_send![class, new];
                        let _: () = msg_send![&*clip, setFrame: NSRect::new(NSPoint::new(0.,0.), NSSize::new(f64::from(size[0]), f64::from(size[1])))];
                        if r[2] > 0. && r[3] > 0. {
                            let tile: Retained<AnyObject> = msg_send![class, new];
                            let y = if self.parent.isFlipped() {
                                r[1]
                            } else {
                                size[1] - r[1] - r[3]
                            };
                            let _: () = msg_send![&*tile, setFrame: NSRect::new(NSPoint::new(f64::from(r[0]), f64::from(y)), NSSize::new(f64::from(r[2]), f64::from(r[3])))];
                            let _: () = msg_send![&*tile, setBackgroundColor: &*color];
                            let radius = r[4].max(0.).min(r[2] / 2.).min(r[3] / 2.);
                            let _: () = msg_send![&*tile, setCornerRadius: f64::from(radius)];
                            let _: () = msg_send![&*clip, addSublayer: &*tile];
                        }
                        let _: () = msg_send![&*tail, setMask: &*clip];
                        tail = clip;
                    }
                    let _: () = msg_send![&*layer, setMask: &*mask];
                } else {
                    let _: () = msg_send![&*layer, setMask: std::ptr::null::<AnyObject>()];
                }
                let _: () = msg_send![transaction, commit];
            }
        }
    }
}
impl Drop for Coverage {
    fn drop(&mut self) {
        self.set_active(false);
        let address = Retained::as_ptr(&self.parent) as usize;
        VISUAL_SIZES.with(|sizes| {
            sizes.borrow_mut().remove(&address);
        });
    }
}

fn clip_covers_slot([width, height]: [f32; 2], [x, y, w, h, radius]: Clip) -> bool {
    radius == 0. && x <= 0. && y <= 0. && x + w >= width && y + h >= height
}

fn intersect_clip(rect: Rect, clip: Clip) -> Vec<Rect> {
    let left = rect[0].max(clip[0]);
    let top = rect[1].max(clip[1]);
    let right = (rect[0] + rect[2]).min(clip[0] + clip[2]);
    let bottom = (rect[1] + rect[3]).min(clip[1] + clip[3]);
    if left >= right || top >= bottom {
        return Vec::new();
    }
    let radius = clip[4].max(0.).min(clip[2] / 2.).min(clip[3] / 2.);
    if radius == 0. {
        return vec![[left, top, right - left, bottom - top]];
    }
    // GPUI hitboxes are rectangular: inscribe strips in rounded corners,
    // rather than blocking UI exposed outside the actual native clip.
    let mut result = Vec::new();
    let mut y = top;
    while y < bottom {
        let end = if y < clip[1] + radius {
            (y + 1.).min(clip[1] + radius).min(bottom)
        } else if y < clip[1] + clip[3] - radius {
            (clip[1] + clip[3] - radius).min(bottom)
        } else {
            (y + 1.).min(bottom)
        };
        let distance = if y < clip[1] + radius {
            clip[1] + radius - y
        } else if end > clip[1] + clip[3] - radius {
            end - (clip[1] + clip[3] - radius)
        } else {
            0.
        };
        let inset = radius - (radius * radius - distance * distance).max(0.).sqrt();
        let x = left.max(clip[0] + inset);
        let end_x = right.min(clip[0] + clip[2] - inset);
        if x < end_x {
            result.push([x, y, end_x - x, end - y]);
        }
        y = end;
    }
    result
}

fn visible_rects(size: [f32; 2], holes: &[Rect]) -> Vec<Rect> {
    let mut visible = vec![[0., 0., size[0], size[1]]];
    for h in holes {
        let mut next = Vec::new();
        for r in visible {
            let x = r[0].max(h[0]);
            let y = r[1].max(h[1]);
            let right = (r[0] + r[2]).min(h[0] + h[2]);
            let bottom = (r[1] + r[3]).min(h[1] + h[3]);
            if x >= right || y >= bottom {
                next.push(r);
                continue;
            }
            for piece in [
                [r[0], r[1], r[2], y - r[1]],
                [r[0], bottom, r[2], r[1] + r[3] - bottom],
                [r[0], y, x - r[0], bottom - y],
                [right, y, r[0] + r[2] - right, bottom - y],
            ] {
                if piece[2] > 0. && piece[3] > 0. {
                    next.push(piece);
                }
            }
        }
        visible = next;
    }
    visible
}
