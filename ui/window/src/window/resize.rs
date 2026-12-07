//! Size bounds shared by window projections and their resize controls.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeLimits {
    min: f32,
    max: f32,
}

impl ResizeLimits {
    pub const fn new(min: f32, max: f32) -> Self {
        assert!(min.is_finite() && max.is_finite() && min <= max);
        Self { min, max }
    }

    pub const fn min(self) -> f32 {
        self.min
    }
    pub const fn max(self) -> f32 {
        self.max
    }

    pub fn clamp(self, size: f32) -> f32 {
        size.clamp(self.min, self.max)
    }
}
