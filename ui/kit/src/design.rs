//! Octarium visual contract: palette, surfaces, metrics, motion tokens, and NSH font weights.
//!
//! Values come from `DESIGN.md`,
//! not framework defaults. RGB roles are opaque fallback colors; material alpha
//! applies only to background fills, never foreground subtrees. Native decoration,
//! application state, persisted appearance choices and layout selection are
//! deliberately outside this module. The GPUI compatibility palette is not
//! silently restyled by adding this contract.

/// Presentation severity authored by the feedback source, never inferred from
/// translated text. Delivery, logging and recovery stay with their owners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeedbackLevel {
    Error,
    Warning,
    Info,
}

impl FeedbackLevel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Error => "circle-x",
            Self::Warning => "triangle-alert",
            Self::Info => "info",
        }
    }
    pub const fn color(self) -> ColorRole {
        match self {
            Self::Error => ColorRole::Danger,
            Self::Warning => ColorRole::Warning,
            Self::Info => ColorRole::Accent,
        }
    }
}

/// A semantic light/dark pair, encoded as opaque 24-bit RGB.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ColorPair {
    pub light: u32,
    pub dark: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ColorRole {
    Shell,
    Pane,
    Chrome,
    Inset,
    Raised,
    Hover,
    SelectedRow,
    Text,
    Body,
    ReadingHeading,
    InlineCode,
    ReplyAction,
    ReplyActionHover,
    TabActive,
    TabInactive,
    SidebarGroup,
    Muted,
    Quiet,
    Border,
    SoftBorder,
    InputBorder,
    Accent,
    AccentHover,
    Link,
    OnAccent,
    Selection,
    SelectionBorder,
    Focus,
    Success,
    SuccessSurface,
    Warning,
    Danger,
    OnDanger,
    DangerSurface,
    DangerWash,
    StopMark,
    /// Git change tint: added or untracked content.
    GitAdded,
    /// Git change tint: modified content.
    GitModified,
    /// Git change tint: deleted content.
    GitDeleted,
    /// Git change tint: renamed or copied content.
    GitRenamed,
    /// Git change tint: an unresolved conflict.
    GitConflict,
    GitLaneBlue,
    GitLaneViolet,
    GitLaneGreen,
    GitLaneAmber,
    GitLaneCyan,
    GitLaneRose,
    Overlay,
    WindowEdge,
    UserMessage,
    UserMessageBorder,
    SecondaryControl,
    AttachmentRemove,
    AttachmentRemoveHover,
    AttachmentRemoveInk,
    Composer,
    ComposerBorder,
    ControlThumb,
}

/// The preview's semantic palette, with no per-feature color literals.
pub const fn color(role: ColorRole) -> ColorPair {
    let (light, dark) = match role {
        ColorRole::Shell => (0xcde3f0, 0x213443),
        ColorRole::Pane => (0xf4f8fc, 0x19252d),
        ColorRole::Chrome => (0xf1f7fc, 0x253440),
        ColorRole::Inset => (0xe8f0f6, 0x1f2d37),
        ColorRole::Hover => (0xe4edf4, 0x283844),
        ColorRole::Raised => (0xdbe7f0, 0x334552),
        ColorRole::SelectedRow => (0xf6faff, 0x455965),
        ColorRole::Text | ColorRole::ReadingHeading | ColorRole::TabActive => (0x242729, 0xeef4f7),
        ColorRole::Body
        | ColorRole::InlineCode
        | ColorRole::ReplyActionHover
        | ColorRole::SecondaryControl
        | ColorRole::StopMark => (0x242729, 0xeef4f7),
        ColorRole::Muted
        | ColorRole::ReplyAction
        | ColorRole::TabInactive
        | ColorRole::SidebarGroup => (0x59646b, 0xb1bfc8),
        ColorRole::Quiet => (0x647781, 0xa0b7c6),
        ColorRole::Border | ColorRole::SoftBorder | ColorRole::InputBorder => (0x183245, 0xd3ebff),
        ColorRole::Accent => (0x338fc6, 0x56aaff),
        ColorRole::AccentHover => (0x1677af, 0x72b9ff),
        ColorRole::Link => (0x096a9b, 0x91d3fa),
        ColorRole::OnAccent => (0xffffff, 0x0f1f2b),
        ColorRole::Selection => (0xe2eff9, 0x2a4559),
        ColorRole::SelectionBorder => (0x94c2e0, 0x4b7491),
        ColorRole::Focus => (0x096a9b, 0x56aaff),
        ColorRole::Success => (0x1a7f49, 0x45c985),
        ColorRole::SuccessSurface => (0xe3f3ea, 0x1e3a2f),
        ColorRole::Warning => (0x935e00, 0xe5b55c),
        ColorRole::Danger => (0xa6433b, 0xffaaa1),
        ColorRole::OnDanger => (0xffffff, 0x152330),
        ColorRole::DangerSurface => (0xf8e7e6, 0x43292d),
        ColorRole::DangerWash => (0xc83a32, 0xf2645a),
        // Git tints are their own family: a changed path stays legible on Pane,
        // Inset and Hover in both appearances, and the five kinds read apart at
        // a glance instead of collapsing into one amber warning.
        ColorRole::GitAdded => (0x14723c, 0x4ed48e),
        ColorRole::GitModified => (0x8a5600, 0xe8ba62),
        ColorRole::GitDeleted => (0xa63a33, 0xff9d94),
        ColorRole::GitRenamed => (0x6236b0, 0xc8acf9),
        ColorRole::GitConflict => (0xb0380a, 0xf59969),
        ColorRole::GitLaneBlue => (0x32649c, 0x8db6e2),
        ColorRole::GitLaneViolet => (0x704b9e, 0xbb9ce3),
        ColorRole::GitLaneGreen => (0x33704f, 0x86c4a2),
        ColorRole::GitLaneAmber => (0x975a26, 0xe1ad78),
        ColorRole::GitLaneCyan => (0x287482, 0x7cc6ce),
        ColorRole::GitLaneRose => (0x974b70, 0xd9a0bc),
        ColorRole::Overlay => (0xf1f7fc, 0x253440),
        ColorRole::WindowEdge => (0xc1d5e2, 0x344959),
        ColorRole::UserMessage => (0xa9c9e4, 0x365b78),
        ColorRole::UserMessageBorder => (0x183245, 0xd3ebff),
        ColorRole::AttachmentRemove => (0x142430, 0x142430),
        ColorRole::AttachmentRemoveInk => (0xffffff, 0xffffff),
        ColorRole::AttachmentRemoveHover => (0x243b4d, 0x243b4d),
        ColorRole::Composer => (0xffffff, 0x34424c),
        ColorRole::ComposerBorder => (0xd0dfe9, 0x465a68),
        ColorRole::ControlThumb => (0xffffff, 0xf4f8fc),
    };
    ColorPair { light, dark }
}

/// Existing `Muted` is secondary ink; `Quiet` is reserved for placeholders and hints.
pub const fn opacity(role: ColorRole) -> [f32; 2] {
    match role {
        ColorRole::Text | ColorRole::ReadingHeading | ColorRole::TabActive => [1.0, 1.0],
        ColorRole::Body | ColorRole::InlineCode => [1.0, 0.94],
        ColorRole::ReplyAction => [0.88, 0.72],
        ColorRole::ReplyActionHover => [1.0, 1.0],
        ColorRole::TabInactive => [0.86, 0.74],
        ColorRole::SidebarGroup => [0.92, 0.76],
        ColorRole::Muted => [1.0, 1.0],
        ColorRole::Quiet => [0.86, 0.80],
        ColorRole::Border | ColorRole::SoftBorder => [0.09, 0.13],
        ColorRole::InputBorder => [0.13, 0.16],
        ColorRole::UserMessage => [1.0, 1.0],
        ColorRole::UserMessageBorder => [0.08, 0.12],
        ColorRole::SecondaryControl => [1.0, 0.90],
        ColorRole::AttachmentRemove => [0.84, 0.84],
        ColorRole::StopMark => [1.0, 0.92],
        _ => [1.0, 1.0],
    }
}

/// Per-preset surface hierarchy and container palette for light and dark appearances.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SurfacePalette {
    pub sky_top: ColorPair,
    pub shell: ColorPair,
    pub sky_warm: ColorPair,
    pub pane: ColorPair,
    pub pane_vib: ColorPair,
    pub chrome: ColorPair,
    pub tool_group: ColorPair,
    pub card: ColorPair,
    pub inset: ColorPair,
    pub hover: ColorPair,
    pub raised: ColorPair,
    pub selected_row: ColorPair,
    pub input_active: ColorPair,
    pub input_inactive: ColorPair,
    pub composer_border: ColorPair,
    pub window_edge: ColorPair,
    pub user_message: ColorPair,
    pub ink: ColorPair,
}

const fn cp(light: u32, dark: u32) -> ColorPair {
    ColorPair { light, dark }
}

/// The accent and swatch values one [`octarium_domain::settings::appearance::ThemePreset`]
/// contributes in light and dark.
///
/// Light order is `[primary, hover, active, container, on-container]`; dark order is
/// `[primary, hover, active, on-primary, container, on-container]`. Containers are
/// opaque sRGB mixes of the primary over the Quiet pane (12% light, 17% dark) and
/// foregrounds keep each preset's readable primary identity. The table is embedded,
/// never computed at render time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresetPalette {
    pub label: &'static str,
    pub seed: u32,
    pub light: [&'static str; 5],
    pub dark: [&'static str; 6],
    /// Swatch circle fill `[light, dark]`.
    pub swatch: [&'static str; 2],
    /// Swatch check icon ink `[light, dark]`.
    pub swatch_ink: [&'static str; 2],
    /// Whether the swatch circle needs `ColorRole::InputBorder` to stand out on light surfaces.
    pub swatch_strong_border: bool,
}

pub const PRESET_PALETTES: [PresetPalette; 7] = [
    PresetPalette {
        label: "Original",
        seed: 0x1C1C1E,
        light: ["#1C1C1E", "#2C2C2E", "#111113", "#E8E8EC", "#1C1C1E"],
        dark: [
            "#F2F2F5", "#FFFFFF", "#DCDCE0", "#141416", "#2E2E33", "#F2F2F5",
        ],
        swatch: ["#FFFFFF", "#FFFFFF"],
        swatch_ink: ["#1C1C1E", "#141416"],
        swatch_strong_border: true,
    },
    PresetPalette {
        label: "Blue",
        seed: 0x405F91,
        light: ["#405F91", "#345481", "#284873", "#E4E8EF", "#405F91"],
        dark: [
            "#AAC7FF", "#BDD3FF", "#D0DEFF", "#0A305F", "#323A48", "#AAC7FF",
        ],
        swatch: ["#405F91", "#AAC7FF"],
        swatch_ink: ["#FFFFFF", "#0A305F"],
        swatch_strong_border: false,
    },
    PresetPalette {
        label: "Indigo",
        seed: 0x505F79,
        light: ["#505F79", "#44536C", "#38475F", "#E6E8EC", "#505F79"],
        dark: [
            "#B9C7E4", "#C8D3EB", "#D6DFF1", "#223147", "#353A43", "#B9C7E4",
        ],
        swatch: ["#505F79", "#B9C7E4"],
        swatch_ink: ["#FFFFFF", "#223147"],
        swatch_strong_border: false,
    },
    PresetPalette {
        label: "Violet",
        seed: 0x6750A4,
        light: ["#6750A4", "#5B4597", "#4F378A", "#E8E6F1", "#6750A4"],
        dark: [
            "#CFBCFF", "#DAC9FF", "#E5D6FF", "#381E72", "#393848", "#CFBCFF",
        ],
        swatch: ["#6750A4", "#CFBCFF"],
        swatch_ink: ["#FFFFFF", "#381E72"],
        swatch_strong_border: false,
    },
    PresetPalette {
        label: "Rose",
        seed: 0x8C4A60,
        light: ["#8C4A60", "#7D3F54", "#703448", "#EDE6E9", "#8C4A60"],
        dark: [
            "#FFB0CB", "#FFC1D2", "#FFD0DD", "#541D32", "#41363F", "#FFB0CB",
        ],
        swatch: ["#8C4A60", "#FFB0CB"],
        swatch_ink: ["#FFFFFF", "#541D32"],
        swatch_strong_border: false,
    },
    PresetPalette {
        label: "Amber",
        seed: 0x8B5000,
        light: ["#8B5000", "#7B4600", "#693C00", "#EDE6DE", "#8B5000"],
        dark: [
            "#FFB86E", "#FFC685", "#FFD39D", "#4A2800", "#41372F", "#FFB86E",
        ],
        swatch: ["#8B5000", "#FFB86E"],
        swatch_ink: ["#FFFFFF", "#4A2800"],
        swatch_strong_border: false,
    },
    PresetPalette {
        label: "Green",
        seed: 0x386A20,
        light: ["#386A20", "#2E5E17", "#25520F", "#E3EAE2", "#386A20"],
        dark: [
            "#9CD67D", "#ADE18E", "#BEEBA0", "#143800", "#303C31", "#9CD67D",
        ],
        swatch: ["#386A20", "#9CD67D"],
        swatch_ink: ["#FFFFFF", "#143800"],
        swatch_strong_border: false,
    },
];

/// Resolves the accent and swatch palette for `preset`.
pub const fn preset_palette(
    preset: octarium_domain::settings::appearance::ThemePreset,
) -> &'static PresetPalette {
    &PRESET_PALETTES[preset as usize]
}

/// Resolves the coherent surface palette for `preset` (`None` uses the default Original preset).
pub(crate) const fn surface_palette(
    preset: Option<octarium_domain::settings::appearance::ThemePreset>,
) -> SurfacePalette {
    use octarium_domain::settings::appearance::ThemePreset;
    match preset {
        Some(ThemePreset::Original) | None => SurfacePalette {
            sky_top: cp(0xe6e6e8, 0x222225),
            shell: cp(0xebebed, 0x1b1b1e),
            sky_warm: cp(0xf3f2f0, 0x242426),
            pane: cp(0xfafafa, 0x141416),
            pane_vib: cp(0xfcfcfc, 0x151517),
            chrome: cp(0xf6f6f7, 0x232326),
            tool_group: cp(0xf2f2f4, 0x1c1c1f),
            card: cp(0xf0f0f2, 0x1e1e21),
            inset: cp(0xefeff1, 0x1a1a1d),
            hover: cp(0xeaeaed, 0x262629),
            raised: cp(0xe2e2e6, 0x2f2f33),
            selected_row: cp(0xffffff, 0x3a3a3f),
            input_active: cp(0xffffff, 0x2b2b2f),
            input_inactive: cp(0xf7f7f8, 0x232326),
            composer_border: cp(0xdadade, 0x3e3e43),
            window_edge: cp(0xd2d2d6, 0x2c2c30),
            user_message: cp(0xe4e4e7, 0x333338),
            ink: cp(0x18181b, 0xf0f0f2),
        },
        Some(ThemePreset::Blue) => SurfacePalette {
            sky_top: cp(0xbed7e8, 0x284154),
            shell: cp(0xcde3f0, 0x213443),
            sky_warm: cp(0xf4eee0, 0x323b38),
            pane: cp(0xf4f8fc, 0x19252d),
            pane_vib: cp(0xf6fafe, 0x17242e),
            chrome: cp(0xf1f7fc, 0x253440),
            tool_group: cp(0xedf4f9, 0x1e2b35),
            card: cp(0xeaf1f7, 0x202f3a),
            inset: cp(0xe8f0f6, 0x1f2d37),
            hover: cp(0xe4edf4, 0x283844),
            raised: cp(0xdbe7f0, 0x334552),
            selected_row: cp(0xf6faff, 0x455965),
            input_active: cp(0xffffff, 0x34424c),
            input_inactive: cp(0xf6fafe, 0x2b3842),
            composer_border: cp(0xd0dfe9, 0x465a68),
            window_edge: cp(0xc1d5e2, 0x344959),
            user_message: cp(0xa9c9e4, 0x365b78),
            ink: cp(0x143149, 0xd3ebff),
        },
        Some(ThemePreset::Indigo) => SurfacePalette {
            sky_top: cp(0xccd2e9, 0x2b3250),
            shell: cp(0xdadef0, 0x242940),
            sky_warm: cp(0xf3ede6, 0x36363c),
            pane: cp(0xf5f6fb, 0x1b1e2b),
            pane_vib: cp(0xf7f8fd, 0x191d2b),
            chrome: cp(0xf2f4fa, 0x272c3e),
            tool_group: cp(0xeef0f7, 0x202433),
            card: cp(0xebedf6, 0x222638),
            inset: cp(0xeaecf4, 0x212535),
            hover: cp(0xe5e8f2, 0x2a2f42),
            raised: cp(0xdce0ee, 0x353b4f),
            selected_row: cp(0xf8f9fd, 0x474c63),
            input_active: cp(0xffffff, 0x35394a),
            input_inactive: cp(0xf7f8fd, 0x2d3141),
            composer_border: cp(0xd2d6e7, 0x484e66),
            window_edge: cp(0xc5cbe1, 0x373d56),
            user_message: cp(0xc3cae7, 0x3d4876),
            ink: cp(0x1a2242, 0xd9dffa),
        },
        Some(ThemePreset::Violet) => SurfacePalette {
            sky_top: cp(0xd7ceeb, 0x362b50),
            shell: cp(0xe3dcf2, 0x2c2440),
            sky_warm: cp(0xf5ecee, 0x3a323b),
            pane: cp(0xf7f5fb, 0x201b2b),
            pane_vib: cp(0xf8f7fd, 0x1f192b),
            chrome: cp(0xf4f2fa, 0x2e273e),
            tool_group: cp(0xf1eef8, 0x262033),
            card: cp(0xeeebf6, 0x292238),
            inset: cp(0xede9f4, 0x272135),
            hover: cp(0xe9e5f2, 0x312a42),
            raised: cp(0xe1dcee, 0x3d354f),
            selected_row: cp(0xf9f7fd, 0x4f4763),
            input_active: cp(0xffffff, 0x3c354a),
            input_inactive: cp(0xf8f7fd, 0x332d41),
            composer_border: cp(0xd8d2e7, 0x514866),
            window_edge: cp(0xcec5e1, 0x403756),
            user_message: cp(0xcfc5e8, 0x4f3d78),
            ink: cp(0x261943, 0xe2d9fa),
        },
        Some(ThemePreset::Rose) => SurfacePalette {
            sky_top: cp(0xe9ccd5, 0x4f2b36),
            shell: cp(0xf0dae0, 0x40242c),
            sky_warm: cp(0xf7efe4, 0x3d3330),
            pane: cp(0xfbf5f7, 0x2b1b20),
            pane_vib: cp(0xfdf7f9, 0x2b191f),
            chrome: cp(0xfaf2f4, 0x3e272e),
            tool_group: cp(0xf7eef1, 0x332026),
            card: cp(0xf6ebee, 0x372229),
            inset: cp(0xf4eaed, 0x352127),
            hover: cp(0xf2e5e9, 0x422a31),
            raised: cp(0xeedce2, 0x4f363d),
            selected_row: cp(0xfdf8f9, 0x62474f),
            input_active: cp(0xffffff, 0x4a353c),
            input_inactive: cp(0xfdf7f9, 0x402d33),
            composer_border: cp(0xe7d2d9, 0x664851),
            window_edge: cp(0xe1c5ce, 0x563740),
            user_message: cp(0xe7c5cf, 0x703b4b),
            ink: cp(0x421a26, 0xf9d9e3),
        },
        Some(ThemePreset::Amber) => SurfacePalette {
            sky_top: cp(0xe6d7c3, 0x4f402b),
            shell: cp(0xede1d1, 0x403424),
            sky_warm: cp(0xf8f3e3, 0x3a372f),
            pane: cp(0xfbf8f5, 0x2b241b),
            pane_vib: cp(0xfdfaf7, 0x2b2419),
            chrome: cp(0xfaf7f2, 0x3e3427),
            tool_group: cp(0xf7f4ee, 0x332b20),
            card: cp(0xf6f1eb, 0x372f23),
            inset: cp(0xf4f0ea, 0x352d22),
            hover: cp(0xf2ede5, 0x41382b),
            raised: cp(0xeee6dc, 0x4f4436),
            selected_row: cp(0xfdfbf8, 0x625747),
            input_active: cp(0xffffff, 0x4a4136),
            input_inactive: cp(0xfdfaf7, 0x40382d),
            composer_border: cp(0xe7ded2, 0x655948),
            window_edge: cp(0xe1d5c5, 0x554938),
            user_message: cp(0xe2d1b8, 0x614e33),
            ink: cp(0x42311a, 0xf9ecd9),
        },
        Some(ThemePreset::Green) => SurfacePalette {
            sky_top: cp(0xc6e4c3, 0x2e4f2b),
            shell: cp(0xd3ecd1, 0x274024),
            sky_warm: cp(0xf4f1e2, 0x363a31),
            pane: cp(0xf6fbf5, 0x1c2b1b),
            pane_vib: cp(0xf7fcf7, 0x1b2b19),
            chrome: cp(0xf3faf2, 0x293e27),
            tool_group: cp(0xeff7ee, 0x223320),
            card: cp(0xedf5ec, 0x243723),
            inset: cp(0xebf4ea, 0x233522),
            hover: cp(0xe7f2e6, 0x2d412b),
            raised: cp(0xdeeddd, 0x384f36),
            selected_row: cp(0xf8fdf8, 0x496247),
            input_active: cp(0xffffff, 0x374a36),
            input_inactive: cp(0xf7fcf7, 0x2f402d),
            composer_border: cp(0xd5e6d3, 0x4b6548),
            window_edge: cp(0xc8e0c6, 0x3a5538),
            user_message: cp(0xbde1ba, 0x376133),
            ink: cp(0x1e411b, 0xdcf9d9),
        },
    }
}

/// Shell, canvas, card and floating-panel paints, independent of interaction ink.
pub mod surfaces {
    use octarium_domain::settings::appearance::ThemePreset;

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub enum SurfaceMode {
        Vibrancy,
        #[default]
        Solid,
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum SurfaceRole {
        Shell,
        Canvas,
        Card,
        Popover,
        Modal,
        DialogField,
        ToolGroup,
        InputActive,
        InputInactive,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) struct Paint {
        pub rgb: u32,
        pub alpha: f32,
    }

    pub(crate) struct Palette {
        pub fill: [Paint; 2],
        pub edge: [Paint; 2],
    }

    const fn paint(rgb: u32, alpha: f32) -> Paint {
        Paint { rgb, alpha }
    }

    pub(crate) const fn palette(mode: SurfaceMode, role: SurfaceRole, tint: f32) -> Palette {
        palette_for(None, mode, role, tint)
    }

    pub(crate) const fn palette_for(
        preset: Option<ThemePreset>,
        mode: SurfaceMode,
        role: SurfaceRole,
        tint: f32,
    ) -> Palette {
        use SurfaceMode::{Solid, Vibrancy};
        use SurfaceRole::{
            Canvas, Card, DialogField, InputActive, InputInactive, Modal, Popover, Shell, ToolGroup,
        };
        let p = super::surface_palette(preset);
        let (light, dark) = match (mode, role) {
            (Solid, Shell) => (paint(p.shell.light, 1.0), paint(p.shell.dark, 1.0)),
            (Solid, Canvas) => (paint(p.pane.light, 1.0), paint(p.pane.dark, 1.0)),
            (Solid, Card) => (paint(p.card.light, 1.0), paint(p.card.dark, 1.0)),
            (Solid, Popover | Modal) => (paint(p.chrome.light, 1.0), paint(p.chrome.dark, 1.0)),
            (Solid, DialogField) => (paint(p.inset.light, 1.0), paint(p.inset.dark, 1.0)),
            (Vibrancy, DialogField) => (paint(p.ink.light, 0.055), paint(p.ink.dark, 0.055)),
            (Solid, ToolGroup) => (
                paint(p.tool_group.light, 1.0),
                paint(p.tool_group.dark, 1.0),
            ),
            (Vibrancy, ToolGroup) => (paint(p.ink.light, 0.04), paint(p.ink.dark, 0.045)),
            (Solid, InputActive) => (
                paint(p.input_active.light, 1.0),
                paint(p.input_active.dark, 1.0),
            ),
            (Vibrancy, InputActive) => (
                paint(p.input_active.light, 0.94),
                paint(p.input_active.dark, 0.90),
            ),
            (Solid, InputInactive) => (
                paint(p.input_inactive.light, 1.0),
                paint(p.input_inactive.dark, 1.0),
            ),
            (Vibrancy, InputInactive) => (
                paint(p.input_inactive.light, 0.84),
                paint(p.input_inactive.dark, 0.78),
            ),
            (Vibrancy, Shell) => {
                let alpha = super::material::shell_opacity(tint);
                (paint(p.shell.light, alpha), paint(p.shell.dark, alpha))
            }
            (Vibrancy, Canvas) => (paint(p.pane_vib.light, 0.88), paint(p.pane_vib.dark, 0.84)),
            (Vibrancy, Card) => (paint(p.ink.light, 0.03), paint(p.ink.dark, 0.035)),
            (Vibrancy, Popover) => (paint(p.chrome.light, 0.95), paint(p.chrome.dark, 0.92)),
            (Vibrancy, Modal) => (paint(p.pane.light, 1.0), paint(p.chrome.dark, 1.0)),
        };
        let (light_edge, dark_edge) = match (mode, role) {
            (_, Shell) => (0.0, 0.0),
            (_, Canvas) => (0.10, 0.11),
            (_, Card) => (0.09, 0.11),
            (_, Popover | Modal) => (0.12, 0.15),
            (_, DialogField) => (0.11, 0.13),
            (_, ToolGroup) => (0.09, 0.10),
            (_, InputActive) => (0.14, 0.18),
            (_, InputInactive) => (0.09, 0.11),
        };
        Palette {
            fill: [light, dark],
            edge: [paint(p.ink.light, light_edge), paint(p.ink.dark, dark_edge)],
        }
    }

    const fn blend_channel(fg: u32, bg: u32, alpha: f32) -> u32 {
        let value = fg as f32 * alpha + bg as f32 * (1.0 - alpha) + 0.5;
        if value <= 0.0 {
            0
        } else if value >= 255.0 {
            255
        } else {
            value as u32
        }
    }

    const fn blend_rgb(fg: u32, bg: u32, alpha: f32) -> u32 {
        let r = blend_channel((fg >> 16) & 0xff, (bg >> 16) & 0xff, alpha);
        let g = blend_channel((fg >> 8) & 0xff, (bg >> 8) & 0xff, alpha);
        let b = blend_channel(fg & 0xff, bg & 0xff, alpha);
        (r << 16) | (g << 8) | b
    }

    /// Opaque canvas-matched RGB stops `[light, dark]` used at the opaque edge
    /// of scrolling fade scrims so content dissolves smoothly without a hard
    /// clip edge in either Solid or Vibrancy mode.
    pub(crate) const fn canvas_fade_fill(
        preset: Option<ThemePreset>,
        mode: SurfaceMode,
    ) -> [Paint; 2] {
        let canvas = palette_for(preset, mode, SurfaceRole::Canvas, 0.0).fill;
        match mode {
            SurfaceMode::Solid => canvas,
            SurfaceMode::Vibrancy => {
                let p = super::surface_palette(preset);
                [
                    paint(
                        blend_rgb(canvas[0].rgb, p.shell.light, canvas[0].alpha),
                        1.0,
                    ),
                    paint(blend_rgb(canvas[1].rgb, p.shell.dark, canvas[1].alpha), 1.0),
                ]
            }
        }
    }
}

/// Modern shell tint over native BehindWindow material. The app shell replaces
/// this translucent fill with the opaque Shell role for accessibility/full screen.
pub mod material {
    pub const SHELL_TINT: f32 = 0.72;
    const SHELL_OPACITY_FLOOR: f32 = 0.58;
    // AppKit's `HUDWindow` material keeps a native frosted tint under our fill
    // (0.48 light, 0.40 dark, at the same 30pt blur radius as GPUI's stripped
    // `BlurredView`). Solving `(1 - sys) * (1 - app) = 1 - gpui` aligns
    // AppKit's effective desktop transmission 1:1 with GPUI across 0..=100%.
    const APPKIT_BACKDROP_LIGHT_ALPHA: f32 = 0.48;
    const APPKIT_BACKDROP_DARK_ALPHA: f32 = 0.40;
    const APPKIT_SHELL_OPACITY_FLOOR_LIGHT: f32 =
        1.0 - (1.0 - SHELL_OPACITY_FLOOR) / (1.0 - APPKIT_BACKDROP_LIGHT_ALPHA);
    const APPKIT_SHELL_OPACITY_FLOOR_DARK: f32 =
        1.0 - (1.0 - SHELL_OPACITY_FLOOR) / (1.0 - APPKIT_BACKDROP_DARK_ALPHA);

    /// Keep foreground chrome readable over the desktop at every tint level.
    pub const fn shell_opacity(tint: f32) -> f32 {
        opacity_from_floor(SHELL_OPACITY_FLOOR, tint)
    }

    pub const fn appkit_shell_opacity(tint: f32, dark: bool) -> f32 {
        let floor = if dark {
            APPKIT_SHELL_OPACITY_FLOOR_DARK
        } else {
            APPKIT_SHELL_OPACITY_FLOOR_LIGHT
        };
        opacity_from_floor(floor, tint)
    }

    const fn opacity_from_floor(floor: f32, tint: f32) -> f32 {
        floor + (1.0 - floor) * tint
    }

    /// The reading plane keeps a contrast floor even at minimum frosting.
    pub const fn workspace_tint(
        intensity: octarium_domain::settings::material::MaterialIntensity,
        dark: bool,
    ) -> f32 {
        let floor = if dark { 0.70 } else { 0.78 };
        floor + (1.0 - floor) * shell_tint(intensity)
    }

    /// Stronger frosting covers more of the native material with the shell tint;
    /// it does not claim control of the platform-owned blur radius.
    pub const fn shell_tint(
        intensity: octarium_domain::settings::material::MaterialIntensity,
    ) -> f32 {
        intensity.percent() as f32 / 100.0
    }
}

/// Translucent alpha-blended surface tokens and host accent colors.
pub mod surface {
    use super::ColorPair;

    pub const INK_LIGHT: u32 = 0x161a20;
    pub const INK_DARK: u32 = 0xf0f4f8;
    pub const SCRIM_LIGHT: u32 = 0x12161c;
    pub const SCRIM_DARK: u32 = 0x000000;
    pub const MODAL_SCRIM_ALPHA: f32 = 0.48;
    pub const VIEWER_SCRIM_LIGHT_ALPHA: f32 = 0.72;
    pub const VIEWER_SCRIM_DARK_ALPHA: f32 = 0.84;
    pub const DRAWER_SCRIM_LIGHT_ALPHA: f32 = 0.18;
    pub const DRAWER_SCRIM_DARK_ALPHA: f32 = 0.42;

    pub const WASH: [f32; 2] = [0.055, 0.055];
    pub const TILE: [f32; 2] = [0.067, 0.08];
    pub const LINE: [f32; 2] = [0.09, 0.13];
    pub const SHADE_SHADOW: u32 = 0x161a20;
    pub const FLOAT_SHADOW: u32 = 0x161a20;
    pub const POPOVER_SHADOW: u32 = 0x0e1217;
    pub const INACTIVE_PANE_HEADER_OPACITY: f32 = 0.68;

    pub const REST_LIGHT_ALPHA: f32 = 0.055;
    pub const REST_DARK_ALPHA: f32 = 0.055;
    pub const HOVER_LIGHT_ALPHA: f32 = 0.06;
    pub const HOVER_DARK_ALPHA: f32 = 0.065;
    pub const RAISED_LIGHT_ALPHA: f32 = 0.095;
    pub const RAISED_DARK_ALPHA: f32 = 0.12;
    pub const BORDER_LIGHT_ALPHA: f32 = 0.09;
    pub const BORDER_DARK_ALPHA: f32 = 0.13;
    pub const FOCUS_LIGHT_ALPHA: f32 = 0.18;
    pub const FOCUS_DARK_ALPHA: f32 = 0.16;

    // Adaptive neutral glass: [Light navy-slate, Dark ice].
    pub const GLASS_FILL: [f32; 2] = [0.055, 0.055];
    pub const GLASS_EDGE: [f32; 2] = [0.09, 0.13];
    pub const GLASS_ACTIVE: [f32; 2] = [0.095, 0.13];
    pub const BADGE_FILL: [f32; 2] = [0.055, 0.055];
    pub const BADGE_EDGE: [f32; 2] = [0.09, 0.13];
    pub const GROOVE_EDGE: [f32; 2] = [0.09, 0.13];
    pub const WORKSPACE_SELECTED: [f32; 2] = [0.09, 0.10];
    pub const WORKSPACE_SELECTED_EDGE: [f32; 2] = [0.11, 0.13];
    pub const FOOTER_HOVER_EDGE: [f32; 2] = [0.12, 0.14];
    pub const TAB_EDGE: [f32; 2] = [0.11, 0.13];
    pub const TAB_INACTIVE_FILL: [f32; 2] = [0.055, 0.055];
    pub const TAB_INACTIVE_EDGE: [f32; 2] = [0.09, 0.11];
    pub const DRAWER_TAB_EDGE: [f32; 2] = [0.11, 0.13];
    pub const CANVAS_RESIZE_HOVER: f32 = 0.36;
    pub const CANVAS_RESIZE_DRAG: f32 = 1.0;
    pub const INLINE_CODE_FILL: [f32; 2] = [0.055, 0.07];
    pub const TOOL_HOVER_EDGE: [f32; 2] = [0.105, 0.13];
    pub const COMPOSER_IDLE_EDGE: [f32; 2] = [0.09, 0.13];
    pub const COMPOSER_FOCUS_EDGE: [f32; 2] = [0.24, 0.24];
    pub const COMPOSER_ACTION_FILL: [f32; 2] = [0.067, 0.08];
    pub const COMPOSER_ACTION_EDGE: [f32; 2] = [0.10, 0.13];
    pub const COMPOSER_INACTIVE_INK: f32 = 0.55;
    pub const INSPECTOR_ACCENT_FILL: f32 = 0.16;
    pub const TREE_GUIDE: [f32; 2] = [0.09, 0.12];

    pub const GHOST_HOVER: [f32; 2] = [0.055, 0.06];
    pub const GROOVE: [f32; 2] = [0.055, 0.055];
    pub const ACTION_EDGE: [f32; 2] = [0.09, 0.13];
    pub const ACTION_HOVER: [f32; 2] = [0.09, 0.12];
    pub const ACTIVE_TAB: [f32; 2] = [0.095, 0.12];
    pub const BADGE: [f32; 2] = [0.055, 0.06];
    pub const TOOL_HOVER: [f32; 2] = [0.055, 0.06];
    pub const MEDIA_EDGE: [f32; 2] = [0.10, 0.13];
    pub const PREVIEW_EDGE: [f32; 2] = [0.12, 0.14];
    pub const REMOVE_EDGE: [f32; 2] = [0.15, 0.15];
    pub const STOP_FILL: [f32; 2] = [0.067, 0.08];
    pub const STOP_EDGE: [f32; 2] = [0.09, 0.13];
    pub const STOP_HOVER: [f32; 2] = [0.095, 0.13];
    pub const RING_TRACK: [f32; 2] = [0.12, 0.15];
    pub const DANGER_FILL: f32 = 0.16;
    pub const DANGER_HOVER: f32 = 0.24;
    pub const DANGER_EDGE: f32 = 0.35;
    pub const DANGER_GHOST: f32 = 0.14;
    pub const ACCENT_SELECTED: f32 = 0.14;
    pub const FIELD_FOCUS: f32 = 0.70;
    pub const DIFF_ADD_FILL_ALPHA: f32 = 0.11;
    pub const DIFF_HEADER_FILL_ALPHA: f32 = 0.12;
    pub const DIFF_INLINE_HIGHLIGHT_ALPHA: f32 = 0.24;
    pub const SELECTION_FILL_ALPHA: f32 = 0.14;
    pub const SELECTION_BORDER_ALPHA: f32 = 0.36;
    pub const DRAG_SHADOW_LIGHT: u32 = 0x06101a;
    pub const DRAG_SHADOW_DARK: u32 = 0x02060c;
    pub const DRAG_SHADOW_LIGHT_ALPHA: f32 = 0.34;
    pub const DRAG_SHADOW_DARK_ALPHA: f32 = 0.62;
    pub const DRAG_INNER_HIGHLIGHT_LIGHT_ALPHA: f32 = 0.36;
    pub const DRAG_INNER_HIGHLIGHT_DARK_ALPHA: f32 = 0.16;
    pub const DRAG_SHEEN_LIGHT_ALPHA: f32 = 0.16;
    pub const DRAG_SHEEN_DARK_ALPHA: f32 = 0.14;

    pub const HOST_PALETTE: [ColorPair; 4] = [
        ColorPair {
            light: 0x2f6fae,
            dark: 0x9bbfe0,
        },
        ColorPair {
            light: 0x7a4fb0,
            dark: 0xc6a6e6,
        },
        ColorPair {
            light: 0x9a6a00,
            dark: 0xe0b25a,
        },
        ColorPair {
            light: 0x1f6a3a,
            dark: 0x9bc79d,
        },
    ];

    pub const fn host_color(index: usize) -> ColorPair {
        HOST_PALETTE[index % HOST_PALETTE.len()]
    }
}

pub mod space {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    /// Unified mobile spacing & rhythm tokens (4pt/2pt base grid).
    pub const MOBILE_PAGE_X: f32 = 16.0;
    pub const MOBILE_COMPOSER_X: f32 = 12.0;
    pub const MOBILE_COMPOSER_BOTTOM: f32 = 10.0;
    pub const MOBILE_SECTION_GAP: f32 = 12.0;
    pub const MOBILE_GROUP_GAP: f32 = 16.0;
    pub const MOBILE_LIST_GAP: f32 = 4.0;
    pub const MOBILE_ROW_INSET_X: f32 = 14.0;
    pub const MOBILE_ROW_INSET_Y: f32 = 10.0;
    pub const MOBILE_ROW_TEXT_GAP: f32 = 6.0;
    pub const MOBILE_INLINE_GAP: f32 = 6.0;
    pub const MOBILE_META_GAP: f32 = 12.0;
    pub const MOBILE_TOOLBAR_GAP: f32 = 8.0;
    pub const MOBILE_ACTION_GAP: f32 = 4.0;
}

pub mod shape {
    pub const CONTROL: f32 = 8.0;
    pub const INPUT: f32 = CARD;
    pub const CARD: f32 = 12.0;
    pub const DIALOG: f32 = 15.0;
    pub const TAB: f32 = CONTROL;
    pub const COMPOSER: f32 = 19.0;
    pub const MOBILE_CONTROL: f32 = 10.0;
    pub const MOBILE_DIALOG_ACTION: f32 = 12.0;
    pub const MOBILE_INPUT: f32 = 12.0;
    pub const MOBILE_COMPOSER_CONTROL: f32 = 10.0;
    pub const MOBILE_ROW: f32 = 12.0;
    pub const MOBILE_HEADER_BADGE: f32 = 4.0;
    pub const MOBILE_CARD: f32 = 16.0;
    pub const MOBILE_MEDIA: f32 = 12.0;
    pub const MOBILE_TOOL_GROUP: f32 = 12.0;
    pub const MOBILE_SEGMENTED_TRACK: f32 = 13.0;
    pub const MOBILE_SEGMENTED: f32 = 10.0;
    pub const MOBILE_COMPOSER: f32 = 22.0;
    pub const MOBILE_DIALOG: f32 = 22.0;
    pub const COMPOSER_CONTROL: f32 = 8.0;
    pub const INLINE: f32 = 4.5;
    pub const BRANCH: f32 = 6.0;
    pub const WORKSPACE_ROW: f32 = 8.0;
    pub const KEYCAP: f32 = 5.0;
    pub const FULL: f32 = 999.0;
    pub const MESSAGE: f32 = 24.0;
    pub const MOBILE_MESSAGE: f32 = 18.0;
    /// The trailing corner that gives a right-aligned user bubble its direction.
    pub const MESSAGE_TAIL: f32 = 6.0;
    pub const TOOL_GROUP: f32 = 8.0;
    pub const MEDIA: f32 = 8.0;
    pub const STOP_MARK: f32 = 2.0;
    pub const PANE: f32 = CARD;
    pub const MOBILE_PANE: f32 = 20.0;
    pub const MOBILE_TABS_TRACK: f32 = 14.0;
    pub const MOBILE_TAB: f32 = 11.0;
    pub const SHEET: f32 = 22.0;
    pub const MOBILE_SHEET: f32 = 24.0;
    pub const CODE: f32 = CARD;
    pub const TAB_CLOSE: f32 = 3.75;
    pub const SEGMENTED: f32 = CONTROL;
    pub const SEGMENTED_TRACK: f32 = 11.0;
    pub const DRAWER_GROUP: f32 = 12.0;
    pub const COMPLETION: f32 = 14.0;
    pub const COMPLETION_OPTION: f32 = 8.0;
    pub const PICKER_SEARCH: f32 = 9.0;
    pub const SHELF_CARD: f32 = 13.0;
    pub const DRAG_GHOST: f32 = 16.0;
    /// Completion row highlight, distinct from the search field's radius.
    pub const PICKER_OPTION: f32 = 8.0;
}

/// NSH's weight is a public `u16` newtype, so the preview's intermediate
/// emphasis and brand weights do not need approximating to bold/semibold.
pub mod weight {
    use nsh_core::element::FontWeight;

    pub const REGULAR: FontWeight = FontWeight::NORMAL;
    pub const USER_MESSAGE: FontWeight = FontWeight(480);
    pub const MEDIUM: FontWeight = FontWeight::MEDIUM;
    pub const SELECTED_ROW: FontWeight = FontWeight(520);
    pub const EMPHASIS: FontWeight = FontWeight(550);
    pub const STRONG: FontWeight = FontWeight::SEMIBOLD;
    pub const BRAND: FontWeight = FontWeight(650);
}

/// Logical point metrics; choose size and line height together.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct TypeRole {
    pub size: f32,
    pub line_height: f32,
}

pub mod typography {
    use super::TypeRole;

    pub const BRANCH: TypeRole = TypeRole {
        size: 11.5,
        line_height: 15.0,
    };

    pub const PICKER_OPTION: TypeRole = TypeRole {
        size: 12.9,
        line_height: 15.0,
    };
    pub const PICKER_DETAIL: TypeRole = TypeRole {
        size: 11.1,
        line_height: 15.0,
    };
    pub const PICKER_SEARCH: TypeRole = TypeRole {
        size: 12.6,
        line_height: 15.0,
    };
    pub const PICKER_HINT: TypeRole = TypeRole {
        size: 10.5,
        line_height: 15.0,
    };
    pub const PICKER_GROUP: TypeRole = TypeRole {
        size: 10.8,
        line_height: 15.0,
    };
    pub const UI: TypeRole = TypeRole {
        size: 14.0,
        line_height: 20.0,
    };
    pub const SECONDARY: TypeRole = TypeRole {
        size: 11.0,
        line_height: 16.0,
    };
    pub const HEADING: TypeRole = TypeRole {
        size: 15.0,
        line_height: 22.0,
    };
    pub const BODY: TypeRole = TypeRole {
        size: 14.5,
        line_height: 23.2,
    };
    pub const MOBILE_BODY: TypeRole = TypeRole {
        size: 15.5,
        line_height: 25.575,
    };
    pub const USER_MESSAGE: TypeRole = TypeRole {
        size: 13.5,
        line_height: 21.6,
    };
    pub const MOBILE_USER_MESSAGE: TypeRole = TypeRole {
        size: 15.0,
        line_height: 23.0,
    };
    pub const MOBILE_UI: TypeRole = TypeRole {
        size: 15.0,
        line_height: 21.0,
    };
    pub const MOBILE_META: TypeRole = TypeRole {
        size: 12.5,
        line_height: 17.0,
    };
    pub const MOBILE_HEADER_BADGE: TypeRole = TypeRole {
        size: 10.5,
        line_height: 12.0,
    };
    pub const MOBILE_INLINE_CODE: TypeRole = TypeRole {
        size: 13.5,
        line_height: 21.0,
    };
    pub const MOBILE_CODE: TypeRole = TypeRole {
        size: 13.5,
        line_height: 21.0,
    };
    pub const CODE: TypeRole = TypeRole {
        size: 13.0,
        line_height: 20.0,
    };
    /// CSS rem metrics resolve against the preview's default 15-point root.
    pub const TAB: TypeRole = TypeRole {
        size: 12.3,
        line_height: 18.0,
    };
    pub const SEGMENTED: TypeRole = TypeRole {
        size: 12.75,
        line_height: 18.0,
    };
    pub const MOBILE_SEGMENT: TypeRole = TypeRole {
        size: 14.0,
        line_height: 20.0,
    };
    pub const PROJECT_TITLE: TypeRole = TypeRole {
        size: 13.5,
        line_height: 18.0,
    };
    pub const SIDEBAR_HEADING: TypeRole = TypeRole {
        size: 11.5,
        line_height: 15.0,
    };
    pub const KEYBOARD_HINT: TypeRole = TypeRole {
        size: 11.7,
        line_height: 18.0,
    };
    pub const BRAND: TypeRole = TypeRole {
        size: 15.75,
        line_height: 22.0,
    };
    pub const BREADCRUMB: TypeRole = TypeRole {
        size: 12.6,
        line_height: 18.0,
    };
    pub const WORKSPACE: TypeRole = TypeRole {
        size: 13.05,
        line_height: 17.6175,
    };
    pub const COMPOSER: TypeRole = TypeRole {
        size: 14.0,
        line_height: 22.0,
    };
    pub const MOBILE_COMPOSER: TypeRole = TypeRole {
        size: 16.0,
        line_height: 24.0,
    };
    pub const MOBILE_BAR_TITLE: TypeRole = TypeRole {
        size: 16.0,
        line_height: 21.0,
    };
    pub const MOBILE_BAR_SUBTITLE: TypeRole = TypeRole {
        size: 12.5,
        line_height: 16.5,
    };
    pub const MOBILE_HOST: TypeRole = TypeRole {
        size: 18.0,
        line_height: 24.0,
    };
    pub const COMPOSER_HINT: TypeRole = TypeRole {
        size: 11.5,
        line_height: 17.0,
    };
    pub const COMPOSER_PICKER: TypeRole = TypeRole {
        size: 12.5,
        line_height: 18.0,
    };
    pub const READING_H1: TypeRole = TypeRole {
        size: 22.5,
        line_height: 32.625,
    };
    pub const READING_H2: TypeRole = TypeRole {
        size: 15.9,
        line_height: 29.415,
    };
    pub const READING_H3: TypeRole = TypeRole {
        size: 15.5,
        line_height: 23.5,
    };
    pub const INLINE_CODE: TypeRole = TypeRole {
        size: 11.8,
        line_height: BODY.line_height,
    };
    pub const REPLY_ACTION: TypeRole = TypeRole {
        size: 12.0,
        line_height: 16.0,
    };
    pub const PROJECT: TypeRole = TAB;
    pub const WORKSPACE_METADATA: TypeRole = TypeRole {
        size: 11.5,
        line_height: 15.0,
    };
    pub const SIDEBAR_FOOTER: TypeRole = TypeRole {
        size: 13.2,
        line_height: 18.0,
    };
    pub const TOOL: TypeRole = TypeRole {
        size: 12.75,
        line_height: 19.7625,
    };
    pub const TOOL_COMMAND: TypeRole = TypeRole {
        size: 12.0,
        line_height: 18.6,
    };
    pub const TOOL_META: TypeRole = TypeRole {
        size: 10.95,
        line_height: 16.9725,
    };
    pub const SETTINGS_SEARCH: TypeRole = TypeRole {
        size: 12.3,
        line_height: 18.0,
    };
    pub const COMPLETION: TypeRole = TypeRole {
        size: 12.3,
        line_height: 18.45,
    };
    pub const FILE_ROW: TypeRole = TAB;
    /// Compact source-navigation labels, distinct from inspector chrome.
    pub const FILE_TREE_FAMILY: &str = "system-ui";
    pub const FILE_TREE_LABEL: TypeRole = TypeRole {
        size: 13.0,
        line_height: 20.0,
    };
    pub const FILE_FOOTER: TypeRole = TypeRole {
        size: 11.25,
        line_height: 18.0,
    };
    pub const AGENT_TITLE: TypeRole = SEGMENTED;
    pub const AGENT_META: TypeRole = FILE_FOOTER;
    pub const AGENT_DETAIL: TypeRole = TypeRole {
        size: 12.3,
        line_height: 22.14,
    };
    pub const AGENT_DETAIL_HEADING: TypeRole = TypeRole {
        size: 13.5,
        line_height: 24.3,
    };
    pub const AGENT_FACT: TypeRole = TypeRole {
        size: 11.7,
        line_height: 18.0,
    };
    pub const AGENT_STEP: TypeRole = TypeRole {
        size: 12.0,
        line_height: 18.0,
    };
    pub const SETTINGS_TITLE: TypeRole = TypeRole {
        size: 14.0,
        line_height: 21.0,
    };
    pub const SETTINGS_NAV: TypeRole = TypeRole {
        size: 13.5,
        line_height: 20.0,
    };
    pub const SETTINGS_NAV_LABEL: TypeRole = TypeRole {
        size: 10.95,
        line_height: 16.0,
    };
    pub const SETTINGS_INTRO: TypeRole = TypeRole {
        size: 12.0,
        line_height: 19.8,
    };
    pub const SETTINGS_ROW: TypeRole = TypeRole {
        size: 12.0,
        line_height: 18.0,
    };
    pub const SETTINGS_NOTE: TypeRole = TypeRole {
        size: 11.0,
        line_height: 18.7,
    };
    pub const SETTINGS_SWATCH_LABEL: TypeRole = TypeRole {
        size: 10.0,
        line_height: 16.0,
    };
    pub const SIDEBAR_HEADING_TRACKING: f32 = 0.945;
    pub const READING_H1_TRACKING: f32 = -0.495;
    pub const READING_H2_TRACKING: f32 = -0.159;
    pub const KEYBOARD_FAMILY: &str = "monospace";
}

pub mod dimension {
    pub const BORDER: f32 = 1.0;
    /// The native window buttons' visible diameter. Every titlebar element
    /// centres on the axis their inset defines.
    pub const WINDOW_CONTROL: f32 = 14.0;
    /// How far a region divider tapers out at either end. A border that stops
    /// on a pixel edge reads as the edge of a card; the taper lets the same
    /// hairline dissolve into the region it separates.
    pub const DIVIDER_TAPER: f32 = 18.0;
    /// Top scrolling fade distance for borderless reading streams under a pane header.
    pub const READING_FADE_TOP: f32 = 12.0;
    /// Bottom scrolling fade distance for reading streams above a floating composer.
    pub const READING_FADE_BOTTOM: f32 = 18.0;
    pub const FOCUS_RING: f32 = 2.0;
    /// Height of a standard control (button, field, row action).
    pub const CONTROL_HEIGHT: f32 = 32.0;
    pub const DENSE_CONTROL_HEIGHT: f32 = 28.0;
    pub const TOUCH_TARGET: f32 = 36.0;
    /// Minimum hit area for primary phone controls on iOS.
    pub const MOBILE_TOUCH: f32 = 44.0;
    /// Minimum hit area for primary phone controls on Android.
    pub const ANDROID_TOUCH: f32 = 48.0;
    /// Unified mobile icon scale (iOS & Android touch layouts).
    pub const MOBILE_ICON_XS: f32 = 14.0;
    pub const MOBILE_ICON_SM: f32 = 16.0;
    pub const MOBILE_ICON_MD: f32 = 18.0;
    pub const MOBILE_ICON_LG: f32 = 20.0;
    pub const MOBILE_BRAND_MARK: f32 = 18.0;
    pub const MOBILE_EMPTY_STATE_ICON: f32 = 32.0;
    pub const MOBILE_HEADER_BADGE: f32 = 16.0;
    pub const MOBILE_HEADER_BADGE_BORDER: f32 = 1.5;
    pub const MOBILE_CLOSE_CIRCLE: f32 = 36.0;
    pub const MOBILE_COMPOSER_CONTEXT_METER: f32 = 20.0;
    pub const MOBILE_COMPOSER_STOP_MARK: f32 = 10.0;
    pub const MOBILE_SEGMENT_HEIGHT: f32 = 38.0;
    pub const MOBILE_ROW_HEIGHT: f32 = 48.0;
    pub const MOBILE_ROW_TALL_HEIGHT: f32 = 60.0;
    pub const MOBILE_TREE_DEPTH: f32 = 18.0;
    pub const MOBILE_REMOVE_TARGET: f32 = 24.0;
    /// User message bubble max width ratio on mobile phones.
    pub const MOBILE_USER_MESSAGE_FRACTION: f32 = 0.84;
    pub const MOBILE_HEADER: f32 = 60.0;
    pub const MOBILE_HEADER_TYPING: f32 = 56.0;
    pub const MOBILE_HEADER_SHORT: f32 = 50.0;
    pub const MOBILE_TABS_HEIGHT: f32 = 48.0;
    pub const MOBILE_TABS_SHORT: f32 = 44.0;
    pub const MOBILE_TAB_BUTTON: f32 = 38.0;
    pub const MOBILE_ADD_CIRCLE: f32 = 32.0;
    /// Visual diameter of circular composer actions centered inside a `MOBILE_TOUCH` hit target.
    pub const MOBILE_COMPOSER_ACTION: f32 = 36.0;
    /// Visual height of compact inline/card buttons (permissions, extension actions)
    /// centered inside a `MOBILE_TOUCH` hit target.
    pub const MOBILE_COMPACT_ACTION: f32 = 34.0;
    /// Vertical transparent hit halo above and below a `MOBILE_COMPACT_ACTION` cap
    /// inside a `MOBILE_TOUCH` touch target.
    pub const MOBILE_COMPACT_ACTION_HALO_Y: f32 = (MOBILE_TOUCH - MOBILE_COMPACT_ACTION) / 2.0;
    /// Visual height of dialog, CTA, and compact toolbar buttons on touch layouts.
    pub const MOBILE_DIALOG_ACTION: f32 = 40.0;
    pub const MOBILE_HEADER_ICON: f32 = MOBILE_ICON_LG;
    pub const MOBILE_INSET_X: f32 = 6.0;
    pub const MOBILE_INSET_BOTTOM: f32 = 6.0;
    pub const MOBILE_READING_INSET_X: f32 = 18.0;
    pub const MOBILE_PROJECT_ROW: f32 = 48.0;
    pub const MOBILE_WORKSPACE_ROW: f32 = 60.0;
    pub const MOBILE_SESSION_ROW: f32 = 46.0;
    pub const MOBILE_SHEET_MAX_HEIGHT: f32 = 690.0;
    pub const MOBILE_SHEET_HEIGHT_RATIO: f32 = 0.80;
    pub const MOBILE_SHEET_INSET: f32 = 5.0;
    pub const MOBILE_SHEET_HANDLE_WIDTH: f32 = 36.0;
    pub const MOBILE_SHEET_HANDLE_HEIGHT: f32 = 4.0;
    pub const MOBILE_SHEET_DISMISS_THRESHOLD: f32 = 55.0;
    pub const MOBILE_SWIPE_EDGE_GUARD: f32 = 24.0;
    pub const MOBILE_SWIPE_DISTANCE: f32 = 64.0;
    pub const MOBILE_COMPOSER_MAX_HEIGHT: f32 = 154.0;
    pub const MOBILE_COMPOSER_TYPING_MAX: f32 = 104.0;
    pub const MOBILE_SHELF_TYPING_MAX: f32 = 58.0;
    pub const MOBILE_SHELF_MAX: f32 = 170.0;
    /// Height of an action in a dense metadata toolbar.
    pub const COMPACT_CONTROL_HEIGHT: f32 = 24.0;
    /// A product icon drawn inside controls and rows.
    pub const ICON: f32 = 16.0;
    /// A product icon paired with secondary typography in a dense toolbar.
    pub const COMPACT_ICON: f32 = 12.0;
    pub const EMPTY_STATE_ICON: f32 = 24.0;
    /// Room the titlebar's icon buttons keep above and below them inside the
    /// bar. The bar is their height plus twice this padding.
    pub const TITLEBAR_ACTION: f32 = 30.0;
    pub const TITLEBAR_ACTION_PADDING: f32 = 10.0;
    pub const WINDOW_HEADER: f32 = TITLEBAR_ACTION + TITLEBAR_ACTION_PADDING * 2.0;
    pub const WINDOW_HEADER_COMPACT: f32 = 50.0;
    pub const TITLEBAR_CHIP_HEIGHT: f32 = 31.0;
    pub const TITLEBAR_ADD_HEIGHT: f32 = 29.0;
    pub const PANE_HEADER: f32 = 42.0;
    pub const COMPACT_SHEET_HEIGHT: f32 = 0.86;
    pub const CARD_GAP: f32 = 6.0;
    pub const CANVAS_INSET: f32 = 5.0;
    pub const READING: f32 = 620.0;
    /// Outer composer column limit (`632.0` inner width + `2 * READING_INSET_X`),
    /// sharing the same reading center axis.
    pub const COMPOSER_MAX: f32 = 656.0;
    /// Horizontal inset of the reading measure: transcript text and the
    /// composer surface share one left/right boundary.
    pub const READING_INSET_X: f32 = 12.0;
    pub const INSPECTOR_OVERLAY_WIDTH: f32 = 285.0;
    /// The compact shell shows one page at a time: the directory *is* the
    /// screen when it is open, never a card floating over a covered one.
    pub const COMPACT_NAVIGATION_WIDTH: f32 = 1.0;
    /// User-resizable desktop drawers; the reading area absorbs window shrink.
    pub const NAVIGATION_MIN: f32 = 220.0;
    pub const NAVIGATION_MAX: f32 = 360.0;
    pub const INSPECTOR_MIN: f32 = 210.0;
    pub const INSPECTOR_MAX: f32 = 480.0;
    pub const WORKSPACE_MIN: f32 = 320.0;
    pub const PANE_MIN_HEIGHT: f32 = 180.0;
    pub const COMPOSER_TEXTAREA_HEIGHT_FRACTION: f32 = 0.30;
    pub const RESIZE_HANDLE: f32 = 5.0;
    pub const DRAWER_RESIZE_TARGET: f32 = 9.0;
    pub const SPLITTER_HANDLE_THICKNESS: f32 = 3.0;
    pub const SPLITTER_HANDLE_LENGTH: f32 = 46.0;
    pub const SPLITTER_REST_THICKNESS: f32 = 2.0;
    pub const SPLITTER_REST_LENGTH: f32 = 24.0;
    pub const RESIZE_STEP: f32 = 10.0;
    /// Resizable current-workspace session section in the shell sidebar.
    pub const SIDEBAR_SESSIONS_MIN_HEIGHT: f32 = 104.0;
    pub const SIDEBAR_SESSIONS_DEFAULT_HEIGHT: f32 = 220.0;
    pub const SIDEBAR_SESSIONS_MAX_HEIGHT: f32 = 520.0;
    /// Keep the workspace/project list usable above the session section.
    pub const SIDEBAR_PROJECTS_MIN_HEIGHT: f32 = 132.0;
    pub const SESSIONS_RESIZE_HIT: f32 = 10.0;
    /// BSP boundary keyboard/accessibility step in proportional units.
    pub const TILE_RATIO_STEP: f32 = 0.05;
    pub const SPLIT_PANE_MIN: f32 = 360.0;
    pub const GIT_ANCHOR_SHARE: f32 = 0.55;
    /// Git history needs more room for the subject, metadata and SHA together.
    pub const GIT_INSPECTOR_IDEAL_MIN: f32 = 280.0;
    pub const GIT_INSPECTOR_IDEAL_MAX: f32 = 380.0;
    pub const GIT_INSPECTOR_SHARE: f32 = 0.26;
    pub const GIT_DETAIL_STACK_AT: f32 = 460.0;
    /// Dense Git filtering fields sit between 24pt icon actions and pane tabs.
    pub const GIT_FIELD_HEIGHT: f32 = 28.0;
    pub const GIT_TOOLBAR_ICON: f32 = 14.0;
    /// Keep at least this much room for the file identity before wrapping actions.
    pub const GIT_PATCH_IDENTITY_MIN: f32 = 132.0;
    pub const GIT_FILES_RAIL_MIN: f32 = 144.0;
    pub const GIT_FILES_RAIL_MAX: f32 = 210.0;
    pub const GIT_FILES_STACK_HEIGHT: f32 = 128.0;
    /// The view selector is a compact control, not a full-width navigation bar.
    pub const GIT_VIEW_SELECTOR_WIDTH: f32 = 336.0;
    pub const GIT_SIDEBAR_SELECTOR_WIDTH: f32 = 216.0;
    pub const GIT_GRAPH_FILTER_MAX: f32 = 152.0;
    pub const GIT_GRAPH_FILTER_POPUP: f32 = 204.0;
    pub const GIT_GRAPH_SEARCH_MAX: f32 = 224.0;
    pub const TAB_MIN: f32 = 120.0;
    pub const TAB_MAX: f32 = 290.0;
    pub const TAB_INSET_X: f32 = 8.0;
    pub const TAB_INSET_Y: f32 = 5.25;
    /// One content rhythm from activity/terminal through product mark to title.
    pub const TAB_GAP: f32 = 4.0;
    pub const TAB_MARK_GAP: f32 = TAB_GAP;
    /// The light belongs to the mark it reports on, so it sits closer than the
    /// tab's content rhythm instead of leading a slot of its own.
    pub const TAB_STATUS_GAP: f32 = 6.0;
    /// Air on either side of the sibling close target, inside the tab surface.
    pub const TAB_CLOSE_INSET: f32 = 4.0;
    pub const TAB_CLOSE_TARGET: f32 = 20.0;
    pub const TAB_CLOSE_ICON: f32 = 11.25;
    /// Top tab strip geometry (standalone tabs, split-group capsules, and primary Add button).
    pub const TOP_TAB_HEIGHT: f32 = 31.0;
    pub const TOP_TAB_MAX: f32 = 176.0;
    pub const TOP_SPLIT_GROUP_HEIGHT: f32 = 32.0;
    pub const TOP_SPLIT_SEG_HEIGHT: f32 = 30.0;
    pub const TOP_SPLIT_SEG_MAX: f32 = 156.0;
    pub const TOP_SPLIT_SEP_HEIGHT: f32 = 14.0;
    pub const TOP_TAB_ICON: f32 = 15.0;
    pub const TOP_TAB_DOT: f32 = 6.0;
    pub const TOP_ADD_BUTTON_HEIGHT: f32 = 29.0;
    // Completion picker geometry: one option row and the field it sits in.
    pub const PICKER_OPTION_GAP: f32 = 8.25;
    pub const PICKER_OPTION_INSET_X: f32 = 9.75;
    pub const PICKER_OPTION_INSET_Y: f32 = 8.25;
    pub const PICKER_OPTION_MARK: f32 = 15.0;
    /// Inset of a selectable card that is not a button or a picker row.
    pub const SELECTABLE_CARD_INSET_X: f32 = 15.0;
    pub const SELECTABLE_CARD_INSET_Y: f32 = 10.5;
    pub const SEGMENTED_INSET_X: f32 = 7.5;
    pub const SEGMENTED_INSET_Y: f32 = 4.5;
    pub const SEGMENTED_GAP: f32 = 6.0;
    pub const DRAWER_TAB_INSET_X: f32 = 10.0;
    pub const STATUS_DOT: f32 = 6.0;
    pub const TAB_STATUS_DOT: f32 = 4.0;
    pub const COMPOSER_ACTION: f32 = 30.0;
    pub const COMPOSER_ACTION_GAP: f32 = 4.0;
    pub const COMPOSER_ACTION_ICON: f32 = 16.0;
    pub const COMPOSER_AGENT_MARK: f32 = 16.0;
    pub const COMPOSER_CONTEXT_METER: f32 = 17.0;
    pub const COMPOSER_STOP_MARK: f32 = 8.0;
    pub const COMPOSER_REMOVE_TARGET: f32 = 18.0;
    pub const COMPOSER_REMOVE_ICON: f32 = 10.0;
    pub const COMPOSER_ACCESSORY: f32 = 26.0;
    pub const COMPOSER_ATTACHMENT_GAP: f32 = 10.0;
    pub const DIALOG_INSET: f32 = 20.0;
    pub const DIALOG_FIELD: f32 = 34.0;
    pub const DIALOG_ACTION: f32 = 32.0;
    pub const DIALOG_CLOSE: f32 = 26.0;
    pub const TOOL_GROUP_HEIGHT: f32 = 35.0;
    pub const TOOL_GROUP_LABEL_GAP: f32 = 14.0;
    pub const TURN_GAP: f32 = 19.0;
    pub const REPLY_GAP: f32 = 11.0;
    pub const DETAIL_GAP: f32 = 6.0;
    pub const FILE_TREE_HIDDEN_OPACITY: f32 = 0.50;
    /// Context tooltip content width, inside the stock tooltip frame.
    pub const COMPOSER_CONTEXT_TOOLTIP: f32 = 216.0;
    pub const COMPOSER_CONTEXT_BAR: f32 = 4.0;
    pub const STOP_ICON: f32 = 13.5;
    pub const COMPOSER_TEXTAREA: f32 = COMPOSER_LINE_MIN;
    /// Content-driven native textarea ceiling, further limited by pane height.
    pub const COMPOSER_TEXTAREA_MAX: f32 = 240.0;
    /// Compact pending media tile; the tray adds its own focus/scroll inset.
    pub const COMPOSER_ATTACHMENT_TILE: f32 = 52.0;
    /// Sent transcript media: fixed square preview, wrapped by its message.
    pub const TRANSCRIPT_MEDIA_TILE: f32 = 64.0;
    pub const TRANSCRIPT_MEDIA_POPUP_WIDTH: f32 = 260.0;
    pub const TRANSCRIPT_MEDIA_POPUP_HEIGHT: f32 = 320.0;
    // Safety budget for real, arbitrarily long backend failures (not a
    // screenshot-specific fixed height). Text remains readable by scrolling.
    pub const COMPOSER_INSET_TOP: f32 = 12.0;
    pub const COMPOSER_INSET_X: f32 = 14.0;
    pub const COMPOSER_INSET_BOTTOM: f32 = 11.0;
    /// Native NSTextView has symmetric y insets. A retained NSH wrapper
    /// supplies only this difference, keeping the total textarea budget.
    pub const COMPOSER_NATIVE_TOP: f32 = COMPOSER_INSET_TOP - COMPOSER_INSET_BOTTOM;
    /// The composer surface sits on the reading measure's inset, so the
    /// messages above it keep the same left/right boundary.
    pub const COMPOSER_WRAP_INSET_X: f32 = READING_INSET_X;
    pub const COMPOSER_WRAP_INSET_TOP: f32 = 10.5;
    pub const COMPOSER_WRAP_INSET_BOTTOM: f32 = 8.25;
    pub const COMPOSER_TOOLBAR_GAP: f32 = 4.5;
    pub const COMPOSER_TOOLBAR_INSET_TOP: f32 = 4.5;
    pub const COMPOSER_TOOLBAR_INSET_X: f32 = 8.0;
    pub const COMPOSER_TOOLBAR_INSET_BOTTOM: f32 = 8.0;
    pub const USER_MESSAGE_INSET_X: f32 = MESSAGE_BUBBLE_X;
    pub const USER_MESSAGE_INSET_Y: f32 = MESSAGE_BUBBLE_Y;
    pub const USER_MESSAGE_METADATA_HEIGHT: f32 = COMPACT_CONTROL_HEIGHT;
    pub const USER_MESSAGE_METADATA_GAP: f32 = 4.5;
    pub const SIDEBAR_GROUP_GAP: f32 = 10.0;
    pub const SIDEBAR_STATUS_GAP: f32 = 6.0;
    pub const SIDEBAR_FOOTER_BUTTON: f32 = 30.0;
    pub const MESSAGE_COPY_TOP: f32 = 8.0;
    pub const MESSAGE_BUBBLE_X: f32 = 20.0;
    pub const MESSAGE_BUBBLE_Y: f32 = 12.0;
    pub const USER_PREVIEW_LINES: usize = 8;
    pub const INLINE_CODE_X: f32 = 5.0;
    pub const INLINE_CODE_Y: f32 = 1.0;
    pub const READING_HEADING_TOP: f32 = 19.0;
    pub const READING_HEADING_BOTTOM: f32 = 7.0;
    pub const GIT_STAT_GAP: f32 = 6.0;
    pub const PROJECT_ROW_MIN: f32 = 35.0;
    pub const WORKSPACE_ROW_MIN: f32 = 39.0;
    pub const SIDEBAR_WORKSPACE_ROW: f32 = 55.0;
    pub const SIDEBAR_ITEM_ROW: f32 = 39.0;
    pub const SIDEBAR_SEARCH_HEIGHT: f32 = 35.0;
    /// Trailing actions stay clear of a row's title and metadata.
    pub const SIDEBAR_ROW_ACTION: f32 = 26.0;
    pub const SIDEBAR_ROW_ACTION_RESERVE: f32 = SIDEBAR_ROW_ACTION + 4.5;
    pub const WORKSPACE_INDENT: f32 = 14.25;
    pub const SELECTED_MARK: f32 = 2.0;
    pub const SIDEBAR_HEADING_INSET_LEFT: f32 = 15.75;
    pub const SIDEBAR_HEADING_INSET_RIGHT: f32 = 8.25;
    pub const TITLE_ACTION_GAP: f32 = super::space::SM;
    pub const TITLE_ACTION_INSET: f32 = super::space::LG;
    // Page-local geometry from the Modern CSS. Consumers choose the relevant
    // named role instead of adding another raw rem/point value in a feature.
    pub const BRAND_INSET_X: f32 = super::space::SM;
    pub const BREADCRUMB_INSET_LEFT: f32 = super::space::MD;
    pub const BREADCRUMB_GAP: f32 = super::space::SM;
    pub const TITLEBAR_LABEL_MAX: f32 = 320.0;
    pub const BRANCH_INSET_X: f32 = super::space::SM;
    pub const PROJECT_LIST_INSET_X: f32 = 8.25;
    pub const SIDEBAR_ROW_INSET_X: f32 = 8.25;
    pub const SIDEBAR_ROW_INSET_Y: f32 = 6.75;
    pub const SIDEBAR_ROW_GAP: f32 = 8.25;
    pub const DISCLOSURE_ICON: f32 = 13.5;
    pub const SIDEBAR_FOOTER_INSET_Y: f32 = 7.5;
    pub const SIDEBAR_FOOTER_INSET_X: f32 = 8.25;
    pub const SIDEBAR_FOOTER_BUTTON_INSET_X: f32 = 1.5;
    pub const SIDEBAR_FOOTER_GAP: f32 = 10.5;
    pub const TABS_GAP: f32 = 2.25;
    pub const READING_HEADING_GAP: f32 = 30.0;
    pub const READING_H1_AFTER: f32 = 13.5;
    pub const READING_H2_AFTER: f32 = 12.75;
    pub const READING_H2_MARK_WIDTH: f32 = 3.0;
    pub const READING_H2_MARK_HEIGHT: f32 = 15.105;
    pub const READING_H2_MARK_RADIUS: f32 = 2.0;
    pub const READING_H2_MARK_GAP: f32 = 8.25;
    pub const READING_QUOTE_MARGIN: f32 = 21.0;
    pub const READING_QUOTE_INSET_Y: f32 = 2.25;
    pub const READING_QUOTE_INSET_X: f32 = 15.0;
    pub const READING_H3_AFTER: f32 = 9.0;
    pub const TOOL_ROW_INSET_X: f32 = 7.5;
    pub const TOOL_ROW_INSET_Y: f32 = 6.3;
    pub const TOOL_ROW_GAP: f32 = 8.25;
    pub const TOOL_ICON: f32 = 13.5;
    /// Reserves a stable trailing elapsed-time column (including minute values).
    pub const TOOL_DURATION_MIN: f32 = 54.0;
    pub const ACTIVITY_ICON: f32 = 15.0;
    pub const TOOL_ROW_MIN: f32 = TOOL_GROUP_HEIGHT;
    /// A single expanded tool detail grows to this ceiling, then scrolls.
    /// Groups aggregate several children and get the taller ceiling below.
    pub const TOOL_GROUP_MAX: f32 = 480.0;
    pub const AGENT_STEP_ICON: f32 = 13.5;
    pub const SETTINGS_MODE_PREVIEW: f32 = 48.0;
    pub const COMPOSER_POPUP_MAX: f32 = 225.0;
    /// The most the Agent and Model pickers' row lists grow before they scroll
    /// under Model's pinned search field and key hint.
    pub const COMPOSER_POPUP_MAX_HEIGHT: f32 = 400.0;
    /// Share of the window height those row lists may take, so a short window
    /// shortens a list before the overlay has to.
    pub const COMPOSER_POPUP_HEIGHT_FRACTION: f32 = 0.5;
    pub const COMPOSER_POPUP_VIEWPORT_INSET: f32 = 22.5;
    pub const COMPOSER_THINKING_POPUP: f32 = 165.0;
    /// Agent and Model picker width: wide enough for advertised names and ids.
    pub const COMPOSER_PICKER_POPUP: f32 = 320.0;
    /// The Agent picker's own width: its rows are a short product name plus a
    /// mark, so a third less room still fits every advertised name.
    pub const COMPOSER_AGENT_PICKER_POPUP: f32 = 213.0;
    pub const COMPOSER_POPUP_INSET: f32 = 5.25;
    pub const MENU_ICON: f32 = 14.0;
    pub const MENU_MIN_WIDTH: f32 = 216.0;
    /// Session chooser width: enough for a readable title without letting a
    /// long prompt expand the popup across the window.
    pub const SESSION_CHOOSER_POPUP: f32 = 360.0;
    /// The smallest window extent that can bound a popup or dialog at all.
    ///
    /// A host that draws the app inside a window of its own reports *that*
    /// window as the viewport, so a report below this is not the window the app
    /// draws in and must not shrink anything that is placed against it.
    pub const VIEWPORT_BOUNDING_FLOOR: f32 = 120.0;
    pub const PICKER_SEARCH_MARGIN_X: f32 = 2.25;
    pub const PICKER_SEARCH_MARGIN_TOP: f32 = 2.25;
    pub const PICKER_SEARCH_MARGIN_BOTTOM: f32 = 3.75;
    pub const PICKER_SEARCH_INSET_X: f32 = 9.0;
    pub const PICKER_SEARCH_INSET_Y: f32 = 8.25;
    pub const PICKER_SEARCH_GAP: f32 = 7.5;
    pub const PICKER_SEARCH_ICON: f32 = 14.25;
    pub const PICKER_HINT_MARGIN_TOP: f32 = 3.0;
    pub const PICKER_HINT_INSET_TOP: f32 = 6.75;
    pub const PICKER_HINT_INSET_X: f32 = 9.75;
    pub const PICKER_HINT_INSET_BOTTOM: f32 = 3.0;
    pub const PICKER_GROUP_INSET_TOP: f32 = 8.25;
    pub const PICKER_GROUP_INSET_X: f32 = 9.75;
    pub const PICKER_GROUP_INSET_BOTTOM: f32 = 3.0;
    pub const COMPLETION_BOTTOM: f32 = 9.75;
    pub const COMPLETION_OPTION_INSET: f32 = 8.0;
    pub const COMPLETION_OPTION_GAP: f32 = 8.0;
    pub const COMPLETION_ROW_HEIGHT: f32 = 32.0;
    pub const COMPLETION_MAX_HEIGHT: f32 = 320.0;
    pub const QUEUE_MAX: f32 = 150.0;
    pub const QUEUE_INSET_TOP: f32 = 2.25;
    pub const QUEUE_INSET_X: f32 = 9.0;
    pub const QUEUE_INSET_BOTTOM: f32 = 8.25;
    pub const COMPOSER_PICKER_INSET_X: f32 = 6.75;
    pub const COMPOSER_PICKER_COMPACT_INSET_X: f32 = 3.0;
    pub const COMPOSER_PICKER_INSET_Y: f32 = 5.25;
    pub const COMPOSER_PICKER_GAP: f32 = 5.0;
    pub const COMPOSER_PICKER_ICON: f32 = COMPACT_ICON;
    pub const COMPOSER_NARROW_COMPACT: f32 = 450.0;
    pub const COMPOSER_NARROW_TIGHT: f32 = 349.0;
    pub const COMPOSER_HINT_INSET_TOP: f32 = 5.25;
    pub const COMPOSER_HINT_INSET_X: f32 = COMPOSER_INSET_X;
    pub const COMPOSER_THINKING_ICON: f32 = 14.25;
    pub const INSPECTOR_HEADER_INSET_X: f32 = 10.5;
    pub const SEGMENTED_GROUP_GAP: f32 = 2.25;
    pub const SEGMENTED_TRACK_INSET: f32 = 3.0;
    pub const SEGMENTED_ICON: f32 = 15.0;
    pub const INSPECTOR_TOOLBAR_GAP: f32 = 4.5;
    pub const INSPECTOR_TOOLBAR_INSET_TOP: f32 = 8.25;
    pub const INSPECTOR_TOOLBAR_INSET_X: f32 = 10.5;
    pub const INSPECTOR_TOOLBAR_INSET_BOTTOM: f32 = 5.25;
    pub const FILE_TREE_INSET_X: f32 = 12.75;
    /// Compact Files-content geometry; the inspector shell stays Modern.
    pub const FILE_TREE_ROW_HEIGHT: f32 = 26.0;
    pub const FILE_TREE_ROW_INSET_X: f32 = 7.0;
    pub const FILE_TREE_ROW_RADIUS: f32 = super::shape::WORKSPACE_ROW;
    pub const FILE_TREE_ICON: f32 = 14.0;
    /// Room for a sign and common three- to four-digit change counts.
    pub const GIT_STAT_COLUMN: f32 = 42.0;
    pub const FILE_TREE_DEPTH: f32 = 14.0;
    pub const GIT_TREE_DEPTH: f32 = FILE_TREE_DEPTH;
    pub const GIT_TREE_GUIDE_X: f32 = GIT_TREE_DEPTH - BORDER;
    pub const FILE_TREE_GUIDE_WIDTH: f32 = 0.5;
    pub const DIFF_ROW_HEIGHT: f32 = 22.0;
    pub const DIFF_LINE_NUMBER_WIDTH: f32 = 40.0;
    pub const DIFF_PREVIEW_HEIGHT: f32 = 200.0;
    pub const DIFF_INSPECTOR_HEIGHT: f32 = 420.0;
    pub const FILE_ROW_INSET: f32 = 9.0;
    pub const FILE_ROW_GAP: f32 = 7.5;
    pub const FILE_MODE_INSET_X: f32 = 15.0;
    pub const FILE_MODE_INSET_Y: f32 = 3.0;
    pub const FILE_MODE_GAP: f32 = 4.5;
    pub const FILE_SOURCE_INSET_Y: f32 = 22.5;
    pub const FILE_SOURCE_END: f32 = 30.0;
    pub const FILE_FOOTER_INSET_X: f32 = 18.0;
    pub const FILE_FOOTER_INSET_Y: f32 = 9.75;
    pub const AGENT_LIST_INSET_X: f32 = 12.75;
    pub const AGENT_ROW_INSET_X: f32 = 9.75;
    pub const AGENT_ROW_INSET_Y: f32 = 13.5;
    pub const AGENT_TITLE_GAP: f32 = 5.25;
    pub const AGENT_DETAIL_GAP: f32 = 15.0;
    pub const AGENT_DETAIL_INSET_X: f32 = 9.75;
    pub const AGENT_DETAIL_INSET_Y: f32 = 15.0;
    pub const AGENT_FACT_GAP: f32 = 12.0;
    pub const AGENT_FACT_INSET_Y: f32 = 6.0;
    pub const AGENT_STEP_GAP: f32 = 9.75;
    pub const AGENT_STEP_INSET_Y: f32 = 6.75;
    /// Settings is a form, not a prose reading column. The wider measure keeps
    /// labels and controls aligned while compact windows stack the same nodes.
    pub const SETTINGS_READING: f32 = 864.0;
    pub const SETTINGS_INSET_X: f32 = 40.0;
    pub const SETTINGS_INSET_Y: f32 = 24.0;
    pub const SETTINGS_INSET_DENSE_X: f32 = 24.0;
    pub const SETTINGS_INSET_DENSE_Y: f32 = 24.0;
    pub const SETTINGS_INSET_COMPACT_X: f32 = 18.0;
    pub const SETTINGS_INSET_COMPACT_Y: f32 = 20.0;
    pub const SETTINGS_NAV_INSET_X: f32 = 10.5;
    pub const SETTINGS_NAV_INSET_Y: f32 = 7.5;
    pub const SETTINGS_NAV_ROW_INSET_X: f32 = 12.0;
    pub const SETTINGS_NAV_ROW_INSET_Y: f32 = 8.0;
    pub const SETTINGS_NAV_ROW_GAP: f32 = 3.75;
    pub const SETTINGS_NAV_CHILD_INSET: f32 = 17.0;
    pub const SETTINGS_SEARCH_MARGIN_TOP: f32 = 5.25;
    pub const SETTINGS_SEARCH_MARGIN_X: f32 = 13.5;
    pub const SETTINGS_SEARCH_MARGIN_BOTTOM: f32 = 7.5;
    pub const SETTINGS_SEARCH_INSET: f32 = 8.0;
    pub const SETTINGS_SEARCH_GAP: f32 = 7.5;
    pub const SETTINGS_GROUP_GAP: f32 = 24.0;
    pub const SETTINGS_SECTION_GAP: f32 = 12.0;
    pub const SETTINGS_PARAGRAPH_GAP: f32 = 20.0;
    pub const SETTINGS_ROW_INSET_Y: f32 = 16.0;
    pub const SETTINGS_ROW_GAP: f32 = 24.0;
    pub const SETTINGS_SHORTCUT_DIALOG_WIDTH: f32 = 420.0;
    pub const SETTINGS_FONT_ROW_INSET_Y: f32 = 16.0;
    pub const SETTINGS_FONT_SELECT: f32 = 244.0;
    pub const SETTINGS_FONT_STEPPER: f32 = 104.0;
    pub const SETTINGS_VALUE_HEIGHT: f32 = 38.0;
    pub const SETTINGS_FONT_SELECT_INSET_Y: f32 = 8.0;
    pub const SETTINGS_FONT_SELECT_INSET_X: f32 = 12.0;
    pub const SETTINGS_PICKER_POPUP: f32 = 280.0;
    pub const SETTINGS_PICKER_LIST_MAX: f32 = 240.0;
    pub const SETTINGS_SWATCH: f32 = 27.0;
    pub const SETTINGS_SWATCH_OPTION: f32 = 40.0;
    pub const SETTINGS_CHOICES: f32 = 440.0;
    pub const SETTINGS_LABEL_MIN: f32 = 180.0;
    /// Includes the sidebar and form insets; below this budget use stacked rows.
    pub const SETTINGS_STACK_WINDOW: f32 = 900.0;
    pub const SETTINGS_RESET_INSET_TOP: f32 = 16.0;
    pub const NAVIGATION: f32 = 240.0;
    /// A readable native line plus the textarea's vertical inset. Long content
    /// remains scrollable rather than collapsing the input to zero height.
    /// Bootstrap only, until the retained editor reports its font's native line.
    pub const COMPOSER_LINE_MIN: f32 =
        super::typography::COMPOSER.line_height + COMPOSER_INSET_TOP + COMPOSER_INSET_BOTTOM;
    pub const USER_MESSAGE_FRACTION: f32 = 0.70;

    /// Preview `clamp(12rem, 12.7vw, 17.5rem)` at the 15-point root;
    /// the dense media query is inclusive. Unknown widths use its safe value.
    pub fn navigation_width(window_width: f32) -> f32 {
        if window_width > super::breakpoint::DENSE {
            (window_width * 0.127).clamp(180.0, 262.5)
        } else {
            195.0
        }
    }

    /// Preview `clamp(14rem, 16.4vw, 21rem)`, overridden at <=1250.
    pub fn inspector_width(window_width: f32) -> f32 {
        if window_width > super::breakpoint::DENSE {
            (window_width * 0.164).clamp(210.0, 315.0)
        } else {
            225.0
        }
    }

    /// Preview `clamp(1rem, 1.5vw, 1.9rem)`, overridden at <=1250.
    pub fn pane_inset(window_width: f32) -> f32 {
        if window_width > super::breakpoint::DENSE {
            (window_width * 0.015).clamp(15.0, 28.5)
        } else {
            15.0
        }
    }

    /// Where the native window buttons sit in the titlebar.
    pub fn window_control_inset(header_height: f32) -> f32 {
        ((header_height - WINDOW_CONTROL) / 2.0).max(0.0)
    }
}

pub mod breakpoint {
    pub const COMPACT: f32 = 560.0;
    pub const SINGLE_PANE: f32 = 760.0;
    pub const INSPECTOR_OVERLAY: f32 = 800.0;
    pub const DRAWER_DOCK: f32 = 960.0;
    pub const SIDEBAR_OVERLAY: f32 = 980.0;
    pub const DENSE: f32 = 1250.0;
    pub const SHORT_HEIGHT: f32 = 600.0;
    pub const MOBILE_SHORT_HEIGHT: f32 = 520.0;
    pub const MOBILE_TYPING_KEYBOARD: f32 = 100.0;
}

pub mod state {
    pub const DISABLED_OPACITY: f32 = 0.45;
    pub const TAB_CLOSE_OPACITY: f32 = 0.6;
    pub const REPLY_COPY_OPACITY: f32 = 0.42;
    pub const DIALOG_PRESSED_OPACITY: f32 = 0.85;
    pub const REPLY_COPY_HOVER: f32 = 0.9;
    pub const SEND_PRESSED_BRIGHTNESS: f32 = 0.94;
}

/// Shared motion timings, spring curves and travel distances.
pub mod motion {
    pub const FEEDBACK_MS: f32 = 130.0;
    pub const INSTANT_MS: f32 = FEEDBACK_MS;
    pub const FAST_MS: f32 = 180.0;
    pub const POPUP_ENTER_MS: f32 = 150.0;
    pub const POPUP_EXIT_MS: f32 = 100.0;
    pub const POPUP_TRAVEL: f32 = 4.0;
    pub const DIALOG_ENTER_MS: f32 = 180.0;
    pub const DIALOG_ENTER_Y: f32 = 10.0;
    pub const DIALOG_ENTER_SCALE: f32 = 0.97;
    pub const PRESS_SCALE: f32 = 0.97;
    pub const ICON_PRESS_SCALE: f32 = 0.95;
    pub const ROW_PRESS_SCALE: f32 = 0.985;
    pub const SWITCH_PRESS_STRETCH: f32 = 1.15;
    pub const OVERLAY_DRAWER_ENTER_MS: f32 = 165.0;
    pub const DRAWER_ENTER_MS: f32 = 220.0;
    pub const DRAWER_EXIT_MS: f32 = 180.0;
    pub const TAB_INDICATOR_MS: f32 = 240.0;
    pub const TAB_INDICATOR_DAMPING: f32 = 0.88;
    pub const TAB_CONTENT_SLIDE: f32 = 10.0;
    pub const MESSAGE_ENTER_MS: f32 = 320.0;
    pub const MESSAGE_EMERGE_MS: f32 = 250.0;
    pub const DISCLOSURE_COLLAPSE_MS: f32 = 220.0;
    pub const STREAM_FADE_MS: f32 = 280.0;
    pub const DRAG_FOLLOW_STIFFNESS: f32 = 540.0;
    pub const DRAG_FOLLOW_DAMPING: f32 = 44.0;
    pub const DRAG_SCALE_STIFFNESS: f32 = 380.0;
    pub const DRAG_SCALE_DAMPING: f32 = 28.0;
    pub const DRAG_TILT_STIFFNESS: f32 = 260.0;
    pub const DRAG_TILT_DAMPING: f32 = 20.0;
    pub const DRAG_LIFT_SCALE: f32 = 0.90;
    pub const DRAG_TILT_X_LIMIT: f32 = 4.5;
    pub const DRAG_TILT_Y_LIMIT: f32 = 5.5;
    pub const DRAG_ROTATE_Z_LIMIT: f32 = 3.2;
    pub const DRAG_TILT_DECAY_MS: u64 = 72;
}

#[cfg(test)]
mod tests {
    use super::{
        ColorRole, TypeRole, breakpoint, color, dimension, shape, space, state, typography, weight,
    };

    #[test]
    fn feedback_levels_use_distinct_available_icons_and_semantic_colors() {
        use super::FeedbackLevel;
        for (level, icon, role) in [
            (FeedbackLevel::Error, "circle-x", ColorRole::Danger),
            (FeedbackLevel::Warning, "triangle-alert", ColorRole::Warning),
            (FeedbackLevel::Info, "info", ColorRole::Accent),
        ] {
            assert_eq!(level.icon(), icon);
            assert_eq!(level.color(), role);
            assert!(crate::icons::DRAWINGS.iter().any(|(name, _)| *name == icon));
            assert_ne!(color(role).light, color(ColorRole::Overlay).light);
            assert_ne!(color(role).dark, color(ColorRole::Overlay).dark);
        }
    }

    #[test]
    fn material_intensity_maps_percentage_to_background_only_tint() {
        use octarium_domain::settings::material::MaterialIntensity;
        assert_eq!(
            super::material::shell_tint(MaterialIntensity::default()),
            super::material::SHELL_TINT
        );
        let mut previous = -1.0;
        for percent in 0..=100 {
            let tint = super::material::shell_tint(MaterialIntensity::new(percent).unwrap());
            assert!((0.0..=1.0).contains(&tint));
            assert!(tint > previous);
            previous = tint;
        }
    }

    #[test]
    fn appkit_shell_opacity_matches_gpui_effective_transmission() {
        use octarium_domain::settings::material::MaterialIntensity;
        for (dark, backdrop_alpha) in [(false, 0.48_f32), (true, 0.40_f32)] {
            let mut previous = -1.0;
            for percent in 0..=100 {
                let tint = super::material::shell_tint(MaterialIntensity::new(percent).unwrap());
                let appkit = super::material::appkit_shell_opacity(tint, dark);
                let gpui = super::material::shell_opacity(tint);
                assert!((0.0..=1.0).contains(&appkit));
                assert!(appkit > previous, "dark={dark} percent={percent}");
                previous = appkit;
                if percent == 100 {
                    assert_eq!(appkit, 1.0);
                }
                let appkit_transmission = (1.0 - backdrop_alpha) * (1.0 - appkit);
                let gpui_transmission = 1.0 - gpui;
                assert!(
                    (appkit_transmission - gpui_transmission).abs() <= 1e-5,
                    "dark={dark} percent={percent}: appkit_tx={appkit_transmission} gpui_tx={gpui_transmission}"
                );
            }
        }
    }

    #[test]
    fn space_steps_stay_on_the_base_grid() {
        // The grid is what keeps independently authored insets visually related.
        let steps = [
            space::XXS,
            space::XS,
            space::SM,
            space::MD,
            space::LG,
            space::XL,
        ];
        let mut previous = 0.0;
        for step in steps {
            assert_eq!(step % 2.0, 0.0, "{step} is off the two-pixel grid");
            assert!(step > previous, "{step} does not grow after {previous}");
            previous = step;
        }
    }

    #[test]
    fn tab_spacing_keeps_marks_and_title_uniform_with_independent_close_insets() {
        assert_eq!(dimension::TAB_INSET_X, space::SM);
        assert_eq!(dimension::TAB_GAP, space::XS);
        assert_eq!(dimension::TAB_MARK_GAP, dimension::TAB_GAP);
        assert_eq!(dimension::TAB_CLOSE_INSET, space::XS);
        assert_eq!(dimension::TAB_STATUS_DOT, space::XS);
        assert_eq!(dimension::TAB_STATUS_GAP, dimension::DETAIL_GAP);
        const {
            assert!(dimension::STATUS_DOT < dimension::ICON);
        }
        assert_eq!(dimension::TAB_CLOSE_TARGET, 20.0);
    }

    #[test]
    fn quiet_ink_and_modal_edges_are_calibrated_in_both_materials() {
        use super::surfaces::{SurfaceMode, SurfaceRole, palette};
        use super::{ColorRole::*, opacity};
        assert_eq!(
            [Text, Body, Muted, Quiet].map(|role| opacity(role)[1]),
            [1.0, 0.94, 1.0, 0.80]
        );
        assert_eq!(opacity(Quiet)[0], 0.86);
        assert_eq!(opacity(SoftBorder), [0.09, 0.13]);
        for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
            let modal = palette(mode, SurfaceRole::Popover, 0.72);
            assert_eq!(modal.edge.map(|paint| paint.alpha), [0.12, 0.15]);
            assert!(modal.fill.iter().all(|paint| paint.alpha >= 0.90));
            let canvas = palette(mode, SurfaceRole::Canvas, 0.72);
            assert_eq!(canvas.edge.map(|paint| paint.alpha), [0.10, 0.11]);
            let group = palette(mode, SurfaceRole::ToolGroup, 0.72);
            assert_eq!(group.edge[1].alpha, 0.10);
        }
    }

    #[test]
    fn dense_query_includes_1250_and_invalid_widths_stay_usable() {
        for width in [
            f32::NEG_INFINITY,
            -1.0,
            0.0,
            560.0,
            800.0,
            1080.0,
            1250.0,
            f32::NAN,
        ] {
            assert_eq!(dimension::navigation_width(width), 195.0);
            assert_eq!(dimension::inspector_width(width), 225.0);
            assert_eq!(dimension::pane_inset(width), 15.0);
        }
        assert!(dimension::navigation_width(1250.01) < 195.0);
        assert!(dimension::inspector_width(1250.01) < 225.0);
        assert!(dimension::pane_inset(1250.01) > 15.0);
    }

    #[test]
    fn wide_geometry_matches_the_preview_clamps() {
        for (width, navigation, inspector, inset) in [
            (1251.0, 180.0, 210.0, 18.765),
            (1500.0, 190.5, 246.0, 22.5),
            (1800.0, 228.6, 295.2, 27.0),
            (2200.0, 262.5, 315.0, 28.5),
            (f32::INFINITY, 262.5, 315.0, 28.5),
        ] {
            for (actual, expected) in [
                (dimension::navigation_width(width), navigation),
                (dimension::inspector_width(width), inspector),
                (dimension::pane_inset(width), inset),
            ] {
                assert!(
                    (actual - expected).abs() < 0.001,
                    "width={width}: {actual} != {expected}"
                );
            }
        }
    }

    #[test]
    fn visual_geometry_and_motion_tokens_are_explicit() {
        assert_eq!(dimension::WINDOW_HEADER, 50.0);
        assert_eq!(dimension::CANVAS_INSET, 5.0);
        assert_eq!(dimension::WINDOW_HEADER_COMPACT, 50.0);
        assert_eq!(
            dimension::WINDOW_HEADER,
            dimension::TITLEBAR_ACTION + dimension::TITLEBAR_ACTION_PADDING * 2.0,
        );
        // The native window buttons keep their own box line.
        assert_eq!(
            dimension::window_control_inset(dimension::WINDOW_HEADER),
            (dimension::WINDOW_HEADER - dimension::WINDOW_CONTROL) / 2.0,
        );
        assert_eq!(dimension::PANE_HEADER, 42.0);
        assert_eq!(dimension::READING_FADE_TOP, 12.0);
        assert_eq!(dimension::READING_FADE_BOTTOM, 18.0);
        assert_eq!(dimension::CARD_GAP, 6.0);
        assert_eq!(dimension::READING, 620.0);
        assert_eq!(dimension::COMPOSER_MAX, 656.0);
        assert_eq!(dimension::INSPECTOR_OVERLAY_WIDTH, 285.0);
        assert_eq!(dimension::COMPACT_NAVIGATION_WIDTH, 1.0);
        assert_eq!(dimension::COMPOSER_POPUP_MAX, 225.0);
        assert_eq!(dimension::COMPOSER_POPUP_MAX_HEIGHT, 400.0);
        assert_eq!(dimension::COMPOSER_POPUP_HEIGHT_FRACTION, 0.5);
        assert_eq!(dimension::COMPOSER_THINKING_POPUP, 165.0);
        assert_eq!(dimension::SETTINGS_READING, 864.0);
        assert_eq!(dimension::SETTINGS_MODE_PREVIEW, 48.0);
        assert_eq!(dimension::SETTINGS_FONT_SELECT, 244.0);
        assert_eq!(dimension::SETTINGS_PICKER_POPUP, 280.0);
        assert_eq!(dimension::SETTINGS_SWATCH, 27.0);
        assert_eq!(dimension::SETTINGS_SWATCH_OPTION, 40.0);
        assert_eq!(dimension::SETTINGS_ROW_INSET_Y, 16.0);
        assert_eq!(dimension::SETTINGS_NAV_ROW_INSET_Y, 8.0);
        assert_eq!(shape::CONTROL, 8.0);
        assert_eq!(shape::CARD, 12.0);
        assert_eq!(shape::TAB, 8.0);
        assert_eq!(shape::SEGMENTED_TRACK, 11.0);
        assert_eq!(shape::COMPOSER, 19.0);
        assert_eq!(shape::COMPOSER_CONTROL, 8.0);
        assert_eq!(shape::MESSAGE, 24.0);
        assert_eq!(shape::PICKER_SEARCH, 9.0);
        assert_eq!(shape::SHELF_CARD, 13.0);
        assert_eq!(dimension::COMPOSER_NARROW_COMPACT, 450.0);
        assert_eq!(dimension::COMPOSER_NARROW_TIGHT, 349.0);
        assert_eq!(shape::PANE, shape::CARD);
        assert_eq!(super::motion::FEEDBACK_MS, 130.0);
        assert_eq!(super::motion::INSTANT_MS, super::motion::FEEDBACK_MS);
        assert_eq!(super::motion::OVERLAY_DRAWER_ENTER_MS, 165.0);
        assert_ne!(color(ColorRole::SelectedRow), color(ColorRole::Pane));
        assert_ne!(color(ColorRole::Link), color(ColorRole::Text));
        assert_eq!(dimension::WORKSPACE_MIN, 320.0);
        assert_eq!(dimension::PANE_MIN_HEIGHT, 180.0);
        assert_eq!(dimension::COMPOSER_TEXTAREA_HEIGHT_FRACTION, 0.30);
        assert_eq!(
            [
                breakpoint::COMPACT,
                breakpoint::SINGLE_PANE,
                breakpoint::INSPECTOR_OVERLAY,
                breakpoint::DRAWER_DOCK,
                breakpoint::SIDEBAR_OVERLAY,
                breakpoint::DENSE
            ],
            [560.0, 760.0, 800.0, 960.0, 980.0, 1250.0]
        );
    }

    #[test]
    fn surface_matrix_preserves_a_canvas_and_distinct_card_and_popover_in_each_appearance() {
        use super::surfaces::{SurfaceMode, SurfaceRole, palette};
        for appearance in 0..2 {
            for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
                let [shell, canvas, card, popover] = [
                    SurfaceRole::Shell,
                    SurfaceRole::Canvas,
                    SurfaceRole::Card,
                    SurfaceRole::Popover,
                ]
                .map(|role| palette(mode, role, 0.72));
                assert_ne!(shell.fill[appearance], canvas.fill[appearance]);
                assert_ne!(canvas.fill[appearance], card.fill[appearance]);
                assert_ne!(card.fill[appearance], popover.fill[appearance]);
                assert!(popover.edge[appearance].alpha > card.edge[appearance].alpha);
                if mode == SurfaceMode::Solid {
                    assert!(
                        [shell, canvas, card, popover]
                            .iter()
                            .all(|role| role.fill[appearance].alpha == 1.0)
                    );
                } else {
                    assert!(popover.fill[appearance].alpha > canvas.fill[appearance].alpha);
                    let low = palette(mode, SurfaceRole::Shell, 0.25).fill[appearance];
                    assert!(low.alpha < shell.fill[appearance].alpha);
                    assert!(shell.fill[appearance].alpha >= 0.88);
                    assert_eq!(
                        palette(mode, SurfaceRole::Shell, 0.0).fill[appearance].alpha,
                        0.58
                    );
                    assert_eq!(
                        palette(mode, SurfaceRole::Canvas, 0.25).fill[appearance],
                        canvas.fill[appearance]
                    );
                }
            }
        }
    }

    #[test]
    fn typography_and_weights_keep_preview_intermediate_values() {
        assert_eq!(
            [
                weight::REGULAR.0,
                weight::MEDIUM.0,
                weight::EMPHASIS.0,
                weight::STRONG.0,
                weight::BRAND.0
            ],
            [400, 500, 550, 600, 650]
        );
        assert_eq!(
            typography::UI,
            TypeRole {
                size: 14.0,
                line_height: 20.0
            }
        );
        assert_eq!(
            typography::BODY,
            TypeRole {
                size: 14.5,
                line_height: 23.2
            }
        );
        assert_eq!(
            typography::COMPOSER,
            TypeRole {
                size: 14.0,
                line_height: 22.0
            }
        );
        assert_eq!(dimension::COMPOSER_TEXTAREA, 45.0);
        assert_eq!(dimension::DENSE_CONTROL_HEIGHT, 28.0);
        assert_eq!(dimension::COMPOSER_ACTION, 30.0);
        assert_eq!(dimension::MOBILE_ADD_CIRCLE, 32.0);
        assert_eq!(dimension::MOBILE_COMPOSER_ACTION, 36.0);
        assert_eq!(dimension::MOBILE_COMPACT_ACTION, 34.0);
        assert_eq!(dimension::MOBILE_COMPACT_ACTION_HALO_Y, 5.0);
        assert_eq!(dimension::MOBILE_DIALOG_ACTION, 40.0);
        assert!(dimension::MOBILE_COMPACT_ACTION < dimension::MOBILE_DIALOG_ACTION);
        assert!(dimension::MOBILE_DIALOG_ACTION < dimension::MOBILE_TOUCH);
        assert_eq!(dimension::STATUS_DOT, 6.0);
        assert_eq!(state::DISABLED_OPACITY, 0.45);
    }

    #[test]
    fn mobile_icon_and_element_scales_are_strictly_ordered() {
        assert!(dimension::MOBILE_ICON_XS < dimension::MOBILE_ICON_SM);
        assert!(dimension::MOBILE_ICON_SM < dimension::MOBILE_ICON_MD);
        assert!(dimension::MOBILE_ICON_MD < dimension::MOBILE_ICON_LG);
        assert_eq!(dimension::MOBILE_HEADER_ICON, dimension::MOBILE_ICON_LG);
        assert!(dimension::MOBILE_HEADER_BADGE >= 15.0);
        assert!(dimension::MOBILE_HEADER_BADGE < dimension::MOBILE_HEADER_ICON);
        assert!(typography::MOBILE_HEADER_BADGE.size < typography::MOBILE_META.size);
        assert!(
            typography::MOBILE_HEADER_BADGE.line_height
                <= dimension::MOBILE_HEADER_BADGE - dimension::MOBILE_HEADER_BADGE_BORDER * 2.0
        );
        assert!(dimension::MOBILE_ICON_LG < dimension::MOBILE_EMPTY_STATE_ICON);
        assert!(dimension::MOBILE_BRAND_MARK >= dimension::COMPOSER_AGENT_MARK);
        assert!(dimension::MOBILE_CLOSE_CIRCLE >= dimension::DIALOG_CLOSE);
        assert!(dimension::MOBILE_CLOSE_CIRCLE < dimension::MOBILE_TOUCH);
        assert!(dimension::MOBILE_SEGMENT_HEIGHT < dimension::MOBILE_ROW_HEIGHT);
        assert!(dimension::MOBILE_ROW_HEIGHT < dimension::MOBILE_ROW_TALL_HEIGHT);
        assert!(dimension::MOBILE_TREE_DEPTH > dimension::FILE_TREE_DEPTH);
        assert!(dimension::MOBILE_REMOVE_TARGET > dimension::COMPOSER_REMOVE_TARGET);
        assert!(typography::MOBILE_META.size < typography::MOBILE_INLINE_CODE.size);
        assert!(typography::MOBILE_INLINE_CODE.size < typography::MOBILE_UI.size);
        assert!(typography::MOBILE_UI.size <= typography::MOBILE_BODY.size);
        assert!(typography::MOBILE_CODE.size == typography::MOBILE_INLINE_CODE.size);
        assert!(typography::MOBILE_BAR_SUBTITLE.size == typography::MOBILE_META.size);
        assert!(typography::MOBILE_BAR_TITLE.size > typography::MOBILE_UI.size);
    }

    #[test]
    fn mobile_spacing_tokens_follow_grid_and_hierarchy() {
        for step in [
            space::MOBILE_PAGE_X,
            space::MOBILE_COMPOSER_X,
            space::MOBILE_COMPOSER_BOTTOM,
            space::MOBILE_SECTION_GAP,
            space::MOBILE_GROUP_GAP,
            space::MOBILE_LIST_GAP,
            space::MOBILE_ROW_INSET_X,
            space::MOBILE_ROW_INSET_Y,
            space::MOBILE_ROW_TEXT_GAP,
            space::MOBILE_INLINE_GAP,
            space::MOBILE_META_GAP,
            space::MOBILE_TOOLBAR_GAP,
            space::MOBILE_ACTION_GAP,
        ] {
            assert_eq!(step % 2.0, 0.0, "{step} is off the two-pixel grid");
        }
        assert!(space::MOBILE_LIST_GAP < space::MOBILE_ROW_TEXT_GAP);
        assert!(space::MOBILE_ROW_TEXT_GAP < space::MOBILE_TOOLBAR_GAP);
        assert!(space::MOBILE_TOOLBAR_GAP < space::MOBILE_SECTION_GAP);
        assert!(space::MOBILE_SECTION_GAP < space::MOBILE_GROUP_GAP);
        assert!(space::MOBILE_INLINE_GAP < space::MOBILE_META_GAP);
        assert!(space::MOBILE_COMPOSER_X < space::MOBILE_PAGE_X);
        assert!(space::MOBILE_ROW_INSET_Y < space::MOBILE_ROW_INSET_X);
        assert_eq!(space::MOBILE_ACTION_GAP, space::XS);
    }

    #[test]
    fn git_change_tints_stay_distinct_and_legible_on_both_appearances() {
        fn luminance(hex: u32) -> f32 {
            let channel = |shift: u32| {
                let value = ((hex >> shift) & 0xff) as f32 / 255.0;
                if value <= 0.039_28 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        fn contrast(a: u32, b: u32) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }

        let roles = [
            ColorRole::GitAdded,
            ColorRole::GitModified,
            ColorRole::GitDeleted,
            ColorRole::GitRenamed,
            ColorRole::GitConflict,
        ];
        for (index, role) in roles.iter().enumerate() {
            for other in &roles[index + 1..] {
                assert_ne!(role, other);
                // Two kinds of change must never resolve to the same tint.
                assert_ne!(
                    color(*role).light,
                    color(*other).light,
                    "{role:?} and {other:?} share a light tint"
                );
                assert_ne!(
                    color(*role).dark,
                    color(*other).dark,
                    "{role:?} and {other:?} share a dark tint"
                );
            }
            // Legible on the pane and on the inset surface a folded row can sit on.
            for (tint, surface) in [
                (color(*role).light, ColorRole::Pane),
                (color(*role).light, ColorRole::Inset),
                (color(*role).light, ColorRole::Hover),
            ] {
                assert!(
                    contrast(tint, color(surface).light) >= 4.5,
                    "{role:?} is too faint on {surface:?} in light"
                );
            }
            for (tint, surface) in [
                (color(*role).dark, ColorRole::Pane),
                (color(*role).dark, ColorRole::Inset),
                (color(*role).dark, ColorRole::Hover),
            ] {
                assert!(
                    contrast(tint, color(surface).dark) >= 4.5,
                    "{role:?} is too faint on {surface:?} in dark"
                );
            }
        }
    }

    #[test]
    fn tool_tree_metrics_are_unified_across_files_and_git() {
        assert_eq!(dimension::GIT_TREE_DEPTH, dimension::FILE_TREE_DEPTH);
        assert_eq!(dimension::FILE_TREE_DEPTH, 14.0);
        assert_eq!(dimension::FILE_TREE_ROW_RADIUS, shape::WORKSPACE_ROW);
        assert_eq!(dimension::FILE_TREE_ROW_RADIUS, 8.0);
    }

    #[test]
    fn all_theme_presets_have_distinct_surfaces_and_wcag_contrast() {
        use std::collections::HashSet;

        use octarium_domain::settings::appearance::ThemePreset;

        use super::surfaces::{SurfaceMode, SurfaceRole, palette_for};

        fn luminance(hex: u32) -> f32 {
            let channel = |shift: u32| {
                let value = ((hex >> shift) & 0xff) as f32 / 255.0;
                if value <= 0.039_28 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        fn contrast(a: u32, b: u32) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }

        let mut light_shells = HashSet::new();
        let mut dark_shells = HashSet::new();
        let mut light_panes = HashSet::new();
        let mut dark_panes = HashSet::new();
        let git_roles = [
            ColorRole::GitAdded,
            ColorRole::GitModified,
            ColorRole::GitDeleted,
            ColorRole::GitRenamed,
            ColorRole::GitConflict,
        ];

        for preset in ThemePreset::ALL {
            let surfaces = super::surface_palette(Some(preset));
            light_shells.insert(surfaces.shell.light);
            dark_shells.insert(surfaces.shell.dark);
            light_panes.insert(surfaces.pane.light);
            dark_panes.insert(surfaces.pane.dark);

            for mode in [SurfaceMode::Solid, SurfaceMode::Vibrancy] {
                let [shell, canvas, card, popover] = [
                    SurfaceRole::Shell,
                    SurfaceRole::Canvas,
                    SurfaceRole::Card,
                    SurfaceRole::Popover,
                ]
                .map(|role| palette_for(Some(preset), mode, role, 0.72));
                for appearance in 0..2 {
                    assert_ne!(shell.fill[appearance], canvas.fill[appearance]);
                    assert_ne!(canvas.fill[appearance], card.fill[appearance]);
                    assert_ne!(card.fill[appearance], popover.fill[appearance]);
                }
            }
            assert_ne!(surfaces.selected_row, surfaces.pane);
            assert_ne!(surfaces.selected_row, surfaces.shell);

            assert!(
                contrast(color(ColorRole::Muted).light, surfaces.shell.light) >= 4.5,
                "{preset:?} light muted-on-shell contrast too low"
            );
            assert!(
                contrast(color(ColorRole::Muted).dark, surfaces.shell.dark) >= 5.5,
                "{preset:?} dark muted-on-shell contrast too low"
            );
            assert!(
                contrast(color(ColorRole::Text).light, surfaces.user_message.light) >= 8.0,
                "{preset:?} light user bubble contrast too low"
            );
            assert!(
                contrast(color(ColorRole::Text).dark, surfaces.user_message.dark) >= 6.0,
                "{preset:?} dark user bubble contrast too low"
            );

            for role in git_roles {
                let tint = color(role);
                for (surface_l, surface_d) in [
                    (surfaces.pane.light, surfaces.pane.dark),
                    (surfaces.inset.light, surfaces.inset.dark),
                    (surfaces.hover.light, surfaces.hover.dark),
                ] {
                    assert!(
                        contrast(tint.light, surface_l) >= 4.5,
                        "{preset:?} light {role:?} contrast < 4.5"
                    );
                    assert!(
                        contrast(tint.dark, surface_d) >= 4.5,
                        "{preset:?} dark {role:?} contrast < 4.5"
                    );
                }
            }
        }
        assert_eq!(light_shells.len(), ThemePreset::ALL.len());
        assert_eq!(dark_shells.len(), ThemePreset::ALL.len());
        assert_eq!(light_panes.len(), ThemePreset::ALL.len());
        assert_eq!(dark_panes.len(), ThemePreset::ALL.len());
        assert_eq!(
            super::surface_palette(None),
            super::surface_palette(Some(ThemePreset::Original))
        );
    }

    #[test]
    fn preset_palettes_cover_every_identity_in_declared_order() {
        use octarium_domain::settings::appearance::ThemePreset;

        assert_eq!(super::PRESET_PALETTES.len(), ThemePreset::ALL.len());
        let labels: Vec<&str> = super::PRESET_PALETTES
            .iter()
            .map(|preset| preset.label)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Original", "Blue", "Indigo", "Violet", "Rose", "Amber", "Green"
            ]
        );
        for (index, preset) in ThemePreset::ALL.into_iter().enumerate() {
            assert_eq!(super::preset_palette(preset).label, labels[index]);
        }
    }

    #[test]
    fn every_seed_equals_its_light_primary() {
        for palette in super::PRESET_PALETTES {
            assert_eq!(
                format!("#{:06X}", palette.seed),
                palette.light[0],
                "{} seed must match its light primary",
                palette.label
            );
        }
    }

    #[test]
    fn preset_accent_values_are_complete_hex_colors() {
        for palette in super::PRESET_PALETTES {
            for color in palette
                .light
                .iter()
                .chain(palette.dark.iter())
                .chain(palette.swatch.iter())
                .chain(palette.swatch_ink.iter())
            {
                assert!(
                    color.starts_with('#'),
                    "{} has a non-hex colour",
                    palette.label
                );
                assert_eq!(
                    color.len(),
                    7,
                    "{} colour {color} is not opaque #RRGGBB",
                    palette.label
                );
                assert!(
                    color[1..].chars().all(|c| c.is_ascii_hexdigit()),
                    "{} colour {color} has non-hex digits",
                    palette.label
                );
            }
            assert_ne!(
                palette.light[0], palette.dark[0],
                "{} needs distinct light/dark primaries",
                palette.label
            );
        }
    }
}
