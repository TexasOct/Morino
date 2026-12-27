//! View-only anchor geometry. Scrolling never submits a preference intent or
//! recreates an input; category custody remains with the panel.
use nsh_core::{element::ScrollEvent, prelude::*};

use super::{MessageId, Page};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::view) enum Section {
    Theme,
    Accent,
    Material,
    UnifiedFont,
    UiFont,
    FileFont,
    TerminalFont,
    SyntaxLight,
    SyntaxDark,
    Resources,
    Shortcuts,
    Language,
    Updates,
}
impl Section {
    pub(in crate::view) const ALL: [Self; 13] = [
        Self::Theme,
        Self::Accent,
        Self::Material,
        Self::UnifiedFont,
        Self::UiFont,
        Self::FileFont,
        Self::TerminalFont,
        Self::SyntaxLight,
        Self::SyntaxDark,
        Self::Resources,
        Self::Shortcuts,
        Self::Language,
        Self::Updates,
    ];
    pub(in crate::view) fn id(self) -> &'static str {
        match self {
            Self::Theme => "settings-theme",
            Self::Accent => "settings-accent",
            Self::Material => "settings-material",
            Self::UnifiedFont => "settings-unified-font",
            Self::UiFont => "settings-ui-font",
            Self::FileFont => "settings-file-font",
            Self::TerminalFont => "settings-terminal-font",
            Self::SyntaxLight => "settings-syntax-light",
            Self::SyntaxDark => "settings-syntax-dark",
            Self::Resources => "settings-resources",
            Self::Language => "settings-language",
            Self::Shortcuts => "settings-shortcuts",
            Self::Updates => "settings-updates",
        }
    }
    pub(in crate::view) fn page(self) -> Page {
        match self {
            Self::Theme | Self::Accent | Self::Material => Page::Appearance,
            Self::UnifiedFont | Self::UiFont | Self::FileFont | Self::TerminalFont => Page::Fonts,
            Self::SyntaxLight | Self::SyntaxDark | Self::Resources => Page::Syntax,
            Self::Language => Page::Language,
            Self::Shortcuts => Page::Shortcuts,
            Self::Updates => Page::About,
        }
    }
    pub(in crate::view) fn caption(self) -> morino_i18n::message::MessageRef {
        match self {
            Self::Theme => MessageId::SettingsTheme.into(),
            Self::Accent => crate::i18n::SettingsMessage::SettingsThemeColors.into(),
            Self::Material => crate::i18n::SettingsMessage::SettingsMaterial.into(),
            Self::UnifiedFont => crate::i18n::SettingsMessage::SettingsFontUnified.into(),
            Self::UiFont => crate::i18n::SettingsMessage::SettingsFontUi.into(),
            Self::FileFont => crate::i18n::SettingsMessage::SettingsFontFile.into(),
            Self::TerminalFont => crate::i18n::SettingsMessage::SettingsFontTerminal.into(),
            Self::SyntaxLight => crate::i18n::SettingsMessage::SyntaxLightTheme.into(),
            Self::SyntaxDark => crate::i18n::SettingsMessage::SyntaxDarkTheme.into(),
            Self::Resources => crate::i18n::SettingsMessage::SettingsSyntaxResources.into(),
            Self::Language => crate::i18n::SettingsMessage::LocaleAccessibility.into(),
            Self::Shortcuts => crate::i18n::SettingsMessage::SettingsShortcuts.into(),
            Self::Updates => crate::i18n::SettingsMessage::SettingsUpdates.into(),
        }
    }
    pub(in crate::view) fn first(page: Page) -> Self {
        Self::ALL
            .into_iter()
            .find(|section| section.page() == page)
            .unwrap()
    }
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Geometry {
    offset: f32,
    height: f32,
    content: f32,
}
#[derive(Clone, Copy, PartialEq)]
struct Destination {
    section: Section,
    offset: f32,
}

#[derive(Clone, Copy)]
pub(in crate::view) struct Document {
    pub(in crate::view) active: Signal<Section>,
    /// An explicit directory activation, including repeated activation of the
    /// same section. The shell uses this only to dismiss its compact drawer.
    pub(in crate::view) requests: Signal<u64>,
    anchors: Signal<[Option<f32>; Section::ALL.len()]>,
    geometry: Signal<Geometry>,
    requested: Signal<Option<Section>>,
    pinned: Signal<Option<Destination>>,
    /// Serialize layout-driven commands so a report for older geometry cannot
    /// be mistaken for user scrolling against a newer destination.
    in_flight: Signal<Option<Destination>>,
    pub(in crate::view) viewport: ElementRef,
}
impl Document {
    pub(in crate::view) fn new() -> Self {
        Self {
            active: signal(Section::Theme),
            requests: signal(0),
            anchors: signal([None; Section::ALL.len()]),
            geometry: signal(Geometry::default()),
            requested: signal(None),
            pinned: signal(None),
            in_flight: signal(None),
            viewport: element_ref(),
        }
    }
    pub(in crate::view) fn anchor(self, section: Section, bounds: &Bounds<Points>) {
        self.anchors
            .update(|anchors| anchors[section.index()] = Some(bounds.origin.y.0));
        self.layout_changed();
    }
    pub(in crate::view) fn viewport_layout(self, bounds: &Bounds<Points>) {
        self.geometry
            .update(|geometry| geometry.height = bounds.size.height.0);
        self.layout_changed();
    }
    pub(in crate::view) fn content_layout(self, bounds: &Bounds<Points>) {
        self.geometry
            .update(|geometry| geometry.content = bounds.size.height.0);
        self.layout_changed();
    }
    pub(in crate::view) fn jump(self, section: Section) {
        self.active.set(section);
        self.requests
            .update(|revision| *revision = revision.wrapping_add(1));
        self.requested.set(Some(section));
        self.pinned.set(None);
        self.resume_jump();
    }
    fn layout_changed(self) {
        if self.requested.get_untracked().is_some() {
            self.resume_jump();
        } else {
            self.sync_active();
        }
    }
    /// Layout may arrive after a click (hidden shell), or change after locale,
    /// resize, catalog or draft expansion. Recompute the clamped destination
    /// without feeding scrollspy back into navigation.
    fn resume_jump(self) {
        let Some(section) = self.requested.get_untracked() else {
            return;
        };
        let Some(y) = self.anchors.get_untracked()[section.index()] else {
            return;
        };
        let geometry = self.geometry.get_untracked();
        if geometry.height <= 0.0 || geometry.content <= 0.0 {
            return;
        }
        let offset = (y - 24.0).clamp(0.0, (geometry.content - geometry.height).max(0.0));
        if self.in_flight.get_untracked().is_some() {
            return;
        }
        if self
            .pinned
            .get_untracked()
            .is_some_and(|pin| pin.section == section && (pin.offset - offset).abs() <= 0.5)
        {
            return;
        }
        let destination = Destination { section, offset };
        self.pinned.set(Some(destination));
        self.in_flight.set(Some(destination));
        self.viewport.scroll_to(point(px(0.0), px(offset)), false);
    }
    pub(in crate::view) fn scrolled(self, event: &ScrollEvent) {
        let offset = event.offset.y.0.max(0.0);
        // Native offset-only events omit sizes. Keep the authoritative layout
        // measurements rather than replacing them with payload defaults.
        self.geometry.update(|geometry| {
            geometry.offset = offset;
            if event.size.height.0 > 0.0 {
                geometry.height = event.size.height.0;
            }
            if event.content_size.height.0 > 0.0 {
                geometry.content = event.content_size.height.0;
            }
        });
        if let Some(command) = self.in_flight.get_untracked() {
            self.in_flight.set(None);
            let geometry = self.geometry.get_untracked();
            let clamped = command
                .offset
                .clamp(0.0, (geometry.content - geometry.height).max(0.0));
            if (offset - command.offset).abs() <= 1.0 || (offset - clamped).abs() <= 1.0 {
                // Any reflow while the command was in flight is folded into
                // this next destination, after the old report is consumed.
                self.resume_jump();
                if let Some(section) = self.requested.get_untracked() {
                    self.active.set(section);
                    return;
                }
            }
            // A later click may have cleared the old pin while this command
            // was pending. A mismatched viewport still cancels every pending
            // target, not only the destination that issued this command.
            self.drag_started();
        }
        if let Some(pin) = self.pinned.get_untracked() {
            if (offset - pin.offset).abs() <= 1.0 {
                self.active.set(pin.section);
                return;
            }
            // Offset reports can be coalesced with a notch-wheel movement,
            // which has no drag-start event. The actual viewport always wins;
            // never wait indefinitely for a particular offset acknowledgement.
            self.drag_started();
        }
        self.sync_active();
    }
    fn sync_active(self) {
        let geometry = self.geometry.get_untracked();
        self.active.set(section_at(
            &self.anchors.get_untracked(),
            geometry.offset,
            geometry.height,
            geometry.content,
        ));
    }
    pub(in crate::view) fn drag_started(self) {
        self.in_flight.set(None);
        self.pinned.set(None);
        self.requested.set(None);
    }
}

fn section_at(
    anchors: &[Option<f32>; Section::ALL.len()],
    offset: f32,
    height: f32,
    content: f32,
) -> Section {
    if content > height && offset + height >= content - 1.0 {
        return Section::Updates;
    }
    Section::ALL
        .into_iter()
        .rfind(|section| anchors[section.index()].is_some_and(|y| y <= offset + 25.0))
        .unwrap_or(Section::Theme)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrollspy_crosses_business_categories_and_handles_document_end() {
        let anchors = std::array::from_fn(|index| Some(index as f32 * 100.0));
        // Offsets come from the section's own index: the material section only
        // exists on the host that draws a window material.
        for expected in [
            Section::Theme,
            Section::UnifiedFont,
            Section::SyntaxLight,
            Section::Shortcuts,
            Section::Language,
        ] {
            let offset = anchors[expected.index()].unwrap();
            assert_eq!(section_at(&anchors, offset, 200.0, 1400.0), expected);
        }
        assert_eq!(
            section_at(&anchors, 1000.0, 400.0, 1400.0),
            Section::Updates
        );
    }
}
