//! Pure Modern shell geometry. A breakpoint never selects or unmounts a resource.
use octarium_ui_theme::design::{breakpoint, dimension};
use octarium_ui_window::window::resize::ResizeLimits;

pub(super) const NAVIGATION_LIMITS: ResizeLimits =
    ResizeLimits::new(dimension::NAVIGATION_MIN, dimension::NAVIGATION_MAX);
pub(super) const INSPECTOR_LIMITS: ResizeLimits =
    ResizeLimits::new(dimension::INSPECTOR_MIN, dimension::INSPECTOR_MAX);

use crate::nsh::framework::host;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ShellLayout {
    pub(super) compact: bool,
    pub(super) inspector_overlay: bool,
    pub(super) navigation_width: f32,
    pub(super) inspector_width: f32,
    pub(super) inset: f32,
    pub(super) gap: f32,
    pub(super) header_height: f32,
}

pub(super) fn project_layout(width: f32) -> ShellLayout {
    let width = width.max(0.0);
    // Breakpoints follow the window exactly: a step across one must switch the
    // shell on the step that crosses it, never a point later.
    let compact = width <= breakpoint::COMPACT;
    // Widths and insets follow [`host::shell_geometry`]: they have no meaning
    // below a point of their own, and on the AppKit host every fractional step
    // re-renders each consumer of this projection inside a resize round trip
    // the main thread is blocked on. A shell that spans the window (the compact
    // drawer and sheet) keeps the window's own width: its edges are its edges.
    let geometry = host::shell_geometry(width);
    // The compact inspector spans the safe content width as a bottom sheet.
    // The navigation drawer leaves a tappable strip of the scrim exposed.
    let inspector_width = if compact {
        width
    } else if width <= breakpoint::INSPECTOR_OVERLAY {
        dimension::INSPECTOR_OVERLAY_WIDTH.min((width - dimension::CARD_GAP * 2.0).max(0.0))
    } else {
        dimension::inspector_width(geometry)
    };
    ShellLayout {
        compact,
        inspector_overlay: width <= breakpoint::INSPECTOR_OVERLAY,
        navigation_width: if compact {
            width * dimension::COMPACT_NAVIGATION_WIDTH
        } else {
            dimension::navigation_width(geometry)
        },
        inspector_width,
        inset: dimension::pane_inset(geometry),
        gap: if compact {
            0.0
        } else {
            dimension::CANVAS_INSET
        },
        header_height: if compact {
            dimension::WINDOW_HEADER_COMPACT
        } else {
            dimension::WINDOW_HEADER
        },
    }
}

// Paused together with the unmounted Sessions-list component.
// Desktop conversation-list width. The list is optional: it appears only when
// the workspace keeps its `WORKSPACE_MIN` budget after navigation, inspector
// and the shell gaps. Reusing the navigation drawer bounds until a dedicated
// token is justified keeps the list in the same visual rhythm.
// pub(super) fn session_list_width(
// width: f32,
// navigation_width: f32,
// inspector_width: f32,
// inspector_visible: bool,
// ) -> Option<f32> {
// let width = if width.is_finite() {
// width.max(0.0)
// } else {
// 0.0
// };
// if width <= breakpoint::COMPACT {
// return None;
// }
// let inspector = if inspector_visible {
// inspector_width
// } else {
// 0.0
// };
// let gaps = dimension::CARD_GAP * if inspector_visible { 3.0 } else { 2.0 };
// let available = width - navigation_width - inspector - dimension::WORKSPACE_MIN - gaps;
// if available < dimension::NAVIGATION_MIN {
// return None;
// }
// Some(available.min(dimension::navigation_width(width)))
// }

#[derive(Clone, Copy)]
pub(super) enum InspectorWidth {
    Standard,
    Git { split: bool },
}

/// Constrain the live projection, never the user's retained desktop width.
/// The unsized workspace absorbs a smaller window before either drawer does.
pub(super) fn drawer_widths(
    width: f32,
    navigation: Option<f32>,
    inspector: Option<f32>,
    navigation_visible: bool,
    inspector_visible: bool,
    inspector_width: InspectorWidth,
) -> (f32, f32) {
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let base = project_layout(width);
    let wanted = |value: Option<f32>, fallback: f32, limits: ResizeLimits| {
        limits.clamp(value.filter(|value| value.is_finite()).unwrap_or(fallback))
    };
    // Compact screens ignore retained desktop widths: the drawer is a fixed
    // overlay and the detail is the whole window.
    let (mut left, mut right) = if base.compact {
        (base.navigation_width, base.inspector_width)
    } else {
        (
            wanted(navigation, base.navigation_width, NAVIGATION_LIMITS),
            wanted(inspector, base.inspector_width, INSPECTOR_LIMITS),
        )
    };
    if base.compact {
        left = left.min(width);
    } else if navigation_visible {
        left = left.min((width - dimension::WORKSPACE_MIN - base.gap * 2.0).max(0.0));
    }
    if base.inspector_overlay && !base.compact {
        right = right.min((width - base.gap * 2.0).max(0.0));
    } else if inspector_visible && !base.compact {
        let left_docked = if navigation_visible { left } else { 0.0 };
        if let InspectorWidth::Git { split } = inspector_width
            && inspector.is_none()
        {
            right = (host::shell_geometry(width) * dimension::GIT_INSPECTOR_SHARE).clamp(
                dimension::GIT_INSPECTOR_IDEAL_MIN,
                dimension::GIT_INSPECTOR_IDEAL_MAX,
            );
            if split {
                // Reserve room for both leaves only while they share the canvas.
                let split_min = dimension::SPLIT_PANE_MIN * 2.0 + dimension::BORDER;
                let budget = width - left_docked - split_min - base.gap * 3.0;
                right = right.min(budget.max(INSPECTOR_LIMITS.min()));
            }
        }
        let available = (width - dimension::WORKSPACE_MIN - base.gap * 3.0).max(0.0);
        let excess = (left_docked + right - available).max(0.0);
        let left_room = if navigation_visible {
            (left - NAVIGATION_LIMITS.min()).max(0.0)
        } else {
            0.0
        };
        let right_room = (right - INSPECTOR_LIMITS.min()).max(0.0);
        let room = left_room + right_room;
        if room > 0.0 {
            let fraction = (excess / room).min(1.0);
            left -= left_room * fraction;
            right -= right_room * fraction;
        }
    }
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_modern_breakpoints_and_geometry() {
        for width in [
            320.0, 560.0, 561.0, 800.0, 801.0, 900.0, 1080.0, 1081.0, 1250.0, 1600.0,
        ] {
            let layout = project_layout(width);
            assert_eq!(layout.compact, width <= 560.0);
            assert_eq!(layout.inspector_overlay, width <= 800.0);
            assert_eq!(
                layout.gap,
                if width <= 560.0 {
                    0.0
                } else {
                    dimension::CANVAS_INSET
                }
            );
            assert_eq!(
                layout.header_height,
                if layout.compact {
                    dimension::WINDOW_HEADER_COMPACT
                } else {
                    dimension::WINDOW_HEADER
                }
            );
            if width <= 560.0 {
                assert_eq!(
                    layout.navigation_width,
                    width * dimension::COMPACT_NAVIGATION_WIDTH
                );
                assert_eq!(layout.inspector_width, width);
            } else {
                assert!(layout.navigation_width <= 262.5);
                assert!(layout.inspector_width <= 315.0);
                if width <= 800.0 {
                    assert_eq!(layout.inspector_width, 285.0);
                }
            }
        }
    }

    #[test]
    fn git_dock_reserves_split_space_and_honors_saved_and_overlay_widths() {
        let git = InspectorWidth::Git { split: true };
        let (_, right) = drawer_widths(1600.0, None, None, true, true, git);
        assert_eq!(right, dimension::GIT_INSPECTOR_IDEAL_MAX);
        let (left, right) = drawer_widths(1180.0, None, None, true, true, git);
        let full = drawer_widths(
            1180.0,
            None,
            None,
            true,
            true,
            InspectorWidth::Git { split: false },
        )
        .1;
        assert!(full > right);
        assert!(full >= dimension::GIT_INSPECTOR_IDEAL_MIN);
        assert!(
            1180.0 - left - right - 3.0 * dimension::CANVAS_INSET
                >= 2.0 * dimension::SPLIT_PANE_MIN + dimension::BORDER
        );
        assert_eq!(
            drawer_widths(1600.0, None, Some(300.0), true, true, git).1,
            300.0
        );
        assert_eq!(
            drawer_widths(800.0, None, None, true, false, git).1,
            dimension::INSPECTOR_OVERLAY_WIDTH
        );
    }

    #[test]
    fn desired_drawer_widths_survive_shrink_expand_and_leave_reading_space() {
        let desired = (Some(350.0), Some(460.0));
        let narrow = drawer_widths(
            1081.0,
            desired.0,
            desired.1,
            true,
            true,
            InspectorWidth::Standard,
        );
        assert!(1081.0 - narrow.0 - narrow.1 - 18.0 >= dimension::WORKSPACE_MIN - 0.01);
        assert_eq!(
            drawer_widths(
                1600.0,
                desired.0,
                desired.1,
                true,
                true,
                InspectorWidth::Standard
            ),
            (350.0, 460.0)
        );
        assert_eq!(
            drawer_widths(500.0, None, None, true, true, InspectorWidth::Standard),
            (500.0, 500.0)
        );
        assert_eq!(
            drawer_widths(
                f32::NAN,
                Some(f32::INFINITY),
                None,
                true,
                true,
                InspectorWidth::Standard
            ),
            (0.0, 0.0)
        );
    }

    #[test]
    fn left_desktop_drawer_clamps_saved_width_but_compact_ignores_it() {
        assert_eq!(
            drawer_widths(
                1440.0,
                Some(80.0),
                None,
                true,
                false,
                InspectorWidth::Standard
            )
            .0,
            220.0
        );
        assert_eq!(
            drawer_widths(
                500.0,
                Some(80.0),
                None,
                true,
                false,
                InspectorWidth::Standard
            )
            .0,
            500.0
        );
        let left = drawer_widths(
            561.0,
            Some(360.0),
            None,
            true,
            false,
            InspectorWidth::Standard,
        )
        .0;
        assert!(561.0 - left - 12.0 >= dimension::WORKSPACE_MIN);
    }

    #[test]
    fn tiny_measurements_do_not_make_negative_geometry() {
        let layout = project_layout(-1.0);
        assert_eq!(layout.navigation_width, 0.0);
        assert_eq!(layout.inspector_width, 0.0);
    }
}
