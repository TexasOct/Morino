//! Shared UI kit components exported directly from Rust `morino-ui-kit`
//! under `morino-ui-kit/native`.
//!
//! Exporting these primitives directly from Rust eliminates duplicate TSX
//! implementations and ensures desktop and mobile surfaces in both Rust and
//! TSX share one visual and responsive contract.

use nsh_base::{SheetEvent, button as base_button, sheet as base_sheet};
use nsh_core::{
    Color,
    element::{EdgeInsets, ImageSrc, Registry, input, svg},
    prelude::*,
};

use super::{
    BrandLogoTone, ButtonSize, ButtonVariant, CardSurface, IconButtonSize, IconButtonTone,
    IconName, StatusTone, canonical_icon_markup, morino_chrome_mark_svg, morino_mark_svg,
};
use crate::{
    design::{dimension, motion, shape, space, state, typography, weight},
    file_icons,
    style::{self, ColorRole, ModernStyled, SurfaceRole},
};

fn is_touch_compact() -> bool {
    style::is_mobile_layout() || style::is_touch_layout()
}

fn tone_role(tone: StatusTone) -> ColorRole {
    match tone {
        StatusTone::Done => ColorRole::Success,
        StatusTone::Running => ColorRole::Accent,
        StatusTone::Error => ColorRole::Danger,
        StatusTone::Warning => ColorRole::Warning,
        StatusTone::Idle | StatusTone::Muted => ColorRole::Muted,
    }
}

fn tone_dot_opacity(tone: StatusTone) -> f32 {
    match tone {
        StatusTone::Idle => 0.45,
        StatusTone::Muted => 0.35,
        _ => 1.0,
    }
}

fn tone_badge_bg(tone: StatusTone) -> AdaptiveColor {
    match tone {
        StatusTone::Done => style::color(ColorRole::SuccessSurface).into(),
        StatusTone::Running => style::tint(ColorRole::Accent, 0.14).into(),
        StatusTone::Error => style::color(ColorRole::DangerSurface).into(),
        StatusTone::Warning => style::tint(ColorRole::Warning, 0.14).into(),
        StatusTone::Idle | StatusTone::Muted => style::color(ColorRole::Inset).into(),
    }
}

fn tone_badge_border(tone: StatusTone) -> AdaptiveColor {
    match tone {
        StatusTone::Done => style::tint(ColorRole::Success, 0.30).into(),
        StatusTone::Running => style::tint(ColorRole::Accent, 0.30).into(),
        StatusTone::Error => style::tint(ColorRole::Danger, 0.30).into(),
        StatusTone::Warning => style::tint(ColorRole::Warning, 0.30).into(),
        StatusTone::Idle | StatusTone::Muted => style::line_border(),
    }
}

fn icon_svg(name: IconName, size: f32, tint: AdaptiveColor) -> nsh_core::element::Svg {
    svg(move || ImageSrc::svg_markup(canonical_icon_markup(name)))
        .flex_none()
        .w(px(size))
        .h(px(size))
        .overflow_hidden()
        .text_color(tint)
        .accessibility_elements_hidden(true)
}

/// Props for [`Icon`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct IconProps {
    /// Registered semantic icon name.
    pub name: Prop<IconName>,
    /// Square icon size in logical points.
    #[prop(default = 16.0)]
    pub size: Prop<f32>,
    /// Optional tint color override (defaults to the unified icon color).
    pub tint_color: Prop<Option<Color>>,
}

/// Shared Tabler SVG icon rendered natively from `morino-ui-kit`.
#[component]
pub fn Icon(props: IconProps) -> impl IntoElement {
    svg(move || ImageSrc::svg_markup(canonical_icon_markup(props.name.get())))
        .flex_none()
        .w(move || px(props.size.get()))
        .h(move || px(props.size.get()))
        .overflow_hidden()
        .text_color(move || {
            props
                .tint_color
                .get()
                .map(AdaptiveColor::from)
                .unwrap_or_else(|| style::color(ColorRole::Icon).into())
        })
        .accessibility_elements_hidden(true)
}

/// Props for [`BrandLogo`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct BrandLogoProps {
    /// Square brand logo size in logical points.
    #[prop(default = 26.0)]
    pub size: Prop<f32>,
    /// Visual tone (`"brand"` default or `"chrome"` semantic titlebar triad).
    #[prop(default)]
    pub tone: Prop<BrandLogoTone>,
}

/// Adaptive light/dark Morino equilateral triad brand mark.
#[component]
pub fn BrandLogo(props: BrandLogoProps) -> impl IntoElement {
    image(move || match props.tone.get() {
        BrandLogoTone::Brand => ImageSrc::svg_markup(&morino_mark_svg(dark())),
        BrandLogoTone::Chrome => {
            let pair = style::resolved_rgb(ColorRole::IconActive);
            let rgb = if dark() { pair.dark } else { pair.light };
            ImageSrc::svg_markup(&morino_chrome_mark_svg(rgb))
        }
    })
    .flex_none()
    .w(move || px(props.size.get()))
    .h(move || px(props.size.get()))
    .opacity(move || match props.tone.get() {
        BrandLogoTone::Brand => 1.0_f32,
        BrandLogoTone::Chrome => 0.80_f32,
    })
    .overflow_hidden()
    .accessibility_elements_hidden(true)
}

/// Props for [`AgentIcon`].
#[derive(Clone, PartialEq, Props)]
pub struct AgentIconProps {
    /// Agent registry key or alias (for example `"claude-code"`, `"codex"`, `"pi"`).
    pub name: Prop<SharedString>,
    /// Square icon size in logical points.
    #[prop(default = 16.0)]
    pub size: Prop<f32>,
}

/// Official agent brand SVG mark, falling back to the `bot` icon.
/// Monochrome marks resolve `currentColor` to the reactive text color across
/// light/dark modes while multi-color marks preserve their authored fills.
#[component]
pub fn AgentIcon(props: AgentIconProps) -> impl IntoElement {
    svg(move || {
        let name = props.name.get();
        let markup = crate::brand::agent_mark(name.as_str())
            .map(|mark| mark.markup)
            .unwrap_or_else(|| canonical_icon_markup(IconName::Bot));
        ImageSrc::svg_markup(markup)
    })
    .flex_none()
    .w(move || px(props.size.get()))
    .h(move || px(props.size.get()))
    .overflow_hidden()
    .text_color(move || {
        if crate::brand::agent_mark(props.name.get().as_str()).is_some() {
            AdaptiveColor::from(style::color(ColorRole::Text))
        } else {
            AdaptiveColor::from(style::color(ColorRole::Icon))
        }
    })
    .accessibility_elements_hidden(true)
}

/// Props for [`FileIcon`].
#[derive(Clone, PartialEq, Props)]
pub struct FileIconProps {
    /// File name used to look up the Catppuccin icon.
    pub name: Prop<SharedString>,
    /// Square icon size in logical points.
    #[prop(default = 14.0)]
    pub size: Prop<f32>,
}

/// Catppuccin file icon with reactive light/dark flavor.
#[component]
pub fn FileIcon(props: FileIconProps) -> impl IntoElement {
    image(move || file_icons::file_source(&props.name.get()))
        .flex_none()
        .w(move || px(props.size.get()))
        .h(move || px(props.size.get()))
        .overflow_hidden()
        .accessibility_elements_hidden(true)
}

/// Props for [`FolderIcon`].
#[derive(Clone, PartialEq, Props)]
pub struct FolderIconProps {
    /// Folder name used to look up the Catppuccin icon.
    pub name: Prop<SharedString>,
    /// Whether the folder is currently expanded.
    pub expanded: Prop<bool>,
    /// Square icon size in logical points.
    #[prop(default = 14.0)]
    pub size: Prop<f32>,
}

/// Catppuccin folder icon with reactive open/closed and light/dark flavor.
#[component]
pub fn FolderIcon(props: FolderIconProps) -> impl IntoElement {
    image(move || file_icons::folder_source(&props.name.get(), props.expanded.get()))
        .flex_none()
        .w(move || px(props.size.get()))
        .h(move || px(props.size.get()))
        .overflow_hidden()
        .accessibility_elements_hidden(true)
}

/// Props for [`Spinner`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct SpinnerProps {
    /// Icon glyph rotated as a loading spinner.
    #[prop(default)]
    pub name: Prop<IconName>,
    /// Square spinner size in logical points.
    #[prop(default = 16.0)]
    pub size: Prop<f32>,
    /// Optional tint color override (defaults to the unified icon color).
    pub tint_color: Prop<Option<Color>>,
}

/// Smooth GPU-rotated loading spinner honoring reduced motion.
#[component]
pub fn Spinner(props: SpinnerProps) -> impl IntoElement {
    view()
        .flex_none()
        .items_center()
        .justify_center()
        .w(move || px(props.size.get()))
        .h(move || px(props.size.get()))
        .style_when(style::animations_active, |s| s.animate_spin())
        .child(
            svg(move || ImageSrc::svg_markup(canonical_icon_markup(props.name.get())))
                .flex_none()
                .w(move || px(props.size.get()))
                .h(move || px(props.size.get()))
                .overflow_hidden()
                .text_color(move || {
                    props
                        .tint_color
                        .get()
                        .map(AdaptiveColor::from)
                        .unwrap_or_else(|| style::color(ColorRole::Icon).into())
                })
                .accessibility_elements_hidden(true),
        )
}

/// Props for [`StatusDot`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct StatusDotProps {
    /// Semantic status tone.
    pub tone: Prop<StatusTone>,
    /// Dot diameter in logical points.
    #[prop(default = 7.0)]
    pub size: Prop<f32>,
    /// Enable pulsing halo while `tone == "running"`.
    #[prop(default = true)]
    pub pulse: Prop<bool>,
}

/// Small semantic status dot with a concentric circular ripple while running.
#[component]
pub fn StatusDot(props: StatusDotProps) -> impl IntoElement {
    view()
        .relative()
        .flex_none()
        .items_center()
        .justify_center()
        .w(move || px(props.size.get()))
        .h(move || px(props.size.get()))
        .child(when(
            move || props.tone.get() == StatusTone::Running && props.pulse.get(),
            move || {
                view()
                    .absolute()
                    .rounded_full()
                    .border_curve(BorderCurve::Circular)
                    .pointer_events(PointerEvents::None)
                    .w(move || {
                        px(if style::animations_active() {
                            props.size.get()
                        } else {
                            props.size.get() + 4.0
                        })
                    })
                    .h(move || {
                        px(if style::animations_active() {
                            props.size.get()
                        } else {
                            props.size.get() + 4.0
                        })
                    })
                    .bg(style::tint(ColorRole::Accent, 0.22))
                    .style_when(style::animations_active, |s| {
                        s.bg(style::tint(ColorRole::Accent, 0.55)).animation(
                            KeyframeAnimation::new(Keyframes::Ping)
                                .duration(1500.0)
                                .easing([0.0, 0.0, 0.2, 1.0]),
                        )
                    })
            },
        ))
        .child(
            view()
                .flex_none()
                .rounded_full()
                .border_curve(BorderCurve::Circular)
                .w(move || px(props.size.get()))
                .h(move || px(props.size.get()))
                .bg(move || style::color(tone_role(props.tone.get())))
                .opacity(move || tone_dot_opacity(props.tone.get())),
        )
}

/// Props for [`Badge`].
#[derive(Clone, PartialEq, Props)]
pub struct BadgeProps {
    /// Badge text label.
    pub label: Prop<SharedString>,
    /// Semantic tone styling the badge fill, border, and ink.
    #[prop(default)]
    pub tone: Prop<StatusTone>,
    /// Show a leading semantic dot.
    #[prop(default)]
    pub dot: Prop<bool>,
}

/// Compact status pill used in titlebar, sidebar, and inspector headers.
#[component]
pub fn Badge(props: BadgeProps) -> impl IntoElement {
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .rounded_full()
        .border(px(1.0))
        .gap(px(space::XS + 2.0))
        .px(px(10.0))
        .py(px(2.0))
        .bg(move || tone_badge_bg(props.tone.get()))
        .border_color(move || tone_badge_border(props.tone.get()))
        .child(when(
            move || props.dot.get(),
            move || {
                view()
                    .flex_none()
                    .rounded_full()
                    .w(px(dimension::STATUS_DOT))
                    .h(px(dimension::STATUS_DOT))
                    .bg(move || style::color(tone_role(props.tone.get())))
                    .opacity(move || tone_dot_opacity(props.tone.get()))
            },
        ))
        .child(
            text(move || props.label.get().to_string())
                .modern_type(typography::SECONDARY)
                .style_when(is_touch_compact, |s| s.modern_type(typography::MOBILE_META))
                .font_weight(weight::MEDIUM)
                .text_color(move || style::color(tone_role(props.tone.get()))),
        )
}

/// Props for [`Card`].
#[derive(Clone, PartialEq, Props)]
pub struct CardProps {
    /// Surface role (`pane`, `card`, or `inset`).
    #[prop(default)]
    pub surface: Prop<CardSurface>,
    /// Card body children.
    pub children: Prop<Children>,
}

/// Dia surface container matching `ui/kit/src/surface.rs`.
#[component]
pub fn Card(props: CardProps) -> impl IntoElement {
    let canvas_fill = style::surface_fill(SurfaceRole::Canvas);
    let card_fill = style::surface_fill(SurfaceRole::Card);
    let pane_shadows = style::canvas_shadows_reactive();
    let surface = props.surface;
    view()
        .rounded(px(shape::CARD))
        .bg(move || -> AdaptiveColor {
            match surface.get() {
                CardSurface::Pane => canvas_fill(),
                CardSurface::Card => card_fill(),
                CardSurface::Inset => style::color(ColorRole::Inset).into(),
            }
        })
        .style_with(move |s| {
            if surface.get() == CardSurface::Pane && !style::is_mobile_layout() {
                s.shadow(pane_shadows())
            } else {
                s
            }
        })
        .child(props.children)
}

/// Events emitted by [`Button`].
#[derive(Clone, Copy, Debug, PartialEq, Event)]
pub enum ButtonEvent {
    /// The button was pressed.
    Press,
}

/// Props for [`Button`].
#[derive(Clone, PartialEq, Props)]
pub struct ButtonProps {
    /// Visual variant.
    #[prop(default)]
    pub variant: Prop<ButtonVariant>,
    /// Control height scale.
    #[prop(default)]
    pub size: Prop<ButtonSize>,
    /// Disable interaction and dim opacity.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// Mark busy and disable interaction.
    #[prop(default)]
    pub loading: Prop<bool>,
    /// Accessibility selected state.
    #[prop(default)]
    pub selected: Prop<bool>,
    /// Optional accessibility label override.
    pub accessibility_label: Prop<Option<SharedString>>,
    /// Optional text label rendered after children.
    pub label: Prop<Option<SharedString>>,
    /// Optional custom child content (icons, spinners, labels).
    pub children: Prop<Children>,
}

/// Shared responsive Dia pill button wrapping `nsh_base::button`.
#[component]
pub fn Button(props: ButtonProps, cx: Scope<ButtonEvent>) -> impl IntoElement {
    let variant = props.variant;
    let size = props.size;
    let is_disabled = move || props.disabled.get() || props.loading.get();
    let label_text = props.label;

    let btn = base_button()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded_full()
        .disabled(is_disabled)
        .busy(props.loading)
        .selected(props.selected)
        .accessibility_label(move || props.accessibility_label.get().or_else(|| label_text.get()))
        .h(move || {
            let compact = is_touch_compact();
            px(match (compact, size.get()) {
                (false, ButtonSize::Sm) => dimension::DENSE_CONTROL_HEIGHT,
                (false, ButtonSize::Md) => dimension::CONTROL_HEIGHT,
                (false, ButtonSize::Lg) => dimension::MOBILE_DIALOG_ACTION,
                (true, ButtonSize::Sm) => dimension::MOBILE_DIALOG_ACTION,
                (true, ButtonSize::Md) => style::mobile_touch_target(),
                (true, ButtonSize::Lg) => dimension::ANDROID_TOUCH,
            })
        })
        .w(move || {
            if variant.get() == ButtonVariant::Icon {
                let compact = is_touch_compact();
                px(match (compact, size.get()) {
                    (false, ButtonSize::Sm) => dimension::DENSE_CONTROL_HEIGHT,
                    (false, ButtonSize::Md) => dimension::CONTROL_HEIGHT,
                    (false, ButtonSize::Lg) => dimension::MOBILE_DIALOG_ACTION,
                    (true, ButtonSize::Sm) => dimension::MOBILE_DIALOG_ACTION,
                    (true, ButtonSize::Md) => style::mobile_touch_target(),
                    (true, ButtonSize::Lg) => dimension::ANDROID_TOUCH,
                })
                .into()
            } else {
                auto()
            }
        })
        .hit_slop(move || {
            if is_touch_compact() && size.get() == ButtonSize::Sm {
                let pad = ((style::mobile_touch_target() - dimension::MOBILE_DIALOG_ACTION) / 2.0)
                    .ceil()
                    .max(0.0);
                let mut slop = EdgeInsets::default();
                slop.top = Points(pad);
                slop.bottom = Points(pad);
                if variant.get() == ButtonVariant::Icon {
                    slop.left = Points(pad);
                    slop.right = Points(pad);
                }
                slop
            } else {
                EdgeInsets::default()
            }
        })
        .px(move || {
            if variant.get() == ButtonVariant::Icon {
                px(0.0)
            } else {
                let compact = is_touch_compact();
                px(match (compact, size.get()) {
                    (false, ButtonSize::Sm) => 12.0,
                    (false, ButtonSize::Md) => 16.0,
                    (false, ButtonSize::Lg) => 20.0,
                    (true, ButtonSize::Sm) => 16.0,
                    (true, ButtonSize::Md) => 20.0,
                    (true, ButtonSize::Lg) => 24.0,
                })
            }
        })
        .gap(move || {
            px(match size.get() {
                ButtonSize::Sm => 6.0,
                ButtonSize::Md | ButtonSize::Lg => 8.0,
            })
        })
        .bg(move || -> AdaptiveColor {
            match variant.get() {
                ButtonVariant::Primary => style::color(ColorRole::Accent).into(),
                ButtonVariant::Secondary => style::wash_surface(),
                ButtonVariant::Ghost | ButtonVariant::Icon => AdaptiveColor::TRANSPARENT,
                ButtonVariant::Destructive => style::color(ColorRole::Danger).into(),
            }
        })
        .border(move || {
            if variant.get() == ButtonVariant::Secondary {
                px(0.5)
            } else {
                px(0.0)
            }
        })
        .border_color(style::surface_border())
        .hover(move |s| match variant.get() {
            ButtonVariant::Primary => s.bg(style::color(ColorRole::AccentHover)),
            ButtonVariant::Secondary => s.bg(style::hover_surface()),
            ButtonVariant::Ghost | ButtonVariant::Icon => s.bg(style::wash_surface()),
            ButtonVariant::Destructive => s.opacity(0.9),
        })
        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .on_press(move |_: &()| cx.emit(ButtonEvent::Press))
        .child(props.children)
        .child(when(
            move || label_text.with(|v| v.as_deref().is_some_and(|s| !s.is_empty())),
            move || {
                text(move || label_text.get().map(|s| s.to_string()).unwrap_or_default())
                    .modern_type(typography::BODY_SMALL)
                    .style_when(is_touch_compact, |s| s.modern_type(typography::MOBILE_UI))
                    .font_weight(weight::REGULAR)
                    .style_when(
                        move || {
                            matches!(
                                variant.get(),
                                ButtonVariant::Primary
                                    | ButtonVariant::Secondary
                                    | ButtonVariant::Destructive
                            )
                        },
                        |s| s.font_weight(weight::MEDIUM),
                    )
                    .text_color(move || match variant.get() {
                        ButtonVariant::Primary => style::color(ColorRole::OnAccent),
                        ButtonVariant::Destructive => style::color(ColorRole::OnDanger),
                        ButtonVariant::Secondary | ButtonVariant::Ghost => {
                            style::color(ColorRole::Text)
                        }
                        ButtonVariant::Icon => style::color(ColorRole::Muted),
                    })
            },
        ));

    style::press_feedback(btn, motion::PRESS_SCALE)
}

/// Events emitted by [`IconButton`].
#[derive(Clone, Copy, Debug, PartialEq, Event)]
pub enum IconButtonEvent {
    /// The icon button was pressed.
    Press,
}

/// Props for [`IconButton`].
#[derive(Clone, PartialEq, Props)]
pub struct IconButtonProps {
    /// Registered icon name rendered inside the button.
    pub icon: Prop<IconName>,
    /// Accessibility label describing the action.
    pub label: Prop<SharedString>,
    /// Control box size ladder (`sm`, `md`, `lg`).
    #[prop(default)]
    pub size: Prop<IconButtonSize>,
    /// Optional explicit icon glyph size override.
    pub icon_size: Prop<Option<f32>>,
    /// Selected visual state.
    #[prop(default)]
    pub selected: Prop<bool>,
    /// Disable presses and dim opacity.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// Spin the icon glyph continuously while true.
    #[prop(default)]
    pub spinning: Prop<bool>,
    /// Icon tint tone.
    #[prop(default)]
    pub tone: Prop<IconButtonTone>,
}

fn icon_button_box(size: IconButtonSize, compact: bool) -> f32 {
    match (compact, size) {
        (true, IconButtonSize::Sm) => dimension::MOBILE_ICON_BUTTON_SM,
        (true, IconButtonSize::Md) => dimension::MOBILE_ICON_BUTTON_MD,
        (true, IconButtonSize::Lg) => dimension::MOBILE_ICON_BUTTON_LG,
        (false, IconButtonSize::Sm) => dimension::ICON_BUTTON_SM,
        (false, IconButtonSize::Md) => dimension::ICON_BUTTON_MD,
        (false, IconButtonSize::Lg) => dimension::ICON_BUTTON_LG,
    }
}

fn icon_button_glyph(size: IconButtonSize, compact: bool) -> f32 {
    match (compact, size) {
        (true, IconButtonSize::Sm) => dimension::MOBILE_ICON_SM,
        (true, IconButtonSize::Md) => dimension::MOBILE_ICON_MD,
        (true, IconButtonSize::Lg) => dimension::MOBILE_ICON_LG,
        (false, IconButtonSize::Sm) => dimension::ICON_SM,
        (false, IconButtonSize::Md) => dimension::ICON_MD,
        (false, IconButtonSize::Lg) => dimension::ICON_LG,
    }
}

/// Unified responsive icon button backed directly by `ui/kit` design metrics.
#[component]
pub fn IconButton(props: IconButtonProps, cx: Scope<IconButtonEvent>) -> impl IntoElement {
    let size = props.size;
    let icon_size = props.icon_size;
    let selected = props.selected;
    let tone = props.tone;
    let spinning = props.spinning;

    let btn = base_button()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_full()
        .disabled(props.disabled)
        .selected(selected)
        .accessibility_label(move || Some(props.label.get()))
        .w(move || px(icon_button_box(size.get(), is_touch_compact())))
        .h(move || px(icon_button_box(size.get(), is_touch_compact())))
        .hit_slop(move || {
            if !is_touch_compact() {
                return EdgeInsets::default();
            }
            let box_px = icon_button_box(size.get(), true);
            let pad = ((style::mobile_touch_target() - box_px) / 2.0)
                .ceil()
                .max(0.0);
            EdgeInsets::all(Points(pad))
        })
        .bg(move || -> AdaptiveColor {
            if selected.get() {
                style::color(ColorRole::SelectedRow).into()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(move |s| {
            if selected.get() {
                s.bg(style::color(ColorRole::SelectedRow))
            } else {
                s.bg(style::hover_surface())
            }
        })
        .disabled_style(|s| s.opacity(0.4))
        .on_press(move |_: &()| cx.emit(IconButtonEvent::Press))
        .child(
            svg(move || ImageSrc::svg_markup(canonical_icon_markup(props.icon.get())))
                .flex_none()
                .w(move || {
                    px(icon_size
                        .get()
                        .unwrap_or_else(|| icon_button_glyph(size.get(), is_touch_compact())))
                })
                .h(move || {
                    px(icon_size
                        .get()
                        .unwrap_or_else(|| icon_button_glyph(size.get(), is_touch_compact())))
                })
                .overflow_hidden()
                .text_color(move || match tone.get() {
                    IconButtonTone::Danger => style::color(ColorRole::Danger),
                    IconButtonTone::Default => style::color(ColorRole::IconActive),
                    IconButtonTone::Muted if selected.get() => style::color(ColorRole::IconActive),
                    IconButtonTone::Muted => style::color(ColorRole::Icon),
                })
                .style_when(
                    move || spinning.get() && style::animations_active(),
                    |s| s.animate_spin(),
                )
                .accessibility_elements_hidden(true),
        );

    style::press_feedback(btn, motion::ICON_PRESS_SCALE)
}

/// Events emitted by [`ListRow`].
#[derive(Clone, Copy, Debug, PartialEq, Event)]
pub enum ListRowEvent {
    /// The row was pressed.
    Press,
}

/// Props for [`ListRow`].
#[derive(Clone, PartialEq, Props)]
pub struct ListRowProps {
    /// Primary row title.
    pub title: Prop<SharedString>,
    /// Optional secondary subtitle line.
    pub subtitle: Prop<Option<SharedString>>,
    /// Optional leading slot element (icon, avatar, status dot).
    pub leading: Prop<Option<Slot>>,
    /// Optional trailing slot element (check, badge, chevron).
    pub trailing: Prop<Option<Slot>>,
    /// Mark row as selected.
    #[prop(default)]
    pub selected: Prop<bool>,
    /// Disable interaction and dim opacity.
    #[prop(default)]
    pub disabled: Prop<bool>,
}

/// Unified responsive selectable row for action sheets, popovers, and lists.
#[component]
pub fn ListRow(props: ListRowProps, cx: Scope<ListRowEvent>) -> impl IntoElement {
    let selected = props.selected;
    let subtitle = props.subtitle;

    let btn = base_button()
        .w_full()
        .flex_row()
        .items_center()
        .disabled(props.disabled)
        .selected(selected)
        .min_h(move || px(if is_touch_compact() { 54.0 } else { 34.0 }))
        .gap(move || px(if is_touch_compact() { 12.0 } else { 10.0 }))
        .adaptive_rounded(9.0, shape::MOBILE_ROW)
        .style_when(is_touch_compact, |s| {
            s.border_curve(style::mobile_border_curve())
        })
        .px(move || px(if is_touch_compact() { space::LG } else { 10.0 }))
        .py(move || px(if is_touch_compact() { 10.0 } else { 6.0 }))
        .bg(move || -> AdaptiveColor {
            if selected.get() {
                style::color(ColorRole::SelectedRow).into()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .border(move || if selected.get() { px(0.5) } else { px(0.0) })
        .border_color(style::surface_border())
        .hover(move |s| {
            if selected.get() {
                s.bg(style::color(ColorRole::SelectedRow))
            } else {
                s.bg(style::hover_surface())
            }
        })
        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .on_press(move |_: &()| cx.emit(ListRowEvent::Press))
        .child(when(
            move || props.leading.with(Option::is_some),
            move || {
                view()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(props.leading.place(|c| c))
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .gap(px(space::XXS))
                .child(
                    text(move || props.title.get().to_string())
                        .modern_type(typography::MENU)
                        .style_when(is_touch_compact, |s| s.modern_type(typography::MOBILE_UI))
                        .font_weight(weight::REGULAR)
                        .style_when(move || selected.get(), |s| s.font_weight(weight::STRONG))
                        .text_color(style::color(ColorRole::Text))
                        .number_of_lines(1),
                )
                .child(when(
                    move || subtitle.with(|v| v.as_deref().is_some_and(|s| !s.is_empty())),
                    move || {
                        text(move || subtitle.get().map(|s| s.to_string()).unwrap_or_default())
                            .modern_type(typography::WORKSPACE_METADATA)
                            .style_when(is_touch_compact, |s| {
                                s.modern_type(typography::MOBILE_META)
                            })
                            .text_color(style::color(ColorRole::Muted))
                            .number_of_lines(1)
                    },
                )),
        )
        .child(when(
            move || props.trailing.with(Option::is_some),
            move || {
                view()
                    .flex_none()
                    .flex_row()
                    .items_center()
                    .gap(px(space::SM))
                    .child(props.trailing.place(|c| c))
            },
        ));

    style::press_feedback(btn, motion::ROW_PRESS_SCALE)
}

/// Events emitted by [`ActionSheet`].
#[derive(Clone, Copy, Debug, PartialEq, Event)]
pub enum ActionSheetEvent {
    /// The sheet requested dismissal (close button, backdrop, Escape, back, or swipe).
    Close,
    /// The leading back button was pressed to return to a previous sheet.
    Back,
    /// The sheet finished its exit transition and unmounted its native modal.
    Dismissed,
}

/// Props for [`ActionSheet`].
#[derive(Clone, PartialEq, Props)]
pub struct ActionSheetProps {
    /// Whether the sheet is currently presented.
    pub open: Prop<bool>,
    /// Sheet header title.
    pub title: Prop<SharedString>,
    /// Show a leading circular back button in the sheet header.
    #[prop(default)]
    pub show_back: Prop<bool>,
    /// Accessibility label for the back button.
    pub back_label: Prop<Option<SharedString>>,
    /// Accessibility label for the close circle button.
    pub close_label: Prop<Option<SharedString>>,
    /// Optional sticky footer slot rendered below the scrolling content.
    pub footer: Prop<Option<Slot>>,
    /// Whether the sheet body wraps children in a vertical scroll container;
    /// disable for compact action lists.
    #[prop(default = true)]
    pub scrollable: Prop<bool>,
    /// Sheet body children (mounted lazily when the sheet opens).
    #[prop(lazy)]
    pub children: Prop<Children>,
}

/// Reusable mobile bottom-to-top action sheet matching the native Model Sheet geometry.
#[component]
pub fn ActionSheet(props: ActionSheetProps, cx: Scope<ActionSheetEvent>) -> impl IntoElement {
    let show_back = props.show_back;
    let back_label = props.back_label;
    let close_label = props.close_label;
    let footer = props.footer;
    let scrollable = props.scrollable;
    let children = props.children;
    let has_footer = move || footer.with(Option::is_some);
    let body_content = move || {
        view()
            .flex_col()
            .w_full()
            .px(px(space::MOBILE_PAGE_X))
            .pt(px(space::XS))
            .pb(move || {
                px(if has_footer() {
                    12.0
                } else {
                    (safe_area().bottom.0 + 12.0).max(20.0)
                })
            })
            .gap(px(space::SM))
            .child(children)
    };

    base_sheet()
        .open(move || Some(props.open.get()))
        .side(Placement::Bottom)
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(true)
        .grabber(true)
        .grabber_style(|s| {
            s.w_full()
                .pt(px(8.0))
                .pb(px(2.0))
                .items_center()
                .justify_center()
        })
        .grabber_content(
            view()
                .w(px(dimension::MOBILE_SHEET_HANDLE_WIDTH))
                .h(px(dimension::MOBILE_SHEET_HANDLE_HEIGHT))
                .rounded_full()
                .bg(style::line_border())
                .accessibility_elements_hidden(true),
        )
        .backdrop_style(|s| s.bg(style::modal_scrim()))
        .popup_style(|s| {
            let platform_os = nsh_core::prelude::os();
            let major = nsh_core::prelude::os_version().0;
            let is_ios_glass = platform_os == nsh_core::platform::Os::Ios && major >= 26;
            let is_ios_legacy = platform_os == nsh_core::platform::Os::Ios && major < 26;
            let is_android_glass = platform_os == nsh_core::platform::Os::Android && major >= 33;

            let s = s
                .flex_col()
                .w_full()
                .max_h(percentage(0.82))
                .rounded_t(px(shape::MOBILE_SHEET))
                .rounded_b(px(0.0))
                .border_curve(style::mobile_border_curve())
                .overflow_hidden();

            if is_ios_glass {
                // Keep iOS 26+ sheets bare native Liquid Glass with no outer
                // blur shadow (avoids extra clip/mask recomputation while sliding).
                s.bg(AdaptiveColor::TRANSPARENT)
                    .border_t(px(0.0))
                    .glass_effect(nsh_core::GlassEffect::Regular)
                    .backdrop_blur(px(20.0))
            } else if is_ios_legacy {
                s.bg(style::glass_overlay_color(
                    style::GlassOverlayToken::Fallback,
                ))
                .backdrop_blur(px(20.0))
                .border_t(px(0.5))
                .border_color(style::line_border())
            } else if is_android_glass {
                let android_tint = style::glass_overlay_color(style::GlassOverlayToken::DialogTint);
                s.glass_effect(nsh_core::GlassEffect::Regular)
                    .glass_tint_color(move || Some(android_tint()))
                    .bg(style::glass_overlay_color(
                        style::GlassOverlayToken::DialogFill,
                    ))
                    .backdrop_blur(px(20.0))
                    .border_t(px(0.5))
                    .border_color(style::line_border())
            } else {
                let vibrant = style::vibrancy_active();
                let solid = {
                    let vibrant = vibrant.clone();
                    move || !vibrant()
                };
                s.bg(style::glass_dialog_fill_or_solid())
                    .style_when(solid, |s| {
                        s.border_t(px(0.5)).border_color(style::line_border())
                    })
                    .style_when(vibrant, |s| {
                        s.glass_effect(nsh_core::GlassEffect::Regular)
                            .glass_tint_color(style::glass_overlay_tint(
                                style::GlassOverlayToken::DialogTint,
                            ))
                            .backdrop_blur(px(24.0))
                    })
            }
        })
        .accessibility_label(move || Some(props.title.get()))
        .on_open_change(move |event: &SheetEvent| {
            if let SheetEvent::OpenChange(false, _) = event {
                cx.emit(ActionSheetEvent::Close);
            }
        })
        .on_close(move || {
            cx.emit(ActionSheetEvent::Dismissed);
        })
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .justify_between()
                .gap(px(space::SM))
                .px(px(space::MOBILE_PAGE_X))
                .pt(px(6.0))
                .pb(px(10.0))
                .child(when(
                    move || show_back.get(),
                    move || {
                        style::press_feedback(
                            base_button()
                                .test_id("action-sheet-back")
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .border_curve(BorderCurve::Circular)
                                .w(px(32.0))
                                .h(px(32.0))
                                .hit_slop(EdgeInsets::all(Points(6.0)))
                                .bg(style::wash_surface())
                                .hover(|s| s.bg(style::hover_surface()))
                                .accessibility_label(move || {
                                    Some(
                                        back_label
                                            .get()
                                            .unwrap_or_else(|| SharedString::from("Back")),
                                    )
                                })
                                .on_press(move |_: &()| cx.emit(ActionSheetEvent::Back))
                                .child(icon_svg(
                                    IconName::ChevronLeft,
                                    dimension::MOBILE_ICON_MD,
                                    style::color(ColorRole::Muted).into(),
                                )),
                            motion::ICON_PRESS_SCALE,
                        )
                    },
                ))
                .child(
                    text(move || props.title.get().to_string())
                        .flex_1()
                        .min_w(px(0.0))
                        .modern_type(typography::MOBILE_BAR_TITLE)
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::Text))
                        .number_of_lines(1),
                )
                .child(style::press_feedback(
                    base_button()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_curve(BorderCurve::Circular)
                        .w(px(32.0))
                        .h(px(32.0))
                        .hit_slop(EdgeInsets::all(Points(6.0)))
                        .bg(style::wash_surface())
                        .hover(|s| s.bg(style::hover_surface()))
                        .accessibility_label(move || {
                            Some(
                                close_label
                                    .get()
                                    .unwrap_or_else(|| SharedString::from("Close")),
                            )
                        })
                        .on_press(move |_: &()| cx.emit(ActionSheetEvent::Close))
                        .child(icon_svg(
                            IconName::Close,
                            dimension::MOBILE_ICON_MD,
                            style::color(ColorRole::Muted).into(),
                        )),
                    motion::ICON_PRESS_SCALE,
                )),
        )
        .child(
            when(
                move || scrollable.get(),
                move || {
                    scroll()
                        .w_full()
                        .min_w(px(0.0))
                        .flex_shrink_1()
                        .max_h(move || px((window().height.0 * 0.62).max(180.0)))
                        .scrollbar(false)
                        .child(body_content())
                },
            )
            .otherwise(body_content),
        )
        .child(when(has_footer, move || {
            view()
                .flex_none()
                .border_t(px(1.0))
                .border_color(style::line_border())
                .px(px(space::MOBILE_PAGE_X))
                .pt(px(10.0))
                .pb(move || px((safe_area().bottom.0 + 8.0).max(16.0)))
                .child(footer.place(|c| c))
        }))
}

/// Events emitted by [`Field`].
#[derive(Clone, Debug, PartialEq, Event)]
pub enum FieldEvent {
    /// Text value changed.
    Change(String),
    /// Submit key pressed inside the field.
    Submit,
}

/// Props for [`Field`].
#[derive(Clone, PartialEq, Props)]
pub struct FieldProps {
    /// Optional caption displayed above the input.
    pub label: Prop<Option<SharedString>>,
    /// Controlled input text value.
    pub value: Prop<SharedString>,
    /// Optional placeholder hint.
    pub placeholder: Prop<Option<SharedString>>,
    /// Optional validation error message (takes precedence over `help`).
    pub error: Prop<Option<SharedString>>,
    /// Optional supporting help message.
    pub help: Prop<Option<SharedString>>,
    /// Optional accessibility label override.
    pub accessibility_label: Prop<Option<SharedString>>,
}

/// Labeled text input field with help and error copy.
#[component]
pub fn Field(props: FieldProps, cx: Scope<FieldEvent>) -> impl IntoElement {
    let label = props.label;
    let error = props.error;
    let help = props.help;
    let placeholder = props.placeholder;
    let has_error = move || error.with(|e| e.as_deref().is_some_and(|s| !s.is_empty()));
    let has_note = move || {
        error.with(|e| e.as_deref().is_some_and(|s| !s.is_empty()))
            || help.with(|h| h.as_deref().is_some_and(|s| !s.is_empty()))
    };

    view()
        .flex_col()
        .gap(px(space::XS))
        .child(when(
            move || label.with(|v| v.as_deref().is_some_and(|s| !s.is_empty())),
            move || {
                text(move || label.get().map(|s| s.to_string()).unwrap_or_default())
                    .modern_type(typography::SMALL)
                    .font_weight(weight::MEDIUM)
                    .text_color(style::color(ColorRole::Text))
            },
        ))
        .child(
            input()
                .value(move || props.value.get().to_string())
                .placeholder(move || placeholder.get().map(|s| s.to_string()).unwrap_or_default())
                .label(move || {
                    props
                        .accessibility_label
                        .get()
                        .or_else(|| label.get())
                        .or_else(|| placeholder.get())
                        .map(|s| s.to_string())
                        .unwrap_or_default()
                })
                .h(move || {
                    px(if is_touch_compact() {
                        style::mobile_touch_target()
                    } else {
                        dimension::CONTROL_HEIGHT
                    })
                })
                .px(px(10.0))
                .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
                .style_when(is_touch_compact, |s| {
                    s.border_curve(style::mobile_border_curve())
                })
                .border(px(1.0))
                .border_color(move || -> AdaptiveColor {
                    if has_error() {
                        style::color(ColorRole::Danger).into()
                    } else {
                        style::color(ColorRole::InputBorder).into()
                    }
                })
                .bg(style::color(ColorRole::Composer))
                .text_color(style::color(ColorRole::Text))
                .selection_color(style::text_selection_hsla)
                .placeholder_color(crate::input::placeholder_quiet)
                .modern_type(typography::BODY_SMALL)
                .style_when(is_touch_compact, |s| s.modern_type(typography::MOBILE_UI))
                .on_change(move |value: &str| cx.emit(FieldEvent::Change(value.to_owned())))
                .on_submit(move |_: &str| cx.emit(FieldEvent::Submit)),
        )
        .child(when(has_note, move || {
            text(move || {
                if let Some(err) = error.get().filter(|s| !s.is_empty()) {
                    err.to_string()
                } else {
                    help.get().map(|s| s.to_string()).unwrap_or_default()
                }
            })
            .modern_type(typography::SECONDARY)
            .text_color(move || {
                if has_error() {
                    style::color(ColorRole::Danger)
                } else {
                    style::color(ColorRole::Muted)
                }
            })
        }))
}

/// Props for [`ProgressRing`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct ProgressRingProps {
    /// Fill fraction in `0.0..=1.0`, or `None` for an empty/indeterminate ring.
    pub ratio: Prop<Option<f64>>,
    /// Square ring diameter in logical points.
    #[prop(default = 17.0)]
    pub size: Prop<f32>,
    /// Semantic color tone (`idle`/`running` -> Accent, `warning` -> Warning, `error` -> Danger).
    #[prop(default = StatusTone::Running)]
    pub tone: Prop<StatusTone>,
}

/// Shared circular progress ring rendered natively from `morino-ui-kit`.
#[component]
pub fn ProgressRing(props: ProgressRingProps) -> impl IntoElement {
    let ratio = props.ratio;
    let size = props.size;
    let tone = props.tone;
    crate::style::progress_ring(
        move || ratio.get(),
        size.get_untracked(),
        move || match tone.get() {
            StatusTone::Error => ColorRole::Danger,
            StatusTone::Warning => ColorRole::Warning,
            _ => ColorRole::Accent,
        },
    )
    .w(move || px(size.get()))
    .h(move || px(size.get()))
}

/// Props for [`WaveDots`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct WaveDotsProps {
    /// Diameter of each wave dot in logical points.
    #[prop(default = 4.0)]
    pub dot_size: Prop<f32>,
    /// Total vertical bounce track height in logical points.
    #[prop(default = 14.0)]
    pub track_height: Prop<f32>,
    /// Whether the wave animation is active.
    #[prop(default = true)]
    pub active: Prop<bool>,
}

/// Shared three-dot wave activity indicator rendered natively from `morino-ui-kit`.
#[component]
pub fn WaveDots(props: WaveDotsProps) -> impl IntoElement {
    let active = props.active;
    crate::style::wave_dots(
        props.dot_size.get_untracked(),
        props.track_height.get_untracked(),
        move || active.get(),
    )
    .accessibility_elements_hidden(true)
}

/// Events emitted by [`Switch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Event)]
pub enum SwitchEvent {
    /// Requested checked state after user activation.
    Change(bool),
}

/// Props for [`Switch`].
#[derive(Clone, PartialEq, Props)]
pub struct SwitchProps {
    /// Controlled on/off state.
    pub checked: Prop<bool>,
    /// Whether the switch ignores interaction.
    #[prop(default = false)]
    pub disabled: Prop<bool>,
    /// Accessibility label describing the toggled setting.
    pub accessibility_label: Prop<Option<SharedString>>,
}

/// Shared native pill toggle switch wrapping `nsh_base::switch()` and Morino tokens.
#[component]
pub fn Switch(props: SwitchProps, cx: Scope<SwitchEvent>) -> impl IntoElement {
    let checked = props.checked;
    let disabled = props.disabled;
    let label = props.accessibility_label;
    nsh_base::switch()
        .checked(move || checked.get())
        .disabled(move || disabled.get())
        .accessibility_label(move || label.get())
        .hit_slop(EdgeInsets::all(Points(4.0)))
        .style_when(move || !disabled.get(), |s| s.cursor_pointer())
        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .track_class("w-9 h-5 rounded-full p-0.5")
        .track_style(move |s| {
            s.bg(move || {
                style::color(if checked.get() {
                    ColorRole::Accent
                } else {
                    ColorRole::ComposerBorder
                })
            })
            .style_when(
                || !reduce_motion(),
                |s| {
                    s.transition_colors()
                        .duration(motion::FEEDBACK_MS)
                        .ease_out()
                },
            )
        })
        .thumb_class(move || {
            Some(SharedString::from(if reduce_motion() {
                "w-4 h-4 rounded-full checked:translate-x-4"
            } else {
                "w-4 h-4 rounded-full checked:translate-x-4 origin-left checked:origin-right active:scale-x-115"
            }))
        })
        .thumb_style(move |s| {
            s.bg(move || {
                style::color(if checked.get() {
                    ColorRole::OnAccent
                } else {
                    ColorRole::ControlThumb
                })
            })
            .shadow(style::selected_row_shadows())
            .style_when(
                || !reduce_motion(),
                |s| {
                    s.transition_transform()
                        .duration(motion::FEEDBACK_MS)
                        .ease_bezier(0.22, 1.0, 0.36, 1.0)
                },
            )
        })
        .on_change(move |next: &bool| cx.emit(SwitchEvent::Change(*next)))
}

pub(crate) fn register(registry: &mut Registry) {
    registry
        .register::<Icon>()
        .register::<AgentIcon>()
        .register::<BrandLogo>()
        .register::<FileIcon>()
        .register::<FolderIcon>()
        .register::<ProgressRing>()
        .register::<Spinner>()
        .register::<StatusDot>()
        .register::<Badge>()
        .register::<Card>()
        .register::<Button>()
        .register::<IconButton>()
        .register::<ListRow>()
        .register::<ActionSheet>()
        .register::<Field>()
        .register::<Switch>()
        .register::<WaveDots>();
}
