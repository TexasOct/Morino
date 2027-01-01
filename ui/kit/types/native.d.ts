// Generated from Rust `morino-ui-kit` (`nsh` declarations): do not edit.
// Run `python3 scripts/sync_package_types.py` to refresh.

declare module "morino-ui-kit/native" {
  import type { ComponentHostProps, JSX } from "nsh";

  /** Appearance mode preference. */
  export type AppearanceMode = "system" | "light" | "dark";

  /** Visual tone supported by the shared `BrandLogo` component. */
  export type BrandLogoTone = "brand" | "chrome";

  /** Size scale supported by the shared `Button` component. */
  export type ButtonSize = "sm" | "md" | "lg";

  /** Visual variants supported by the shared `Button` component. */
  export type ButtonVariant = "primary" | "secondary" | "ghost" | "destructive" | "icon";

  /** Surface role supported by the shared `Card` container. */
  export type CardSurface = "pane" | "card" | "inset";

  /** Bundled font families, default CSS stacks, and base sizes exported from `ui/kit`. */
  export interface FontTokens {
    /** Bundled UI Latin variable font family name (`Inter Variable`). */
    uiLatin: string;
    /** Bundled UI and CJK fallback variable font family name (`Noto Sans SC`). */
    uiCjk: string;
    /** Bundled default monospace font family name (`Maple Mono NL CN`). */
    monoPrimary: string;
    /** Bundled 1-cell Nerd Font icon monospace family name (`Hack Nerd Font Mono`). */
    nerdMono: string;
    /** Default cross-platform CSS UI font-family stack. */
    uiStack: string;
    /** Default cross-platform CSS monospace font-family stack. */
    monoStack: string;
    /** Base UI font size in points. */
    uiSize: number;
    /** Base code and editor font size in points. */
    codeSize: number;
    /** Base terminal font size in points. */
    terminalSize: number;
  }

  /** Size scale supported by the shared `IconButton` component. */
  export type IconButtonSize = "sm" | "md" | "lg";

  /** Visual tint tone supported by the shared `IconButton` component. */
  export type IconButtonTone = "default" | "muted" | "danger";

  /** Semantic icon names supported by the shared Rust icon registry (including aliases). */
  export type IconName = "alert-circle" | "archive" | "arrow-left" | "arrow-up" | "bell" | "bot" | "brain" | "check" | "arrows-maximize" | "browser" | "chevron-down" | "chevron-left" | "chevron-right" | "close" | "circle-x" | "columns-2" | "ellipsis" | "external-link" | "layout-dashboard" | "link" | "loader-circle" | "maximize" | "message-square" | "minimize" | "minus" | "panel-right-open" | "refresh-cw" | "replace" | "rows-2" | "copy" | "corner-down-left" | "dots" | "files" | "folder" | "folder-open" | "folder-plus" | "git" | "git-branch" | "globe" | "inbox" | "info-circle" | "image" | "list" | "message" | "moon" | "palette" | "panel-left" | "panel-left-fill" | "panel-right" | "panel-right-fill" | "paperclip" | "plus" | "refresh" | "search" | "server" | "settings" | "settings-2" | "square-terminal" | "stack" | "sun" | "case-sensitive" | "circle-check" | "code" | "grip-vertical" | "info" | "key" | "keyboard" | "undo-2" | "unlink" | "worktree" | "circle-gauge" | "circle-check-big" | "triangle-alert" | "pencil" | "trash" | "terminal" | "arrow-down" | "arrow-right" | "calendar" | "chevron-up" | "chevrons-up-down" | "clock" | "cloud" | "file" | "file-text" | "fold" | "git-all" | "git-commit" | "layers" | "panel-left-close" | "panel-left-open" | "panel-right-close" | "shield" | "signal" | "space" | "tag" | "tailscale" | "unfold" | "user" | "wifi" | "window-close" | "window-maximize" | "window-minimize" | "window-restore" | "wrap-text";

  /** Layout geometry and breakpoint constants mirrored from `ui/kit/src/design.rs`. */
  export interface LayoutTokens {
    /** Desktop window header height. */
    windowHeaderHeight: number;
    /** Titlebar icon button extent. */
    titlebarAction: number;
    /** Top tab strip chip height. */
    titlebarTabHeight: number;
    /** Titlebar `+` button height. */
    titlebarAddHeight: number;
    /** Pane header bar height. */
    paneHeaderHeight: number;
    /** Default docked sidebar width. */
    sidebarWidth: number;
    /** Minimum sidebar width. */
    sidebarMinWidth: number;
    /** Maximum sidebar width. */
    sidebarMaxWidth: number;
    /** Default right drawer width. */
    drawerWidth: number;
    /** Gap between tiling pane cards. */
    cardGap: number;
    /** Phone layout breakpoint. */
    phoneBreakpoint: number;
    /** Compact layout breakpoint. */
    compactBreakpoint: number;
    /** Single-pane fold breakpoint. */
    singlePaneBreakpoint: number;
    /** Right inspector overlay breakpoint. */
    inspectorOverlayBreakpoint: number;
    /** Right drawer docked threshold. */
    drawerDockThreshold: number;
    /** Sidebar overlay breakpoint. */
    sidebarOverlayBreakpoint: number;
    /** Dense layout breakpoint. */
    denseBreakpoint: number;
    /** Short window height breakpoint. */
    shortHeightBreakpoint: number;
    /** Mobile short viewport breakpoint. */
    mobileShortHeightBreakpoint: number;
    /** Default mobile header height. */
    mobileHeaderHeight: number;
    /** Typing-mode mobile header height. */
    mobileHeaderTypingHeight: number;
    /** Short-height mobile header height. */
    mobileHeaderShortHeight: number;
    /** Top split-group capsule height. */
    topSplitGroupHeight: number;
    /** Top split segment height. */
    topSplitSegmentHeight: number;
    /** Maximum top split segment width. */
    topSplitSegmentMaxWidth: number;
    /** Native traffic-light button diameter. */
    windowControlSize: number;
    /** Pane card corner radius. */
    paneRadius: number;
    /** Standard control corner radius. */
    controlRadius: number;
    /** Segmented control track corner radius. */
    segmentedTrackRadius: number;
    /** Picker search field corner radius. */
    pickerSearchRadius: number;
    /** Card container corner radius. */
    cardRadius: number;
    /** Composer container corner radius. */
    composerRadius: number;
    /** Outer canvas inset padding. */
    canvasInset: number;
    /** Maximum standalone top tab width. */
    topTabMax: number;
    /** Top tab leading icon size. */
    topTabIcon: number;
    /** Top split separator line height. */
    topSplitSepHeight: number;
    /** Minimum pane tab width. */
    tabMin: number;
    /** Maximum pane tab width. */
    tabMax: number;
    /** Horizontal tab padding. */
    tabInsetX: number;
    /** Gap between tab elements. */
    tabGap: number;
    /** Tab close button hit extent. */
    tabCloseTarget: number;
    /** Tab close glyph size. */
    tabCloseIcon: number;
    /** Tab close button edge inset. */
    tabCloseInset: number;
    /** Titlebar action padding. */
    titlebarActionPadding: number;
    /** Standard control height. */
    controlHeight: number;
    /** Composer circular action button extent. */
    composerAction: number;
    /** Minimum project row height in sidebar. */
    projectRowMin: number;
    /** Minimum workspace row height in sidebar. */
    workspaceRowMin: number;
    /** Horizontal sidebar row inset. */
    sidebarRowInsetX: number;
    /** Vertical sidebar row inset. */
    sidebarRowInsetY: number;
    /** Workspace indent inside a project group. */
    workspaceIndent: number;
    /** Vertical gap between sidebar project groups. */
    sidebarGroupGap: number;
    /** Fixed leading slot reserved for workspace status dots. */
    sidebarStatusSlot: number;
    /** Horizontal sidebar footer inset. */
    sidebarFooterInsetX: number;
    /** Vertical sidebar footer inset. */
    sidebarFooterInsetY: number;
    /** Sidebar footer icon button extent. */
    sidebarFooterButton: number;
    /** Top scrolling fade distance for borderless reading streams under a pane header. */
    readingFadeTop: number;
    /** Bottom scrolling fade distance for reading streams above a floating composer. */
    readingFadeBottom: number;
  }

  /** Constants driving native material opacity and sky gradient stops. */
  export interface MaterialConstants {
    /** Default shell tint ratio (`0.0..=1.0`). */
    shellTint: number;
    /** Minimum shell opacity floor over compositor blur. */
    shellOpacityFloor: number;
    /** Unified content canvas opacity in light vibrancy mode. */
    canvasOpacityLight: number;
    /** Unified content canvas opacity in dark vibrancy mode. */
    canvasOpacityDark: number;
    /** AppKit HUDWindow light backdrop opacity. */
    appkitBackdropLightAlpha: number;
    /** AppKit HUDWindow dark backdrop opacity. */
    appkitBackdropDarkAlpha: number;
    /** Derived AppKit shell floor in light mode. */
    appkitFloorLight: number;
    /** Derived AppKit shell floor in dark mode. */
    appkitFloorDark: number;
    /** Sky gradient top alpha in light mode. */
    skyTopLightAlpha: number;
    /** Sky gradient top alpha in dark mode. */
    skyTopDarkAlpha: number;
    /** Sky gradient bottom alpha in light mode. */
    skyBottomLightAlpha: number;
    /** Sky gradient bottom alpha in dark mode. */
    skyBottomDarkAlpha: number;
    /** Sky gradient angle in degrees. */
    skyAngleDeg: number;
    /** Sky gradient midpoint stop (`0.0..=1.0`). */
    skyMidStop: number;
  }

  /** Desktop material host adapter kind. */
  export type MaterialHost = "appkit" | "gpui" | "other";

  /** Window presentation mode used to gate material translucency. */
  export type MaterialWindowMode = "normal" | "maximized" | "fullScreen" | "unknown";

  /** Shared motion timings, spring parameters, and distances. */
  export interface MotionTokens {
    /** Fast press/state feedback duration in ms. */
    feedbackMs: number;
    /** Standard short transition duration in ms. */
    fastMs: number;
    /** Popup enter duration in ms. */
    popupEnterMs: number;
    /** Popup exit duration in ms. */
    popupExitMs: number;
    /** Popup travel distance in points. */
    popupTravel: number;
    /** Dialog enter duration in ms. */
    dialogEnterMs: number;
    /** Dialog initial vertical offset in points. */
    dialogEnterY: number;
    /** Dialog initial scale. */
    dialogEnterScale: number;
    /** Button active press scale. */
    pressScale: number;
    /** Icon button active press scale. */
    iconPressScale: number;
    /** List row active press scale. */
    rowPressScale: number;
    /** Switch thumb horizontal stretch on press. */
    switchPressStretch: number;
    /** Narrow overlay drawer enter duration in ms. */
    overlayDrawerEnterMs: number;
    /** Docked drawer enter duration in ms. */
    drawerEnterMs: number;
    /** Docked drawer exit duration in ms. */
    drawerExitMs: number;
    /** Tab indicator spring settle duration in ms. */
    tabIndicatorMs: number;
    /** Tab indicator damping ratio. */
    tabIndicatorDamping: number;
    /** Tab content slide distance in points. */
    tabContentSlide: number;
    /** Drag follow spring stiffness. */
    dragFollowStiffness: number;
    /** Drag follow spring damping. */
    dragFollowDamping: number;
    /** Drag lift scale spring stiffness. */
    dragScaleStiffness: number;
    /** Drag lift scale spring damping. */
    dragScaleDamping: number;
    /** Drag tilt spring stiffness. */
    dragTiltStiffness: number;
    /** Drag tilt spring damping. */
    dragTiltDamping: number;
    /** Drag card initial lift scale. */
    dragLiftScale: number;
    /** Maximum X-axis drag tilt in degrees. */
    dragTiltXLimit: number;
    /** Maximum Y-axis drag tilt in degrees. */
    dragTiltYLimit: number;
    /** Maximum Z-axis drag rotation in degrees. */
    dragRotateZLimit: number;
    /** Drag tilt idle decay duration in ms. */
    dragTiltDecayMs: number;
  }

  /** Paired desktop and mobile responsive icon, control, row, and sheet metrics exported from Rust `ui/kit/src/design.rs` as the single source of truth. */
  export interface ResponsiveTokens {
    /** Desktop extra-small icon size in points. */
    iconXs: number;
    /** Desktop small icon size in points. */
    iconSm: number;
    /** Desktop medium icon size in points. */
    iconMd: number;
    /** Desktop large icon size in points. */
    iconLg: number;
    /** Mobile extra-small icon size in points. */
    mobileIconXs: number;
    /** Mobile small icon size in points. */
    mobileIconSm: number;
    /** Mobile medium icon size in points. */
    mobileIconMd: number;
    /** Mobile large icon size in points. */
    mobileIconLg: number;
    /** Desktop small icon-button box size in points. */
    iconButtonSm: number;
    /** Desktop medium icon-button box size in points. */
    iconButtonMd: number;
    /** Desktop large icon-button box size in points. */
    iconButtonLg: number;
    /** Mobile small icon-button box size in points. */
    mobileIconButtonSm: number;
    /** Mobile medium icon-button box size in points. */
    mobileIconButtonMd: number;
    /** Mobile large icon-button box size in points. */
    mobileIconButtonLg: number;
    /** iOS minimum touch target size in points. */
    touchTarget: number;
    /** Android minimum touch target size in dp. */
    androidTouchTarget: number;
    /** Desktop segmented control height in points. */
    segmentHeight: number;
    /** Mobile segmented control height in points. */
    mobileSegmentHeight: number;
    /** Desktop text input height in points. */
    inputHeight: number;
    /** Mobile text input height in points. */
    mobileInputHeight: number;
    /** Desktop standard list row height in points. */
    rowHeight: number;
    /** Mobile standard list row height in points. */
    mobileRowHeight: number;
    /** Desktop tall list row height in points. */
    rowTallHeight: number;
    /** Mobile tall list row height in points. */
    mobileRowTallHeight: number;
    /** Desktop status chip height in points. */
    chipHeight: number;
    /** Mobile status chip height in points. */
    mobileChipHeight: number;
    /** Desktop compact pill height in points. */
    pillHeight: number;
    /** Mobile compact pill height in points. */
    mobilePillHeight: number;
    /** Mobile bottom-sheet top corner radius in points. */
    mobileSheetRadius: number;
    /** Mobile bottom-sheet grabber width in points. */
    mobileSheetHandleWidth: number;
    /** Mobile bottom-sheet grabber height in points. */
    mobileSheetHandleHeight: number;
    /** Mobile circular close button visual diameter in points. */
    mobileCloseCircle: number;
    /** Mobile interactive list row corner radius in points. */
    mobileRowRadius: number;
    /** Mobile header brand logo icon size in points. */
    mobileBrandHeaderLogo: number;
  }

  /** Shared corner radius tokens. */
  export interface ShapeTokens {
    /** Tab chip corner radius. */
    tab: number;
    /** Tab close hover target radius. */
    tabClose: number;
    /** Picker option highlight radius. */
    pickerOption: number;
    /** Pane card corner radius. */
    pane: number;
    /** Generic card corner radius. */
    card: number;
    /** Input field corner radius. */
    input: number;
    /** Sidebar workspace row radius. */
    workspaceRow: number;
    /** Standard control radius. */
    control: number;
    /** Inline chip radius. */
    inline: number;
  }

  /** Semantic tone for status dots and badges. */
  export type StatusTone = "idle" | "running" | "done" | "error" | "warning" | "muted";

  /** Translucent alpha percentages for semantic surfaces. */
  export interface SurfaceTokens {
    /** Subtle wash alpha percentage. */
    wash: number;
    /** Tile surface alpha percentage. */
    tile: number;
    /** Border hairline alpha percentage. */
    line: number;
    /** Raised surface alpha percentage. */
    raised: number;
    /** Row/control hover alpha percentage. */
    hover: number;
    /** Ghost button hover alpha percentage. */
    ghostHover: number;
    /** Selected accent tint alpha percentage. */
    accentSelected: number;
  }

  /** Theme preset identifiers matching `morino_domain::settings::appearance::ThemePreset`. */
  export type ThemePresetId = "original" | "blue" | "indigo" | "violet" | "rose" | "amber" | "green";

  /** Metadata for one theme preset swatch row. */
  export interface ThemePresetMeta {
    /** Stable preset identifier. */
    id: ThemePresetId;
    /** English fallback display label. */
    label: string;
    /** Localization catalog key. */
    labelKey: string;
    /** Swatch fill hex in light mode. */
    swatchLight: string;
    /** Swatch fill hex in dark mode. */
    swatchDark: string;
    /** Swatch checkmark ink hex in light mode. */
    swatchInkLight: string;
    /** Swatch checkmark ink hex in dark mode. */
    swatchInkDark: string;
  }

  /** Logical size and line-height metric for one typography role. */
  export interface TypeMetric {
    /** Font size in logical points. */
    size: number;
    /** Line height in logical points. */
    lineHeight: number;
  }

  /** Shared typography size/line-height table. */
  export interface TypographyTokens {
    /** Default UI label metric. */
    ui: TypeMetric;
    /** Primary reading body metric. */
    body: TypeMetric;
    /** Section heading metric. */
    heading: TypeMetric;
    /** Secondary caption metric. */
    secondary: TypeMetric;
    /** Titlebar breadcrumb metric. */
    breadcrumb: TypeMetric;
    /** Tab title metric. */
    tab: TypeMetric;
    /** Sidebar workspace row metric. */
    workspace: TypeMetric;
    /** Sidebar project title metric. */
    projectTitle: TypeMetric;
    /** Sidebar workspace metadata metric. */
    workspaceMetadata: TypeMetric;
    /** Sidebar footer label metric. */
    sidebarFooter: TypeMetric;
    /** Search input metric. */
    searchField: TypeMetric;
    /** Picker option label metric. */
    pickerOption: TypeMetric;
    /** Menu row label metric. */
    menu: TypeMetric;
    /** Small utility text metric. */
    small: TypeMetric;
    /** Small body copy metric. */
    bodySmall: TypeMetric;
    /** Mobile metadata metric. */
    mobileMeta: TypeMetric;
    /** Segmented control label metric. */
    segmented: TypeMetric;
    /** Caption label metric. */
    caption: TypeMetric;
    /** Micro label metric. */
    micro: TypeMetric;
    /** Display title metric. */
    display: TypeMetric;
    /** Mobile reading body metric. */
    mobileBody: TypeMetric;
    /** Mobile navigation / sheet bar title metric. */
    mobileBarTitle: TypeMetric;
    /** Mobile UI label metric. */
    mobileUi: TypeMetric;
  }

  export interface ActionSheetProps extends ComponentHostProps {
    /** Whether the sheet is currently presented. */
    open: boolean;
    /** Sheet header title. */
    title: string;
    /** Show a leading circular back button in the sheet header. */
    showBack?: boolean;
    /** Accessibility label for the back button. */
    backLabel?: string | null;
    /** Accessibility label for the close circle button. */
    closeLabel?: string | null;
    /** Optional sticky footer slot rendered below the scrolling content. */
    footer?: JSX.Element;
    /** Whether the sheet body wraps children in a vertical scroll container; disable for compact action lists. */
    scrollable?: boolean;
    /** Sheet body children (mounted lazily when the sheet opens). */
    children?: JSX.Element;
    /** The sheet requested dismissal (close button, backdrop, Escape, back, or swipe). */
    onClose?: () => void;
    /** The leading back button was pressed to return to a previous sheet. */
    onBack?: () => void;
    /** The sheet finished its exit transition and unmounted its native modal. */
    onDismissed?: () => void;
  }

  /** Reusable mobile bottom-to-top action sheet matching the native Model Sheet geometry. */
  export const ActionSheet: ((props: ActionSheetProps) => JSX.Element);

  export interface AgentIconProps extends ComponentHostProps {
    /** Agent registry key or alias (for example `"claude-code"`, `"codex"`, `"pi"`). */
    name: string;
    /** Square icon size in logical points. */
    size?: number;
  }

  /** Official agent brand SVG mark, falling back to the `bot` icon. Monochrome marks resolve `currentColor` to the reactive text color across light/dark modes while multi-color marks preserve their authored fills. */
  export const AgentIcon: ((props: AgentIconProps) => JSX.Element);

  export interface BadgeProps extends ComponentHostProps {
    /** Badge text label. */
    label: string;
    /** Semantic tone styling the badge fill, border, and ink. */
    tone?: StatusTone;
    /** Show a leading semantic dot. */
    dot?: boolean;
  }

  /** Compact status pill used in titlebar, sidebar, and inspector headers. */
  export const Badge: ((props: BadgeProps) => JSX.Element);

  export interface BrandLogoProps extends ComponentHostProps {
    /** Square brand logo size in logical points. */
    size?: number;
    /** Visual tone (`"brand"` default or `"chrome"` semantic titlebar triad). */
    tone?: BrandLogoTone;
  }

  /** Adaptive light/dark Morino equilateral triad brand mark. */
  export const BrandLogo: ((props: BrandLogoProps) => JSX.Element);

  export interface ButtonProps extends Omit<ComponentHostProps, "accessibilityLabel"> {
    /** Visual variant. */
    variant?: ButtonVariant;
    /** Control height scale. */
    size?: ButtonSize;
    /** Disable interaction and dim opacity. */
    disabled?: boolean;
    /** Mark busy and disable interaction. */
    loading?: boolean;
    /** Accessibility selected state. */
    selected?: boolean;
    /** Optional accessibility label override. */
    accessibilityLabel?: string | null;
    /** Optional text label rendered after children. */
    label?: string | null;
    /** Optional custom child content (icons, spinners, labels). */
    children?: JSX.Element;
    /** The button was pressed. */
    onPress?: () => void;
  }

  /** Shared responsive Dia pill button wrapping `nsh_base::button`. */
  export const Button: ((props: ButtonProps) => JSX.Element);

  export interface CardProps extends ComponentHostProps {
    /** Surface role (`pane`, `card`, or `inset`). */
    surface?: CardSurface;
    /** Card body children. */
    children?: JSX.Element;
  }

  /** Dia surface container matching `ui/kit/src/surface.rs`. */
  export const Card: ((props: CardProps) => JSX.Element);

  export interface FieldProps extends Omit<ComponentHostProps, "accessibilityLabel"> {
    /** Optional caption displayed above the input. */
    label?: string | null;
    /** Controlled input text value. */
    value: string;
    /** Optional placeholder hint. */
    placeholder?: string | null;
    /** Optional validation error message (takes precedence over `help`). */
    error?: string | null;
    /** Optional supporting help message. */
    help?: string | null;
    /** Optional accessibility label override. */
    accessibilityLabel?: string | null;
    /** Text value changed. */
    onChange?: (event: { value: string }) => void;
    /** Submit key pressed inside the field. */
    onSubmit?: () => void;
  }

  /** Labeled text input field with help and error copy. */
  export const Field: ((props: FieldProps) => JSX.Element);

  export interface FileIconProps extends ComponentHostProps {
    /** File name used to look up the Catppuccin icon. */
    name: string;
    /** Square icon size in logical points. */
    size?: number;
  }

  /** Catppuccin file icon with reactive light/dark flavor. */
  export const FileIcon: ((props: FileIconProps) => JSX.Element);

  export interface FolderIconProps extends ComponentHostProps {
    /** Folder name used to look up the Catppuccin icon. */
    name: string;
    /** Whether the folder is currently expanded. */
    expanded: boolean;
    /** Square icon size in logical points. */
    size?: number;
  }

  /** Catppuccin folder icon with reactive open/closed and light/dark flavor. */
  export const FolderIcon: ((props: FolderIconProps) => JSX.Element);

  export interface IconProps extends ComponentHostProps {
    /** Registered semantic icon name. */
    name: IconName;
    /** Square icon size in logical points. */
    size?: number;
    /** Optional tint color override (defaults to the unified icon color). */
    tintColor?: string | null;
  }

  /** Shared Tabler SVG icon rendered natively from `morino-ui-kit`. */
  export const Icon: ((props: IconProps) => JSX.Element);

  export interface IconButtonProps extends ComponentHostProps {
    /** Registered icon name rendered inside the button. */
    icon: IconName;
    /** Accessibility label describing the action. */
    label: string;
    /** Control box size ladder (`sm`, `md`, `lg`). */
    size?: IconButtonSize;
    /** Optional explicit icon glyph size override. */
    iconSize?: number | null;
    /** Selected visual state. */
    selected?: boolean;
    /** Disable presses and dim opacity. */
    disabled?: boolean;
    /** Spin the icon glyph continuously while true. */
    spinning?: boolean;
    /** Icon tint tone. */
    tone?: IconButtonTone;
    /** The icon button was pressed. */
    onPress?: () => void;
  }

  /** Unified responsive icon button backed directly by `ui/kit` design metrics. */
  export const IconButton: ((props: IconButtonProps) => JSX.Element);

  export interface ListRowProps extends ComponentHostProps {
    /** Primary row title. */
    title: string;
    /** Optional secondary subtitle line. */
    subtitle?: string | null;
    /** Optional leading slot element (icon, avatar, status dot). */
    leading?: JSX.Element;
    /** Optional trailing slot element (check, badge, chevron). */
    trailing?: JSX.Element;
    /** Mark row as selected. */
    selected?: boolean;
    /** Disable interaction and dim opacity. */
    disabled?: boolean;
    /** The row was pressed. */
    onPress?: () => void;
  }

  /** Unified responsive selectable row for action sheets, popovers, and lists. */
  export const ListRow: ((props: ListRowProps) => JSX.Element);

  export interface ProgressRingProps extends ComponentHostProps {
    /** Fill fraction in `0.0..=1.0`, or `None` for an empty/indeterminate ring. */
    ratio?: number | null;
    /** Square ring diameter in logical points. */
    size?: number;
    /** Semantic color tone (`idle`/`running` -> Accent, `warning` -> Warning, `error` -> Danger). */
    tone?: StatusTone;
  }

  /** Shared circular progress ring rendered natively from `morino-ui-kit`. */
  export const ProgressRing: ((props: ProgressRingProps) => JSX.Element);

  export interface SpinnerProps extends ComponentHostProps {
    /** Icon glyph rotated as a loading spinner. */
    name?: IconName;
    /** Square spinner size in logical points. */
    size?: number;
    /** Optional tint color override (defaults to the unified icon color). */
    tintColor?: string | null;
  }

  /** Smooth GPU-rotated loading spinner honoring reduced motion. */
  export const Spinner: ((props: SpinnerProps) => JSX.Element);

  export interface StatusDotProps extends ComponentHostProps {
    /** Semantic status tone. */
    tone: StatusTone;
    /** Dot diameter in logical points. */
    size?: number;
    /** Enable pulsing halo while `tone == "running"`. */
    pulse?: boolean;
  }

  /** Small semantic status dot with a concentric circular ripple while running. */
  export const StatusDot: ((props: StatusDotProps) => JSX.Element);

  export interface SwitchProps extends Omit<ComponentHostProps, "accessibilityLabel"> {
    /** Controlled on/off state. */
    checked: boolean;
    /** Whether the switch ignores interaction. */
    disabled?: boolean;
    /** Accessibility label describing the toggled setting. */
    accessibilityLabel?: string | null;
    /** Requested checked state after user activation. */
    onChange?: (event: { value: boolean }) => void;
  }

  /** Shared native pill toggle switch wrapping `nsh_base::switch()` and Morino tokens. */
  export const Switch: ((props: SwitchProps) => JSX.Element);

  export interface WaveDotsProps extends ComponentHostProps {
    /** Diameter of each wave dot in logical points. */
    dotSize?: number;
    /** Total vertical bounce track height in logical points. */
    trackHeight?: number;
    /** Whether the wave animation is active. */
    active?: boolean;
  }

  /** Shared three-dot wave activity indicator rendered natively from `morino-ui-kit`. */
  export const WaveDots: ((props: WaveDotsProps) => JSX.Element);

  /** Product SVG icon registry exported from `morino-ui-kit`. */
  export interface KitIconsModule {
    /** Returns the Morino brand mark SVG adapted for light or dark appearance. */
    brandMark(dark: boolean): string;
    /** Returns the SVG markup for a semantic icon name or alias. */
    markup(name: string): string | null;
    /** Returns the official multi-color brand SVG markup for an agent key or alias. */
    agentMark(key: string): string | null;
    /** Returns the Catppuccin SVG markup for a file name in light or dark flavor. */
    fileIcon(name: string, dark: boolean): string;
    /** Returns the Catppuccin SVG markup for a folder name and expansion state. */
    folderIcon(name: string, expanded: boolean, dark: boolean): string;
    /** Resolves an arbitrary name to a canonical icon registry key if registered. */
    resolve(name: string): string;
    /** Returns whether an icon name or alias exists in the Rust registry. */
    has(name: string): boolean;
    /** Returns all canonical icon names registered in `crate::icons::DRAWINGS`. */
    names(): (string)[];
    /** Returns all semantic `IconName` enum values exposed to TypeScript. */
    iconNames(): (IconName)[];
  }

  /** Product SVG icon registry exported from `morino-ui-kit`. */
  export const KitIcons: KitIconsModule;

  /** Shell material opacity and gating policy exported from `morino-ui-kit`. */
  export interface KitMaterialModule {
    /** Returns the shared material opacity and sky gradient constants. */
    constants(): MaterialConstants;
    /** Returns whether native material translucency is active for the given host and mode. */
    enabled(requested: boolean, reduceTransparency: boolean, mode: MaterialWindowMode, host: MaterialHost): boolean;
    /** Computes effective shell tint opacity over the native backdrop. */
    shellOpacity(intensityPercent: number, host: MaterialHost, dark: boolean): number;
    /** Computes sky gradient opacity scaling for the requested intensity percentage. */
    skyOpacity(intensityPercent: number): number;
    /** Computes unified content canvas opacity for the given vibrancy state and appearance. */
    canvasOpacity(enabled: boolean, dark: boolean): number;
  }

  /** Shell material opacity and gating policy exported from `morino-ui-kit`. */
  export const KitMaterial: KitMaterialModule;

  /** Design token module exported from `morino-ui-kit`. */
  export interface KitTokensModule {
    /** Returns the 7 theme presets sourced from `design::PRESET_PALETTES`. */
    themePresets(): (ThemePresetMeta)[];
    /** Returns layout geometry and breakpoint tokens. */
    layout(): LayoutTokens;
    /** Returns corner radius tokens. */
    shape(): ShapeTokens;
    /** Returns bundled font families, default CSS stacks, and base sizes. */
    fonts(): FontTokens;
    /** Returns typography size and line-height tokens. */
    typography(): TypographyTokens;
    /** Returns translucent semantic surface alpha percentages. */
    surface(): SurfaceTokens;
    /** Returns shared motion timings, spring parameters, and distances. */
    motion(): MotionTokens;
    /** Returns paired desktop/mobile responsive metrics from `design::dimension` and `design::shape`. */
    responsive(): ResponsiveTokens;
    /** Returns all supported theme preset identifiers. */
    themePresetIds(): (ThemePresetId)[];
    /** Returns all supported appearance modes. */
    appearanceModes(): (AppearanceMode)[];
    /** Returns all supported status dot/badge tones. */
    statusTones(): (StatusTone)[];
    /** Returns all supported button visual variants. */
    buttonVariants(): (ButtonVariant)[];
    /** Returns all supported button sizes. */
    buttonSizes(): (ButtonSize)[];
    /** Returns all supported card surface roles. */
    cardSurfaces(): (CardSurface)[];
  }

  /** Design token module exported from `morino-ui-kit`. */
  export const KitTokens: KitTokensModule;
}
