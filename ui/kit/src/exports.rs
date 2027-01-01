//! Design tokens, material policy, component variant enums, product icon
//! registry, and native UI components exported directly to TypeScript as
//! `morino-ui-kit/native`.

mod components;

use morino_domain::settings::appearance::ThemePreset;
use nsh_core::{element::Registry, prelude::*};

use crate::design::{
    self, breakpoint, dimension, material, motion, preset_palette, shape, surface, typography,
};

/// Theme preset identifiers matching `morino_domain::settings::appearance::ThemePreset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum ThemePresetId {
    /// Neutral monochrome original palette.
    #[prop(rename = "original")]
    Original,
    /// Blue accent palette.
    #[prop(rename = "blue")]
    Blue,
    /// Indigo accent palette.
    #[prop(rename = "indigo")]
    Indigo,
    /// Violet accent palette.
    #[prop(rename = "violet")]
    Violet,
    /// Rose accent palette.
    #[prop(rename = "rose")]
    Rose,
    /// Amber accent palette.
    #[prop(rename = "amber")]
    Amber,
    /// Green accent palette.
    #[prop(rename = "green")]
    Green,
}

/// Appearance mode preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum AppearanceMode {
    /// Follow operating-system light/dark mode.
    #[prop(rename = "system")]
    System,
    /// Force light appearance.
    #[prop(rename = "light")]
    Light,
    /// Force dark appearance.
    #[prop(rename = "dark")]
    Dark,
}

/// Desktop material host adapter kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum MaterialHost {
    /// macOS AppKit runner with native BehindWindow HUD vibrancy.
    #[prop(rename = "appkit")]
    Appkit,
    /// GPUI runner with compositor blur backdrop.
    #[prop(rename = "gpui")]
    Gpui,
    /// Hosts without native translucent backdrop support.
    #[prop(rename = "other")]
    Other,
}

/// Window presentation mode used to gate material translucency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum MaterialWindowMode {
    /// Standard resizable window.
    #[prop(rename = "normal")]
    Normal,
    /// Maximized/zoomed window.
    #[prop(rename = "maximized")]
    Maximized,
    /// Native fullscreen space.
    #[prop(rename = "fullScreen")]
    FullScreen,
    /// Unreported or transitional mode.
    #[prop(rename = "unknown")]
    Unknown,
}

/// Semantic tone for status dots and badges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum StatusTone {
    /// Idle neutral state.
    #[prop(rename = "idle")]
    Idle,
    /// Active running work.
    #[prop(rename = "running")]
    Running,
    /// Completed successfully.
    #[prop(rename = "done")]
    Done,
    /// Error or failure state.
    #[prop(rename = "error")]
    Error,
    /// Warning or degraded state.
    #[prop(rename = "warning")]
    Warning,
    /// Subdued muted state.
    #[default]
    #[prop(rename = "muted")]
    Muted,
}

/// Visual variants supported by the shared `Button` component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum ButtonVariant {
    /// High-emphasis primary action.
    #[prop(rename = "primary")]
    Primary,
    /// Standard bordered secondary action.
    #[default]
    #[prop(rename = "secondary")]
    Secondary,
    /// Transparent hover-revealed action.
    #[prop(rename = "ghost")]
    Ghost,
    /// Destructive action (delete/remove).
    #[prop(rename = "destructive")]
    Destructive,
    /// Square icon-only action.
    #[prop(rename = "icon")]
    Icon,
}

/// Size scale supported by the shared `Button` component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum ButtonSize {
    /// Compact 28pt control height (40pt on mobile).
    #[prop(rename = "sm")]
    Sm,
    /// Default 32pt control height (44/48pt touch target on mobile).
    #[default]
    #[prop(rename = "md")]
    Md,
    /// Large 40pt CTA control height (48pt on mobile).
    #[prop(rename = "lg")]
    Lg,
}

/// Size scale supported by the shared `IconButton` component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum IconButtonSize {
    /// Compact icon button.
    #[prop(rename = "sm")]
    Sm,
    /// Default icon button.
    #[default]
    #[prop(rename = "md")]
    Md,
    /// Large header icon button.
    #[prop(rename = "lg")]
    Lg,
}

/// Visual tint tone supported by the shared `IconButton` component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum IconButtonTone {
    /// Primary foreground ink.
    #[prop(rename = "default")]
    Default,
    /// Subdued muted ink.
    #[default]
    #[prop(rename = "muted")]
    Muted,
    /// Destructive warning ink.
    #[prop(rename = "danger")]
    Danger,
}

/// Visual tone supported by the shared `BrandLogo` component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum BrandLogoTone {
    /// High-contrast neutral brand mark (empty states, mobile headers).
    #[default]
    #[prop(rename = "brand")]
    Brand,
    /// Semantic chrome triad tinted to `ColorRole::IconActive` with 3-tier
    /// alpha layering (1.0 / 0.65 / 0.38) and front-peak cutout mask, at 0.80 opacity.
    #[prop(rename = "chrome")]
    Chrome,
}

/// Surface role supported by the shared `Card` container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum CardSurface {
    /// Primary pane reading surface.
    #[prop(rename = "pane")]
    Pane,
    /// Elevated card surface.
    #[default]
    #[prop(rename = "card")]
    Card,
    /// Recessed inset surface.
    #[prop(rename = "inset")]
    Inset,
}

/// Semantic icon names supported by the shared Rust icon registry (including aliases).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PropEnum)]
pub enum IconName {
    /// Alert circle icon.
    #[prop(rename = "alert-circle")]
    AlertCircle,
    /// Archive box icon.
    #[prop(rename = "archive")]
    Archive,
    /// Arrow left icon.
    #[prop(rename = "arrow-left")]
    ArrowLeft,
    /// Arrow up icon.
    #[prop(rename = "arrow-up")]
    ArrowUp,
    /// Bell notification icon.
    #[prop(rename = "bell")]
    Bell,
    /// Robot / agent icon.
    #[prop(rename = "bot")]
    Bot,
    /// Brain icon.
    #[prop(rename = "brain")]
    Brain,
    /// Checkmark icon.
    #[prop(rename = "check")]
    Check,
    /// Arrows maximize icon.
    #[prop(rename = "arrows-maximize")]
    ArrowsMaximize,
    /// Browser compass icon.
    #[prop(rename = "browser")]
    Browser,
    /// Chevron down icon.
    #[prop(rename = "chevron-down")]
    ChevronDown,
    /// Chevron left icon.
    #[prop(rename = "chevron-left")]
    ChevronLeft,
    /// Chevron right icon.
    #[prop(rename = "chevron-right")]
    ChevronRight,
    /// Close (`x`) icon.
    #[prop(rename = "close")]
    Close,
    /// Circle X error icon.
    #[prop(rename = "circle-x")]
    CircleX,
    /// Two-column split icon.
    #[prop(rename = "columns-2")]
    Columns2,
    /// Overflow ellipsis icon.
    #[prop(rename = "ellipsis")]
    Ellipsis,
    /// External link icon.
    #[prop(rename = "external-link")]
    ExternalLink,
    /// Dashboard layout icon.
    #[prop(rename = "layout-dashboard")]
    LayoutDashboard,
    /// Link / pairing icon.
    #[prop(rename = "link")]
    Link,
    /// Spinner circle icon.
    #[default]
    #[prop(rename = "loader-circle")]
    LoaderCircle,
    /// Maximize icon.
    #[prop(rename = "maximize")]
    Maximize,
    /// Message square icon.
    #[prop(rename = "message-square")]
    MessageSquare,
    /// Minimize icon.
    #[prop(rename = "minimize")]
    Minimize,
    /// Minus icon.
    #[prop(rename = "minus")]
    Minus,
    /// Open right panel icon.
    #[prop(rename = "panel-right-open")]
    PanelRightOpen,
    /// Refresh clockwise icon.
    #[prop(rename = "refresh-cw")]
    RefreshCw,
    /// Replace icon.
    #[prop(rename = "replace")]
    Replace,
    /// Two-row split icon.
    #[prop(rename = "rows-2")]
    Rows2,
    /// Copy clipboard icon.
    #[prop(rename = "copy")]
    Copy,
    /// Enter / return arrow icon.
    #[prop(rename = "corner-down-left")]
    CornerDownLeft,
    /// Dots alias for `ellipsis`.
    #[prop(rename = "dots")]
    Dots,
    /// Files browser icon.
    #[prop(rename = "files")]
    Files,
    /// Closed folder icon.
    #[prop(rename = "folder")]
    Folder,
    /// Open folder icon.
    #[prop(rename = "folder-open")]
    FolderOpen,
    /// Add folder icon.
    #[prop(rename = "folder-plus")]
    FolderPlus,
    /// Git icon.
    #[prop(rename = "git")]
    Git,
    /// Git branch icon.
    #[prop(rename = "git-branch")]
    GitBranch,
    /// Globe / browser icon.
    #[prop(rename = "globe")]
    Globe,
    /// Inbox icon.
    #[prop(rename = "inbox")]
    Inbox,
    /// Info circle alias for `info`.
    #[prop(rename = "info-circle")]
    InfoCircle,
    /// Photo / image icon.
    #[prop(rename = "image")]
    Image,
    /// List icon.
    #[prop(rename = "list")]
    List,
    /// Message alias for `message-square`.
    #[prop(rename = "message")]
    Message,
    /// Moon / dark mode icon.
    #[prop(rename = "moon")]
    Moon,
    /// Palette / theme icon.
    #[prop(rename = "palette")]
    Palette,
    /// Left sidebar icon.
    #[prop(rename = "panel-left")]
    PanelLeft,
    /// Filled left sidebar icon (open state).
    #[prop(rename = "panel-left-fill")]
    PanelLeftFill,
    /// Right sidebar icon.
    #[prop(rename = "panel-right")]
    PanelRight,
    /// Filled right sidebar icon (open state).
    #[prop(rename = "panel-right-fill")]
    PanelRightFill,
    /// Paperclip attachment icon.
    #[prop(rename = "paperclip")]
    Paperclip,
    /// Plus icon.
    #[prop(rename = "plus")]
    Plus,
    /// Refresh alias for `refresh-cw`.
    #[prop(rename = "refresh")]
    Refresh,
    /// Search magnifying glass icon.
    #[prop(rename = "search")]
    Search,
    /// Server / host icon.
    #[prop(rename = "server")]
    Server,
    /// Settings gear icon.
    #[prop(rename = "settings")]
    Settings,
    /// Adjustments sliders icon.
    #[prop(rename = "settings-2")]
    Settings2,
    /// Framed terminal icon.
    #[prop(rename = "square-terminal")]
    SquareTerminal,
    /// Stack alias for `layers`.
    #[prop(rename = "stack")]
    Stack,
    /// Sun / light mode icon.
    #[prop(rename = "sun")]
    Sun,
    /// Case-sensitive search toggle icon.
    #[prop(rename = "case-sensitive")]
    CaseSensitive,
    /// Circle check icon.
    #[prop(rename = "circle-check")]
    CircleCheck,
    /// Code brackets icon.
    #[prop(rename = "code")]
    Code,
    /// Vertical grip drag handle icon.
    #[prop(rename = "grip-vertical")]
    GripVertical,
    /// Information icon.
    #[prop(rename = "info")]
    Info,
    /// Key / auth icon.
    #[prop(rename = "key")]
    Key,
    /// Keyboard icon.
    #[prop(rename = "keyboard")]
    Keyboard,
    /// Undo icon.
    #[prop(rename = "undo-2")]
    Undo2,
    /// Unlink / disconnect icon.
    #[prop(rename = "unlink")]
    Unlink,
    /// Git worktree fork icon.
    #[prop(rename = "worktree")]
    Worktree,
    /// Circle gauge meter icon.
    #[prop(rename = "circle-gauge")]
    CircleGauge,
    /// Large circle check alias for `circle-check`.
    #[prop(rename = "circle-check-big")]
    CircleCheckBig,
    /// Warning triangle icon.
    #[prop(rename = "triangle-alert")]
    TriangleAlert,
    /// Edit pencil icon.
    #[prop(rename = "pencil")]
    Pencil,
    /// Delete trash icon.
    #[prop(rename = "trash")]
    Trash,
    /// Terminal alias for `square-terminal`.
    #[prop(rename = "terminal")]
    Terminal,
    /// Arrow down icon.
    #[prop(rename = "arrow-down")]
    ArrowDown,
    /// Arrow right icon.
    #[prop(rename = "arrow-right")]
    ArrowRight,
    /// Calendar icon.
    #[prop(rename = "calendar")]
    Calendar,
    /// Chevron up icon.
    #[prop(rename = "chevron-up")]
    ChevronUp,
    /// Up-down selector icon.
    #[prop(rename = "chevrons-up-down")]
    ChevronsUpDown,
    /// Clock icon.
    #[prop(rename = "clock")]
    Clock,
    /// Cloud / remote icon.
    #[prop(rename = "cloud")]
    Cloud,
    /// Single file icon.
    #[prop(rename = "file")]
    File,
    /// Text file icon.
    #[prop(rename = "file-text")]
    FileText,
    /// Collapse all icon.
    #[prop(rename = "fold")]
    Fold,
    /// All branches git icon.
    #[prop(rename = "git-all")]
    GitAll,
    /// Git commit icon.
    #[prop(rename = "git-commit")]
    GitCommit,
    /// Stacked layers icon.
    #[prop(rename = "layers")]
    Layers,
    /// Close left panel icon.
    #[prop(rename = "panel-left-close")]
    PanelLeftClose,
    /// Open left panel icon.
    #[prop(rename = "panel-left-open")]
    PanelLeftOpen,
    /// Close right panel icon.
    #[prop(rename = "panel-right-close")]
    PanelRightClose,
    /// Shield / security icon.
    #[prop(rename = "shield")]
    Shield,
    /// Signal bars icon.
    #[prop(rename = "signal")]
    Signal,
    /// Space icon.
    #[prop(rename = "space")]
    Space,
    /// Git tag icon.
    #[prop(rename = "tag")]
    Tag,
    /// Tailscale brand grid icon.
    #[prop(rename = "tailscale")]
    Tailscale,
    /// Expand all icon.
    #[prop(rename = "unfold")]
    Unfold,
    /// User / author icon.
    #[prop(rename = "user")]
    User,
    /// Wi-Fi / LAN icon.
    #[prop(rename = "wifi")]
    Wifi,
    /// Window close control icon.
    #[prop(rename = "window-close")]
    WindowClose,
    /// Window maximize control icon.
    #[prop(rename = "window-maximize")]
    WindowMaximize,
    /// Window minimize control icon.
    #[prop(rename = "window-minimize")]
    WindowMinimize,
    /// Window restore control icon.
    #[prop(rename = "window-restore")]
    WindowRestore,
    /// Wrap text icon.
    #[prop(rename = "wrap-text")]
    WrapText,
}

/// Metadata for one theme preset swatch row.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ThemePresetMeta {
    /// Stable preset identifier.
    pub id: ThemePresetId,
    /// English fallback display label.
    pub label: String,
    /// Localization catalog key.
    pub label_key: String,
    /// Swatch fill hex in light mode.
    pub swatch_light: String,
    /// Swatch fill hex in dark mode.
    pub swatch_dark: String,
    /// Swatch checkmark ink hex in light mode.
    pub swatch_ink_light: String,
    /// Swatch checkmark ink hex in dark mode.
    pub swatch_ink_dark: String,
}

/// Logical size and line-height metric for one typography role.
#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub struct TypeMetric {
    /// Font size in logical points.
    pub size: f32,
    /// Line height in logical points.
    pub line_height: f32,
}

/// Layout geometry and breakpoint constants mirrored from `ui/kit/src/design.rs`.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct LayoutTokens {
    /// Desktop window header height.
    pub window_header_height: f32,
    /// Titlebar icon button extent.
    pub titlebar_action: f32,
    /// Top tab strip chip height.
    pub titlebar_tab_height: f32,
    /// Titlebar `+` button height.
    pub titlebar_add_height: f32,
    /// Pane header bar height.
    pub pane_header_height: f32,
    /// Default docked sidebar width.
    pub sidebar_width: f32,
    /// Minimum sidebar width.
    pub sidebar_min_width: f32,
    /// Maximum sidebar width.
    pub sidebar_max_width: f32,
    /// Default right drawer width.
    pub drawer_width: f32,
    /// Gap between tiling pane cards.
    pub card_gap: f32,
    /// Phone layout breakpoint.
    pub phone_breakpoint: f32,
    /// Compact layout breakpoint.
    pub compact_breakpoint: f32,
    /// Single-pane fold breakpoint.
    pub single_pane_breakpoint: f32,
    /// Right inspector overlay breakpoint.
    pub inspector_overlay_breakpoint: f32,
    /// Right drawer docked threshold.
    pub drawer_dock_threshold: f32,
    /// Sidebar overlay breakpoint.
    pub sidebar_overlay_breakpoint: f32,
    /// Dense layout breakpoint.
    pub dense_breakpoint: f32,
    /// Short window height breakpoint.
    pub short_height_breakpoint: f32,
    /// Mobile short viewport breakpoint.
    pub mobile_short_height_breakpoint: f32,
    /// Default mobile header height.
    pub mobile_header_height: f32,
    /// Typing-mode mobile header height.
    pub mobile_header_typing_height: f32,
    /// Short-height mobile header height.
    pub mobile_header_short_height: f32,
    /// Top split-group capsule height.
    pub top_split_group_height: f32,
    /// Top split segment height.
    pub top_split_segment_height: f32,
    /// Maximum top split segment width.
    pub top_split_segment_max_width: f32,
    /// Native traffic-light button diameter.
    pub window_control_size: f32,
    /// Pane card corner radius.
    pub pane_radius: f32,
    /// Standard control corner radius.
    pub control_radius: f32,
    /// Segmented control track corner radius.
    pub segmented_track_radius: f32,
    /// Picker search field corner radius.
    pub picker_search_radius: f32,
    /// Card container corner radius.
    pub card_radius: f32,
    /// Composer container corner radius.
    pub composer_radius: f32,
    /// Outer canvas inset padding.
    pub canvas_inset: f32,
    /// Maximum standalone top tab width.
    pub top_tab_max: f32,
    /// Top tab leading icon size.
    pub top_tab_icon: f32,
    /// Top split separator line height.
    pub top_split_sep_height: f32,
    /// Minimum pane tab width.
    pub tab_min: f32,
    /// Maximum pane tab width.
    pub tab_max: f32,
    /// Horizontal tab padding.
    pub tab_inset_x: f32,
    /// Gap between tab elements.
    pub tab_gap: f32,
    /// Tab close button hit extent.
    pub tab_close_target: f32,
    /// Tab close glyph size.
    pub tab_close_icon: f32,
    /// Tab close button edge inset.
    pub tab_close_inset: f32,
    /// Titlebar action padding.
    pub titlebar_action_padding: f32,
    /// Standard control height.
    pub control_height: f32,
    /// Composer circular action button extent.
    pub composer_action: f32,
    /// Minimum project row height in sidebar.
    pub project_row_min: f32,
    /// Minimum workspace row height in sidebar.
    pub workspace_row_min: f32,
    /// Horizontal sidebar row inset.
    pub sidebar_row_inset_x: f32,
    /// Vertical sidebar row inset.
    pub sidebar_row_inset_y: f32,
    /// Workspace indent inside a project group.
    pub workspace_indent: f32,
    /// Vertical gap between sidebar project groups.
    pub sidebar_group_gap: f32,
    /// Fixed leading slot reserved for workspace status dots.
    pub sidebar_status_slot: f32,
    /// Horizontal sidebar footer inset.
    pub sidebar_footer_inset_x: f32,
    /// Vertical sidebar footer inset.
    pub sidebar_footer_inset_y: f32,
    /// Sidebar footer icon button extent.
    pub sidebar_footer_button: f32,
    /// Top scrolling fade distance for borderless reading streams under a pane header.
    pub reading_fade_top: f32,
    /// Bottom scrolling fade distance for reading streams above a floating composer.
    pub reading_fade_bottom: f32,
}

/// Shared corner radius tokens.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ShapeTokens {
    /// Tab chip corner radius.
    pub tab: f32,
    /// Tab close hover target radius.
    pub tab_close: f32,
    /// Picker option highlight radius.
    pub picker_option: f32,
    /// Pane card corner radius.
    pub pane: f32,
    /// Generic card corner radius.
    pub card: f32,
    /// Input field corner radius.
    pub input: f32,
    /// Sidebar workspace row radius.
    pub workspace_row: f32,
    /// Standard control radius.
    pub control: f32,
    /// Inline chip radius.
    pub inline: f32,
}

/// Bundled font families, default CSS stacks, and base sizes exported from `ui/kit`.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct FontTokens {
    /// Bundled UI Latin variable font family name (`Inter Variable`).
    pub ui_latin: String,
    /// Bundled UI and CJK fallback variable font family name (`Noto Sans SC`).
    pub ui_cjk: String,
    /// Bundled default monospace font family name (`Maple Mono NL CN`).
    pub mono_primary: String,
    /// Bundled 1-cell Nerd Font icon monospace family name (`Hack Nerd Font Mono`).
    pub nerd_mono: String,
    /// Default cross-platform CSS UI font-family stack.
    pub ui_stack: String,
    /// Default cross-platform CSS monospace font-family stack.
    pub mono_stack: String,
    /// Base UI font size in points.
    pub ui_size: f32,
    /// Base code and editor font size in points.
    pub code_size: f32,
    /// Base terminal font size in points.
    pub terminal_size: f32,
}

/// Shared typography size/line-height table.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct TypographyTokens {
    /// Default UI label metric.
    pub ui: TypeMetric,
    /// Primary reading body metric.
    pub body: TypeMetric,
    /// Section heading metric.
    pub heading: TypeMetric,
    /// Secondary caption metric.
    pub secondary: TypeMetric,
    /// Titlebar breadcrumb metric.
    pub breadcrumb: TypeMetric,
    /// Tab title metric.
    pub tab: TypeMetric,
    /// Sidebar workspace row metric.
    pub workspace: TypeMetric,
    /// Sidebar project title metric.
    pub project_title: TypeMetric,
    /// Sidebar workspace metadata metric.
    pub workspace_metadata: TypeMetric,
    /// Sidebar footer label metric.
    pub sidebar_footer: TypeMetric,
    /// Search input metric.
    pub search_field: TypeMetric,
    /// Picker option label metric.
    pub picker_option: TypeMetric,
    /// Menu row label metric.
    pub menu: TypeMetric,
    /// Small utility text metric.
    pub small: TypeMetric,
    /// Small body copy metric.
    pub body_small: TypeMetric,
    /// Mobile metadata metric.
    pub mobile_meta: TypeMetric,
    /// Segmented control label metric.
    pub segmented: TypeMetric,
    /// Caption label metric.
    pub caption: TypeMetric,
    /// Micro label metric.
    pub micro: TypeMetric,
    /// Display title metric.
    pub display: TypeMetric,
    /// Mobile reading body metric.
    pub mobile_body: TypeMetric,
    /// Mobile navigation / sheet bar title metric.
    pub mobile_bar_title: TypeMetric,
    /// Mobile UI label metric.
    pub mobile_ui: TypeMetric,
}

/// Translucent alpha percentages for semantic surfaces.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct SurfaceTokens {
    /// Subtle wash alpha percentage.
    pub wash: f32,
    /// Tile surface alpha percentage.
    pub tile: f32,
    /// Border hairline alpha percentage.
    pub line: f32,
    /// Raised surface alpha percentage.
    pub raised: f32,
    /// Row/control hover alpha percentage.
    pub hover: f32,
    /// Ghost button hover alpha percentage.
    pub ghost_hover: f32,
    /// Selected accent tint alpha percentage.
    pub accent_selected: f32,
}

/// Shared motion timings, spring parameters, and distances.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct MotionTokens {
    /// Fast press/state feedback duration in ms.
    pub feedback_ms: f32,
    /// Standard short transition duration in ms.
    pub fast_ms: f32,
    /// Popup enter duration in ms.
    pub popup_enter_ms: f32,
    /// Popup exit duration in ms.
    pub popup_exit_ms: f32,
    /// Popup travel distance in points.
    pub popup_travel: f32,
    /// Dialog enter duration in ms.
    pub dialog_enter_ms: f32,
    /// Dialog initial vertical offset in points.
    pub dialog_enter_y: f32,
    /// Dialog initial scale.
    pub dialog_enter_scale: f32,
    /// Button active press scale.
    pub press_scale: f32,
    /// Icon button active press scale.
    pub icon_press_scale: f32,
    /// List row active press scale.
    pub row_press_scale: f32,
    /// Switch thumb horizontal stretch on press.
    pub switch_press_stretch: f32,
    /// Narrow overlay drawer enter duration in ms.
    pub overlay_drawer_enter_ms: f32,
    /// Docked drawer enter duration in ms.
    pub drawer_enter_ms: f32,
    /// Docked drawer exit duration in ms.
    pub drawer_exit_ms: f32,
    /// Tab indicator spring settle duration in ms.
    pub tab_indicator_ms: f32,
    /// Tab indicator damping ratio.
    pub tab_indicator_damping: f32,
    /// Tab content slide distance in points.
    pub tab_content_slide: f32,
    /// Drag follow spring stiffness.
    pub drag_follow_stiffness: f32,
    /// Drag follow spring damping.
    pub drag_follow_damping: f32,
    /// Drag lift scale spring stiffness.
    pub drag_scale_stiffness: f32,
    /// Drag lift scale spring damping.
    pub drag_scale_damping: f32,
    /// Drag tilt spring stiffness.
    pub drag_tilt_stiffness: f32,
    /// Drag tilt spring damping.
    pub drag_tilt_damping: f32,
    /// Drag card initial lift scale.
    pub drag_lift_scale: f32,
    /// Maximum X-axis drag tilt in degrees.
    pub drag_tilt_x_limit: f32,
    /// Maximum Y-axis drag tilt in degrees.
    pub drag_tilt_y_limit: f32,
    /// Maximum Z-axis drag rotation in degrees.
    pub drag_rotate_z_limit: f32,
    /// Drag tilt idle decay duration in ms.
    pub drag_tilt_decay_ms: u32,
}

/// Paired desktop and mobile responsive icon, control, row, and sheet metrics
/// exported from Rust `ui/kit/src/design.rs` as the single source of truth.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ResponsiveTokens {
    /// Desktop extra-small icon size in points.
    pub icon_xs: f32,
    /// Desktop small icon size in points.
    pub icon_sm: f32,
    /// Desktop medium icon size in points.
    pub icon_md: f32,
    /// Desktop large icon size in points.
    pub icon_lg: f32,
    /// Mobile extra-small icon size in points.
    pub mobile_icon_xs: f32,
    /// Mobile small icon size in points.
    pub mobile_icon_sm: f32,
    /// Mobile medium icon size in points.
    pub mobile_icon_md: f32,
    /// Mobile large icon size in points.
    pub mobile_icon_lg: f32,
    /// Desktop small icon-button box size in points.
    pub icon_button_sm: f32,
    /// Desktop medium icon-button box size in points.
    pub icon_button_md: f32,
    /// Desktop large icon-button box size in points.
    pub icon_button_lg: f32,
    /// Mobile small icon-button box size in points.
    pub mobile_icon_button_sm: f32,
    /// Mobile medium icon-button box size in points.
    pub mobile_icon_button_md: f32,
    /// Mobile large icon-button box size in points.
    pub mobile_icon_button_lg: f32,
    /// iOS minimum touch target size in points.
    pub touch_target: f32,
    /// Android minimum touch target size in dp.
    pub android_touch_target: f32,
    /// Desktop segmented control height in points.
    pub segment_height: f32,
    /// Mobile segmented control height in points.
    pub mobile_segment_height: f32,
    /// Desktop text input height in points.
    pub input_height: f32,
    /// Mobile text input height in points.
    pub mobile_input_height: f32,
    /// Desktop standard list row height in points.
    pub row_height: f32,
    /// Mobile standard list row height in points.
    pub mobile_row_height: f32,
    /// Desktop tall list row height in points.
    pub row_tall_height: f32,
    /// Mobile tall list row height in points.
    pub mobile_row_tall_height: f32,
    /// Desktop status chip height in points.
    pub chip_height: f32,
    /// Mobile status chip height in points.
    pub mobile_chip_height: f32,
    /// Desktop compact pill height in points.
    pub pill_height: f32,
    /// Mobile compact pill height in points.
    pub mobile_pill_height: f32,
    /// Mobile bottom-sheet top corner radius in points.
    pub mobile_sheet_radius: f32,
    /// Mobile bottom-sheet grabber width in points.
    pub mobile_sheet_handle_width: f32,
    /// Mobile bottom-sheet grabber height in points.
    pub mobile_sheet_handle_height: f32,
    /// Mobile circular close button visual diameter in points.
    pub mobile_close_circle: f32,
    /// Mobile interactive list row corner radius in points.
    pub mobile_row_radius: f32,
    /// Mobile header brand logo icon size in points.
    pub mobile_brand_header_logo: f32,
}

/// Constants driving native material opacity and sky gradient stops.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct MaterialConstants {
    /// Default shell tint ratio (`0.0..=1.0`).
    pub shell_tint: f32,
    /// Minimum shell opacity floor over compositor blur.
    pub shell_opacity_floor: f32,
    /// Unified content canvas opacity in light vibrancy mode.
    pub canvas_opacity_light: f32,
    /// Unified content canvas opacity in dark vibrancy mode.
    pub canvas_opacity_dark: f32,
    /// AppKit HUDWindow light backdrop opacity.
    pub appkit_backdrop_light_alpha: f32,
    /// AppKit HUDWindow dark backdrop opacity.
    pub appkit_backdrop_dark_alpha: f32,
    /// Derived AppKit shell floor in light mode.
    pub appkit_floor_light: f32,
    /// Derived AppKit shell floor in dark mode.
    pub appkit_floor_dark: f32,
    /// Sky gradient top alpha in light mode.
    pub sky_top_light_alpha: f32,
    /// Sky gradient top alpha in dark mode.
    pub sky_top_dark_alpha: f32,
    /// Sky gradient bottom alpha in light mode.
    pub sky_bottom_light_alpha: f32,
    /// Sky gradient bottom alpha in dark mode.
    pub sky_bottom_dark_alpha: f32,
    /// Sky gradient angle in degrees.
    pub sky_angle_deg: f32,
    /// Sky gradient midpoint stop (`0.0..=1.0`).
    pub sky_mid_stop: f32,
}

fn preset_meta(id: ThemePresetId, preset: ThemePreset, label_key: &str) -> ThemePresetMeta {
    let palette = preset_palette(preset);
    ThemePresetMeta {
        id,
        label: palette.label.to_owned(),
        label_key: label_key.to_owned(),
        swatch_light: palette.swatch[0].to_owned(),
        swatch_dark: palette.swatch[1].to_owned(),
        swatch_ink_light: palette.swatch_ink[0].to_owned(),
        swatch_ink_dark: palette.swatch_ink[1].to_owned(),
    }
}

const fn metric(role: design::TypeRole) -> TypeMetric {
    TypeMetric {
        size: role.size,
        line_height: role.line_height,
    }
}

/// Design token module exported from `morino-ui-kit`.
#[module]
pub struct KitTokens;

#[module]
impl KitTokens {
    /// Returns the 7 theme presets sourced from `design::PRESET_PALETTES`.
    pub fn theme_presets() -> Vec<ThemePresetMeta> {
        vec![
            preset_meta(
                ThemePresetId::Original,
                ThemePreset::Original,
                "theme-preset-original",
            ),
            preset_meta(ThemePresetId::Blue, ThemePreset::Blue, "theme-preset-blue"),
            preset_meta(
                ThemePresetId::Indigo,
                ThemePreset::Indigo,
                "theme-preset-indigo",
            ),
            preset_meta(
                ThemePresetId::Violet,
                ThemePreset::Violet,
                "theme-preset-violet",
            ),
            preset_meta(ThemePresetId::Rose, ThemePreset::Rose, "theme-preset-rose"),
            preset_meta(
                ThemePresetId::Amber,
                ThemePreset::Amber,
                "theme-preset-amber",
            ),
            preset_meta(
                ThemePresetId::Green,
                ThemePreset::Green,
                "theme-preset-green",
            ),
        ]
    }

    /// Returns layout geometry and breakpoint tokens.
    pub fn layout() -> LayoutTokens {
        LayoutTokens {
            window_header_height: dimension::WINDOW_HEADER,
            titlebar_action: dimension::TITLEBAR_ACTION,
            titlebar_tab_height: dimension::TOP_TAB_HEIGHT,
            titlebar_add_height: dimension::TOP_ADD_BUTTON_HEIGHT,
            pane_header_height: dimension::PANE_HEADER,
            sidebar_width: dimension::SIDEBAR_DEFAULT_WIDTH,
            sidebar_min_width: dimension::NAVIGATION_MIN,
            sidebar_max_width: dimension::NAVIGATION_MAX,
            drawer_width: dimension::INSPECTOR_OVERLAY_WIDTH,
            card_gap: dimension::CARD_GAP,
            phone_breakpoint: breakpoint::COMPACT,
            compact_breakpoint: breakpoint::SINGLE_PANE,
            single_pane_breakpoint: breakpoint::SINGLE_PANE,
            inspector_overlay_breakpoint: breakpoint::INSPECTOR_OVERLAY,
            drawer_dock_threshold: breakpoint::DRAWER_DOCK,
            sidebar_overlay_breakpoint: breakpoint::SIDEBAR_OVERLAY,
            dense_breakpoint: breakpoint::DENSE,
            short_height_breakpoint: breakpoint::SHORT_HEIGHT,
            mobile_short_height_breakpoint: breakpoint::MOBILE_SHORT_HEIGHT,
            mobile_header_height: dimension::MOBILE_HEADER,
            mobile_header_typing_height: dimension::MOBILE_HEADER_TYPING,
            mobile_header_short_height: dimension::MOBILE_HEADER_SHORT,
            top_split_group_height: dimension::TOP_SPLIT_GROUP_HEIGHT,
            top_split_segment_height: dimension::TOP_SPLIT_SEG_HEIGHT,
            top_split_segment_max_width: dimension::TOP_SPLIT_SEG_MAX,
            window_control_size: dimension::WINDOW_CONTROL,
            pane_radius: shape::PANE,
            control_radius: shape::CONTROL,
            segmented_track_radius: shape::SEGMENTED_TRACK,
            picker_search_radius: shape::PICKER_SEARCH,
            card_radius: shape::CARD,
            composer_radius: shape::COMPOSER_SURFACE,
            canvas_inset: dimension::CANVAS_INSET,
            top_tab_max: dimension::TOP_TAB_MAX,
            top_tab_icon: dimension::TOP_TAB_ICON,
            top_split_sep_height: dimension::TOP_SPLIT_SEP_HEIGHT,
            tab_min: dimension::TAB_MIN,
            tab_max: dimension::TAB_MAX,
            tab_inset_x: dimension::TAB_INSET_X,
            tab_gap: dimension::TAB_GAP,
            tab_close_target: dimension::TAB_CLOSE_TARGET,
            tab_close_icon: dimension::TAB_CLOSE_ICON,
            tab_close_inset: dimension::TAB_CLOSE_INSET,
            titlebar_action_padding: dimension::TITLEBAR_ACTION_PADDING,
            control_height: dimension::CONTROL_HEIGHT,
            composer_action: dimension::COMPOSER_ACTION,
            project_row_min: dimension::PROJECT_ROW_MIN,
            workspace_row_min: dimension::WORKSPACE_ROW_MIN,
            sidebar_row_inset_x: dimension::SIDEBAR_ROW_INSET_X,
            sidebar_row_inset_y: dimension::SIDEBAR_ROW_INSET_Y,
            workspace_indent: dimension::WORKSPACE_INDENT,
            sidebar_group_gap: dimension::SIDEBAR_GROUP_GAP,
            sidebar_status_slot: dimension::SIDEBAR_STATUS_SLOT,
            sidebar_footer_inset_x: dimension::SIDEBAR_FOOTER_INSET_X,
            sidebar_footer_inset_y: dimension::SIDEBAR_FOOTER_INSET_Y,
            sidebar_footer_button: dimension::SIDEBAR_FOOTER_BUTTON,
            reading_fade_top: dimension::READING_FADE_TOP,
            reading_fade_bottom: dimension::READING_FADE_BOTTOM,
        }
    }

    /// Returns corner radius tokens.
    pub fn shape() -> ShapeTokens {
        ShapeTokens {
            tab: shape::TAB,
            tab_close: shape::TAB_CLOSE,
            picker_option: shape::PICKER_OPTION,
            pane: shape::PANE,
            card: shape::CARD,
            input: shape::INPUT,
            workspace_row: shape::WORKSPACE_ROW,
            control: shape::CONTROL,
            inline: shape::INLINE,
        }
    }

    /// Returns bundled font families, default CSS stacks, and base sizes.
    pub fn fonts() -> FontTokens {
        FontTokens {
            ui_latin: crate::fonts::BUNDLED_UI_LATIN_FAMILY.to_owned(),
            ui_cjk: crate::fonts::BUNDLED_UI_CJK_FAMILY.to_owned(),
            mono_primary: crate::fonts::BUNDLED_MONO_FAMILY.to_owned(),
            nerd_mono: crate::fonts::EMBEDDED_NERD_MONO_FAMILY.to_owned(),
            ui_stack: crate::fonts::DEFAULT_UI_FONT_STACK.to_owned(),
            mono_stack: crate::fonts::DEFAULT_MONO_FONT_STACK.to_owned(),
            ui_size: typography::UI.size,
            code_size: typography::CODE.size,
            terminal_size: typography::TERMINAL.size,
        }
    }

    /// Returns typography size and line-height tokens.
    pub fn typography() -> TypographyTokens {
        TypographyTokens {
            ui: metric(typography::UI),
            body: metric(typography::BODY),
            heading: metric(typography::HEADING),
            secondary: metric(typography::SECONDARY),
            breadcrumb: metric(typography::BREADCRUMB),
            tab: metric(typography::TAB),
            workspace: metric(typography::WORKSPACE),
            project_title: metric(typography::PROJECT_TITLE),
            workspace_metadata: metric(typography::WORKSPACE_METADATA),
            sidebar_footer: metric(typography::SIDEBAR_FOOTER),
            search_field: metric(typography::SEARCH_FIELD),
            picker_option: metric(typography::PICKER_OPTION),
            menu: metric(typography::MENU),
            small: metric(typography::SMALL),
            body_small: metric(typography::BODY_SMALL),
            mobile_meta: metric(typography::MOBILE_META),
            segmented: metric(typography::SEGMENTED),
            caption: metric(typography::CAPTION),
            micro: metric(typography::MICRO),
            display: metric(typography::DISPLAY),
            mobile_body: metric(typography::MOBILE_BODY),
            mobile_bar_title: metric(typography::MOBILE_BAR_TITLE),
            mobile_ui: metric(typography::MOBILE_UI),
        }
    }

    /// Returns translucent semantic surface alpha percentages.
    pub fn surface() -> SurfaceTokens {
        SurfaceTokens {
            wash: surface::WASH[0] * 100.0,
            tile: surface::TILE[0] * 100.0,
            line: surface::LINE[0] * 100.0,
            raised: surface::RAISED_ALPHA,
            hover: surface::HOVER_ALPHA,
            ghost_hover: surface::GHOST_HOVER_ALPHA,
            accent_selected: surface::ACCENT_SELECTED_ALPHA,
        }
    }

    /// Returns shared motion timings, spring parameters, and distances.
    pub fn motion() -> MotionTokens {
        MotionTokens {
            feedback_ms: motion::FEEDBACK_MS,
            fast_ms: motion::FAST_MS,
            popup_enter_ms: motion::POPUP_ENTER_MS,
            popup_exit_ms: motion::POPUP_EXIT_MS,
            popup_travel: motion::POPUP_TRAVEL,
            dialog_enter_ms: motion::DIALOG_ENTER_MS,
            dialog_enter_y: motion::DIALOG_ENTER_Y,
            dialog_enter_scale: motion::DIALOG_ENTER_SCALE,
            press_scale: motion::PRESS_SCALE,
            icon_press_scale: motion::ICON_PRESS_SCALE,
            row_press_scale: motion::ROW_PRESS_SCALE,
            switch_press_stretch: motion::SWITCH_PRESS_STRETCH,
            overlay_drawer_enter_ms: motion::OVERLAY_DRAWER_ENTER_MS,
            drawer_enter_ms: motion::DRAWER_ENTER_MS,
            drawer_exit_ms: motion::DRAWER_EXIT_MS,
            tab_indicator_ms: motion::TAB_INDICATOR_MS,
            tab_indicator_damping: motion::TAB_INDICATOR_DAMPING,
            tab_content_slide: motion::TAB_CONTENT_SLIDE,
            drag_follow_stiffness: motion::DRAG_FOLLOW_STIFFNESS,
            drag_follow_damping: motion::DRAG_FOLLOW_DAMPING,
            drag_scale_stiffness: motion::DRAG_SCALE_STIFFNESS,
            drag_scale_damping: motion::DRAG_SCALE_DAMPING,
            drag_tilt_stiffness: motion::DRAG_TILT_STIFFNESS,
            drag_tilt_damping: motion::DRAG_TILT_DAMPING,
            drag_lift_scale: motion::DRAG_LIFT_SCALE,
            drag_tilt_x_limit: motion::DRAG_TILT_X_LIMIT,
            drag_tilt_y_limit: motion::DRAG_TILT_Y_LIMIT,
            drag_rotate_z_limit: motion::DRAG_ROTATE_Z_LIMIT,
            drag_tilt_decay_ms: motion::DRAG_TILT_DECAY_MS as u32,
        }
    }

    /// Returns paired desktop/mobile responsive metrics from `design::dimension` and `design::shape`.
    pub fn responsive() -> ResponsiveTokens {
        ResponsiveTokens {
            icon_xs: dimension::ICON_XS,
            icon_sm: dimension::ICON_SM,
            icon_md: dimension::ICON_MD,
            icon_lg: dimension::ICON_LG,
            mobile_icon_xs: dimension::MOBILE_ICON_XS,
            mobile_icon_sm: dimension::MOBILE_ICON_SM,
            mobile_icon_md: dimension::MOBILE_ICON_MD,
            mobile_icon_lg: dimension::MOBILE_ICON_LG,
            icon_button_sm: dimension::ICON_BUTTON_SM,
            icon_button_md: dimension::ICON_BUTTON_MD,
            icon_button_lg: dimension::ICON_BUTTON_LG,
            mobile_icon_button_sm: dimension::MOBILE_ICON_BUTTON_SM,
            mobile_icon_button_md: dimension::MOBILE_ICON_BUTTON_MD,
            mobile_icon_button_lg: dimension::MOBILE_ICON_BUTTON_LG,
            touch_target: dimension::MOBILE_TOUCH,
            android_touch_target: dimension::ANDROID_TOUCH,
            segment_height: dimension::SEGMENT_HEIGHT,
            mobile_segment_height: dimension::MOBILE_SEGMENT_HEIGHT,
            input_height: dimension::INPUT_HEIGHT,
            mobile_input_height: dimension::MOBILE_TOUCH,
            row_height: dimension::ROW_HEIGHT,
            mobile_row_height: dimension::MOBILE_ROW_HEIGHT,
            row_tall_height: dimension::ROW_TALL_HEIGHT,
            mobile_row_tall_height: dimension::MOBILE_ROW_TALL_HEIGHT,
            chip_height: dimension::CHIP_HEIGHT,
            mobile_chip_height: dimension::MOBILE_CHIP_HEIGHT,
            pill_height: dimension::PILL_HEIGHT,
            mobile_pill_height: dimension::MOBILE_PILL_HEIGHT,
            mobile_sheet_radius: shape::MOBILE_SHEET,
            mobile_sheet_handle_width: dimension::MOBILE_SHEET_HANDLE_WIDTH,
            mobile_sheet_handle_height: dimension::MOBILE_SHEET_HANDLE_HEIGHT,
            mobile_close_circle: dimension::MOBILE_CLOSE_CIRCLE,
            mobile_row_radius: shape::MOBILE_ROW,
            mobile_brand_header_logo: dimension::MOBILE_BRAND_HEADER_LOGO,
        }
    }

    /// Returns all supported theme preset identifiers.
    pub fn theme_preset_ids() -> Vec<ThemePresetId> {
        vec![
            ThemePresetId::Original,
            ThemePresetId::Blue,
            ThemePresetId::Indigo,
            ThemePresetId::Violet,
            ThemePresetId::Rose,
            ThemePresetId::Amber,
            ThemePresetId::Green,
        ]
    }

    /// Returns all supported appearance modes.
    pub fn appearance_modes() -> Vec<AppearanceMode> {
        vec![
            AppearanceMode::System,
            AppearanceMode::Light,
            AppearanceMode::Dark,
        ]
    }

    /// Returns all supported status dot/badge tones.
    pub fn status_tones() -> Vec<StatusTone> {
        vec![
            StatusTone::Idle,
            StatusTone::Running,
            StatusTone::Done,
            StatusTone::Error,
            StatusTone::Warning,
            StatusTone::Muted,
        ]
    }

    /// Returns all supported button visual variants.
    pub fn button_variants() -> Vec<ButtonVariant> {
        vec![
            ButtonVariant::Primary,
            ButtonVariant::Secondary,
            ButtonVariant::Ghost,
            ButtonVariant::Destructive,
            ButtonVariant::Icon,
        ]
    }

    /// Returns all supported button sizes.
    pub fn button_sizes() -> Vec<ButtonSize> {
        vec![ButtonSize::Sm, ButtonSize::Md, ButtonSize::Lg]
    }

    /// Returns all supported card surface roles.
    pub fn card_surfaces() -> Vec<CardSurface> {
        vec![CardSurface::Pane, CardSurface::Card, CardSurface::Inset]
    }
}

/// Shell material opacity and gating policy exported from `morino-ui-kit`.
#[module]
pub struct KitMaterial;

#[module]
impl KitMaterial {
    /// Returns the shared material opacity and sky gradient constants.
    pub fn constants() -> MaterialConstants {
        MaterialConstants {
            shell_tint: material::SHELL_TINT,
            shell_opacity_floor: material::SHELL_OPACITY_FLOOR,
            canvas_opacity_light: material::CANVAS_OPACITY_LIGHT,
            canvas_opacity_dark: material::CANVAS_OPACITY_DARK,
            appkit_backdrop_light_alpha: material::APPKIT_BACKDROP_LIGHT_ALPHA,
            appkit_backdrop_dark_alpha: material::APPKIT_BACKDROP_DARK_ALPHA,
            appkit_floor_light: material::APPKIT_SHELL_OPACITY_FLOOR_LIGHT,
            appkit_floor_dark: material::APPKIT_SHELL_OPACITY_FLOOR_DARK,
            sky_top_light_alpha: material::SKY_TOP_LIGHT_ALPHA,
            sky_top_dark_alpha: material::SKY_TOP_DARK_ALPHA,
            sky_bottom_light_alpha: material::SKY_BOTTOM_LIGHT_ALPHA,
            sky_bottom_dark_alpha: material::SKY_BOTTOM_DARK_ALPHA,
            sky_angle_deg: material::SKY_ANGLE_DEG,
            sky_mid_stop: material::SKY_MID_STOP,
        }
    }

    /// Returns whether native material translucency is active for the given host and mode.
    pub fn enabled(
        requested: bool,
        reduce_transparency: bool,
        mode: MaterialWindowMode,
        host: MaterialHost,
    ) -> bool {
        requested
            && host != MaterialHost::Other
            && !reduce_transparency
            && matches!(
                mode,
                MaterialWindowMode::Normal | MaterialWindowMode::Maximized
            )
    }

    /// Computes effective shell tint opacity over the native backdrop.
    pub fn shell_opacity(intensity_percent: f32, host: MaterialHost, dark: bool) -> f32 {
        let tint = intensity_percent.clamp(0.0, 100.0) / 100.0;
        if host == MaterialHost::Appkit {
            material::appkit_shell_opacity(tint, dark)
        } else {
            material::shell_opacity(tint)
        }
    }

    /// Computes sky gradient opacity scaling for the requested intensity percentage.
    pub fn sky_opacity(intensity_percent: f32) -> f32 {
        let tint = intensity_percent.clamp(0.0, 100.0) / 100.0;
        material::shell_opacity(tint)
    }

    /// Computes unified content canvas opacity for the given vibrancy state and appearance.
    pub fn canvas_opacity(enabled: bool, dark: bool) -> f32 {
        material::canvas_opacity(enabled, dark)
    }
}

fn canonical_icon_key(name: &str) -> &str {
    match name {
        "dots" => "ellipsis",
        "info-circle" => "info",
        "message" => "message-square",
        "refresh" => "refresh-cw",
        "stack" => "layers",
        "circle-check-big" => "circle-check",
        "terminal" => "square-terminal",
        other => other,
    }
}

const MORINO_MARK: &str = include_str!("../../../assets/icons/morino/morino-mark.svg");

const MORINO_CHROME_MARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512" fill="none">
  <defs>
    <mask id="cutFront" maskUnits="userSpaceOnUse" x="0" y="0" width="512" height="512">
      <rect width="512" height="512" fill="#FFFFFF"/>
      <path d="M 224.00 192.12 Q 246.00 154.01 268.00 192.12 L 336.00 309.89 Q 358.00 348.00 314.00 348.00 L 178.00 348.00 Q 134.00 348.00 156.00 309.89 Z" fill="#000000"/>
    </mask>
  </defs>
  <g transform="translate(256 252) scale(1.18) translate(-256 -256)">
    <g mask="url(#cutFront)">
      <path d="M 149.00 225.67 Q 162.00 203.15 175.00 225.67 L 213.00 291.48 Q 226.00 314.00 200.00 314.00 L 124.00 314.00 Q 98.00 314.00 111.00 291.48 Z" fill="#INK" fill-opacity="0.38"/>
      <path d="M 313.00 213.95 Q 330.00 184.51 347.00 213.95 L 397.00 300.56 Q 414.00 330.00 380.00 330.00 L 280.00 330.00 Q 246.00 330.00 263.00 300.56 Z" fill="#INK" fill-opacity="0.65"/>
    </g>
    <path d="M 224.00 192.12 Q 246.00 154.01 268.00 192.12 L 336.00 309.89 Q 358.00 348.00 314.00 348.00 L 178.00 348.00 Q 134.00 348.00 156.00 309.89 Z" fill="#INK"/>
  </g>
</svg>"##;

pub(crate) fn canonical_icon_markup(name: IconName) -> &'static str {
    let raw = <IconName as nsh_core::element::PropEnum>::js_name(&name);
    let key = canonical_icon_key(raw);
    crate::icons::markup(key)
        .or_else(|| crate::icons::markup("layers"))
        .unwrap_or_default()
}

pub(crate) fn morino_mark_svg(dark: bool) -> String {
    KitIcons::brand_mark(dark)
}

pub(crate) fn morino_chrome_mark_svg(rgb: u32) -> String {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    MORINO_CHROME_MARK.replace("#INK", &hex)
}

/// Product SVG icon registry exported from `morino-ui-kit`.
#[module]
pub struct KitIcons;

#[module]
impl KitIcons {
    /// Returns the Morino brand mark SVG adapted for light or dark appearance.
    pub fn brand_mark(dark: bool) -> String {
        if dark {
            MORINO_MARK
                .replace("#666666", "#7D7D7D")
                .replace("#3D3D3D", "#B5B5B5")
                .replace("#161616", "#F2F2F2")
        } else {
            MORINO_MARK.to_owned()
        }
    }

    /// Returns the SVG markup for a semantic icon name or alias.
    pub fn markup(name: String) -> Option<String> {
        let key = canonical_icon_key(&name);
        crate::icons::markup(key).map(str::to_owned)
    }

    /// Returns the official multi-color brand SVG markup for an agent key or alias.
    pub fn agent_mark(key: String) -> Option<String> {
        crate::brand::agent_mark(&key).map(|mark| mark.markup.to_owned())
    }

    /// Returns the Catppuccin SVG markup for a file name in light or dark flavor.
    pub fn file_icon(name: String, dark: bool) -> String {
        crate::file_icons::file_markup(&name, dark).to_owned()
    }

    /// Returns the Catppuccin SVG markup for a folder name and expansion state.
    pub fn folder_icon(name: String, expanded: bool, dark: bool) -> String {
        crate::file_icons::folder_markup(&name, expanded, dark).to_owned()
    }

    /// Resolves an arbitrary name to a canonical icon registry key if registered.
    pub fn resolve(name: String) -> String {
        let key = canonical_icon_key(&name);
        if crate::icons::markup(key).is_some() {
            key.to_owned()
        } else {
            "layers".to_owned()
        }
    }

    /// Returns whether an icon name or alias exists in the Rust registry.
    pub fn has(name: String) -> bool {
        let key = canonical_icon_key(&name);
        crate::icons::markup(key).is_some()
    }

    /// Returns all canonical icon names registered in `crate::icons::DRAWINGS`.
    pub fn names() -> Vec<String> {
        crate::icons::DRAWINGS
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect()
    }

    /// Returns all semantic `IconName` enum values exposed to TypeScript.
    pub fn icon_names() -> Vec<IconName> {
        vec![
            IconName::AlertCircle,
            IconName::Archive,
            IconName::ArrowLeft,
            IconName::ArrowUp,
            IconName::Bell,
            IconName::Bot,
            IconName::Brain,
            IconName::Check,
            IconName::ArrowsMaximize,
            IconName::Browser,
            IconName::ChevronDown,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::Close,
            IconName::CircleX,
            IconName::Columns2,
            IconName::Ellipsis,
            IconName::ExternalLink,
            IconName::LayoutDashboard,
            IconName::Link,
            IconName::LoaderCircle,
            IconName::Maximize,
            IconName::MessageSquare,
            IconName::Minimize,
            IconName::Minus,
            IconName::PanelRightOpen,
            IconName::RefreshCw,
            IconName::Replace,
            IconName::Rows2,
            IconName::Copy,
            IconName::Dots,
            IconName::Files,
            IconName::Folder,
            IconName::FolderOpen,
            IconName::FolderPlus,
            IconName::Git,
            IconName::GitBranch,
            IconName::Globe,
            IconName::Inbox,
            IconName::InfoCircle,
            IconName::Image,
            IconName::List,
            IconName::Message,
            IconName::Moon,
            IconName::Palette,
            IconName::PanelLeft,
            IconName::PanelLeftFill,
            IconName::PanelRight,
            IconName::PanelRightFill,
            IconName::Paperclip,
            IconName::Plus,
            IconName::Refresh,
            IconName::Search,
            IconName::Server,
            IconName::Settings,
            IconName::Settings2,
            IconName::SquareTerminal,
            IconName::Stack,
            IconName::Sun,
            IconName::CaseSensitive,
            IconName::CircleCheck,
            IconName::Code,
            IconName::GripVertical,
            IconName::Info,
            IconName::Key,
            IconName::Keyboard,
            IconName::Undo2,
            IconName::Unlink,
            IconName::Worktree,
            IconName::CircleGauge,
            IconName::CircleCheckBig,
            IconName::TriangleAlert,
            IconName::Pencil,
            IconName::Trash,
            IconName::Terminal,
            IconName::ArrowDown,
            IconName::ArrowRight,
            IconName::Calendar,
            IconName::ChevronUp,
            IconName::ChevronsUpDown,
            IconName::Clock,
            IconName::Cloud,
            IconName::File,
            IconName::FileText,
            IconName::Fold,
            IconName::GitAll,
            IconName::GitCommit,
            IconName::Layers,
            IconName::PanelLeftClose,
            IconName::PanelLeftOpen,
            IconName::PanelRightClose,
            IconName::Shield,
            IconName::Signal,
            IconName::Space,
            IconName::Tag,
            IconName::Tailscale,
            IconName::Unfold,
            IconName::User,
            IconName::Wifi,
            IconName::WindowClose,
            IconName::WindowMaximize,
            IconName::WindowMinimize,
            IconName::WindowRestore,
            IconName::WrapText,
        ]
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry
        .assets(crate::fonts::BUNDLED_FONT_ASSETS)
        .module::<KitTokens>()
        .module::<KitMaterial>()
        .module::<KitIcons>();
    components::register(registry);
}

#[cfg(test)]
mod tests;
