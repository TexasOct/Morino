//! Viewer-local geometry in logical points. No decoding or native-node ownership.
const INITIAL_VIEWPORT_FRACTION: f32 = 0.72;
const INITIAL_MAX_SIZE: (f32, f32) = (880.0, 640.0);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scale {
    Initial,
    Fit,
    Exact(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry {
    image: (f32, f32),
    viewport: (f32, f32),
    scale: Scale,
    pan: (f32, f32),
    has_initial: bool,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            image: (1.0, 1.0),
            viewport: (0.0, 0.0),
            scale: Scale::Fit,
            pan: (0.0, 0.0),
            has_initial: false,
        }
    }
}

impl Geometry {
    #[cfg(test)]
    pub(super) fn image(&mut self, width: u32, height: u32) {
        self.image = (width.max(1) as f32, height.max(1) as f32);
        self.has_initial = false;
        self.fit();
    }

    pub(super) fn open(&mut self, width: u32, height: u32) {
        self.image = (width.max(1) as f32, height.max(1) as f32);
        self.has_initial = true;
        self.initial();
    }

    pub(super) fn resize(&mut self, width: f32, height: f32) {
        if width.is_finite() && height.is_finite() {
            self.viewport = (width.max(0.0), height.max(0.0));
            self.clamp_pan();
        }
    }

    fn fit_scale(self) -> f32 {
        if self.viewport.0 <= 0.0 || self.viewport.1 <= 0.0 {
            return 1.0;
        }
        (self.viewport.0 / self.image.0)
            .min(self.viewport.1 / self.image.1)
            .min(1.0)
    }

    fn initial_scale(self) -> f32 {
        if self.viewport.0 <= 0.0 || self.viewport.1 <= 0.0 {
            return 1.0;
        }
        let max_w = (self.viewport.0 * INITIAL_VIEWPORT_FRACTION).min(INITIAL_MAX_SIZE.0);
        let max_h = (self.viewport.1 * INITIAL_VIEWPORT_FRACTION).min(INITIAL_MAX_SIZE.1);
        (max_w / self.image.0).min(max_h / self.image.1).min(1.0)
    }

    pub(super) fn scale(self) -> f32 {
        match self.scale {
            Scale::Initial => self.initial_scale(),
            Scale::Fit => self.fit_scale(),
            Scale::Exact(scale) => scale,
        }
    }

    fn min_scale(self) -> f32 {
        // Even a very large portrait must remain reachable through Initial/Fit.
        if self.has_initial {
            self.initial_scale().min(self.fit_scale()).min(0.05)
        } else {
            self.fit_scale().min(0.05)
        }
    }

    pub(super) fn initial(&mut self) {
        self.scale = Scale::Initial;
        self.pan = (0.0, 0.0);
    }

    #[cfg(test)]
    pub(super) fn fit(&mut self) {
        self.scale = Scale::Fit;
        self.pan = (0.0, 0.0);
    }

    #[cfg(test)]
    pub(super) fn is_fit(self) -> bool {
        self.scale == Scale::Fit
    }

    pub(super) fn actual(&mut self) {
        self.scale = Scale::Exact(1.0);
        self.pan = (0.0, 0.0);
    }

    pub(super) fn can_zoom_in(self) -> bool {
        self.scale() < 8.0 - f32::EPSILON
    }

    pub(super) fn can_zoom_out(self) -> bool {
        self.scale() > self.min_scale() + f32::EPSILON
    }

    pub(super) fn center(self) -> (f32, f32) {
        (self.viewport.0 * 0.5, self.viewport.1 * 0.5)
    }

    pub(super) fn zoom(&mut self, factor: f32, anchor: (f32, f32)) {
        if !factor.is_finite() || factor <= 0.0 || !anchor.0.is_finite() || !anchor.1.is_finite() {
            return;
        }
        let old = self.scale();
        let new = (old * factor).clamp(self.min_scale(), 8.0);
        let center = self.center();
        self.pan = (
            anchor.0 - center.0 - (anchor.0 - center.0 - self.pan.0) * new / old,
            anchor.1 - center.1 - (anchor.1 - center.1 - self.pan.1) * new / old,
        );
        self.scale = Scale::Exact(new);
        self.clamp_pan();
    }

    pub(super) fn offset(self) -> (f32, f32) {
        self.pan
    }

    #[cfg(test)]
    pub(super) fn pan_to(&mut self, offset: (f32, f32)) {
        if offset.0.is_finite() && offset.1.is_finite() {
            self.pan = offset;
            self.clamp_pan();
        }
    }

    #[cfg(test)]
    pub(super) fn can_pan(self) -> bool {
        let size = self.size();
        size.0 > self.viewport.0 || size.1 > self.viewport.1
    }

    pub(super) fn can_drag(self) -> bool {
        self.viewport.0 > 0.0 && self.viewport.1 > 0.0
    }

    pub(super) fn drag_to(&mut self, offset: (f32, f32)) {
        if !offset.0.is_finite() || !offset.1.is_finite() {
            return;
        }
        if self.scale == Scale::Initial {
            self.scale = Scale::Exact(self.initial_scale());
        } else if self.scale == Scale::Fit {
            self.scale = Scale::Exact(self.fit_scale());
        }
        self.pan = offset;
        self.clamp_drag();
    }

    fn clamp_drag(&mut self) {
        let size = self.size();
        let x = ((size.0 - self.viewport.0).abs() * 0.5).max(0.0);
        let y = ((size.1 - self.viewport.1).abs() * 0.5).max(0.0);
        self.pan = (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y));
    }

    fn clamp_pan(&mut self) {
        let size = self.size();
        let x = ((size.0 - self.viewport.0) * 0.5).max(0.0);
        let y = ((size.1 - self.viewport.1) * 0.5).max(0.0);
        self.pan = (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y));
    }

    pub(super) fn size(self) -> (f32, f32) {
        (self.image.0 * self.scale(), self.image.1 * self.scale())
    }

    pub(super) fn origin(self) -> (f32, f32) {
        let size = self.size();
        (
            (self.viewport.0 - size.0) * 0.5 + self.pan.0,
            (self.viewport.1 - size.1) * 0.5 + self.pan.1,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(image: (u32, u32), viewport: (f32, f32)) -> Geometry {
        let mut g = Geometry::default();
        g.image(image.0, image.1);
        g.resize(viewport.0, viewport.1);
        g
    }

    #[test]
    fn fit_centers_landscape_portrait_and_small_images_without_upscaling() {
        let g = geometry((2048, 1024), (800.0, 600.0));
        assert_eq!(g.scale(), 800.0 / 2048.0);
        assert_eq!(g.size(), (800.0, 400.0));
        assert_eq!(g.origin(), (0.0, 100.0));
        let g = geometry((500, 2000), (800.0, 600.0));
        assert_eq!(g.size(), (150.0, 600.0));
        assert_eq!(g.origin(), (325.0, 0.0));
        let g = geometry((100, 50), (800.0, 600.0));
        assert_eq!(g.scale(), 1.0);
        assert_eq!(g.origin(), (350.0, 275.0));
    }

    #[test]
    fn zoom_keeps_pointer_on_same_image_point_until_an_edge_is_reached() {
        let mut g = geometry((1000, 1000), (500.0, 500.0));
        let pointer = (350.0, 300.0);
        let before = (
            (pointer.0 - g.origin().0) / g.scale(),
            (pointer.1 - g.origin().1) / g.scale(),
        );
        g.zoom(2.0, pointer);
        let after = (
            (pointer.0 - g.origin().0) / g.scale(),
            (pointer.1 - g.origin().1) / g.scale(),
        );
        assert_eq!(before, after);
        assert_eq!(g.scale(), 1.0);
        assert_eq!(g.offset(), (-100.0, -50.0));
        assert!(!g.is_fit());
    }

    #[test]
    fn pan_clamps_each_axis_and_fit_and_actual_reset_it() {
        let mut g = geometry((1000, 500), (500.0, 400.0));
        g.actual();
        g.pan_to((9000.0, -9000.0));
        assert_eq!(g.offset(), (250.0, -50.0));
        g.fit();
        assert_eq!(g.offset(), (0.0, 0.0));
        assert!(!g.can_pan());
        g.pan_to((10.0, 10.0));
        assert_eq!(g.offset(), (0.0, 0.0));
        g.actual();
        assert_eq!(g.scale(), 1.0);
        assert_eq!(g.offset(), (0.0, 0.0));
    }

    #[test]
    fn resizing_fit_reflows_but_explicit_scale_survives_and_pan_is_reclamped() {
        let mut g = geometry((1600, 800), (800.0, 600.0));
        g.resize(320.0, 480.0);
        assert_eq!(g.scale(), 0.2);
        assert_eq!(g.origin(), (0.0, 160.0));
        g.actual();
        g.pan_to((500.0, 100.0));
        g.resize(1800.0, 1000.0);
        assert_eq!(g.scale(), 1.0);
        assert_eq!(g.offset(), (0.0, 0.0));
    }

    #[test]
    fn zoom_limits_allow_extreme_portrait_fit_and_reject_invalid_input() {
        let mut g = geometry((512, 32768), (200.0, 200.0));
        let fit = g.scale();
        g.zoom(0.00001, g.center());
        assert_eq!(g.scale(), fit);
        assert!(!g.can_zoom_out());
        g.zoom(1e9, g.center());
        assert_eq!(g.scale(), 8.0);
        assert!(!g.can_zoom_in());
        let previous = g;
        for invalid in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            g.zoom(invalid, g.center());
        }
        g.zoom(1.2, (f32::NAN, 2.0));
        g.resize(f32::INFINITY, 0.0);
        g.pan_to((f32::NAN, 0.0));
        assert_eq!(g, previous);
    }

    #[test]
    fn open_uses_moderate_initial_scale_and_drag_moves_freely_within_overlay() {
        let mut g = Geometry::default();
        g.open(1920, 1080);
        g.resize(1280.0, 900.0);
        // Initial size stays bounded below full viewport edges.
        assert!(g.size().0 <= 880.0 + 0.01 && g.size().1 <= 640.0 + 0.01);
        assert!(g.origin().0 > 100.0 && g.origin().1 > 100.0);

        // Small images are never upscaled on initial open.
        let mut small = Geometry::default();
        small.open(200, 150);
        small.resize(1280.0, 900.0);
        assert_eq!(small.scale(), 1.0);
        assert_eq!(small.size(), (200.0, 150.0));

        // Dragging moves freely inside the overlay even when smaller than viewport.
        small.drag_to((9000.0, -9000.0));
        assert_eq!(small.offset(), (540.0, -375.0));
    }
}
