//! Retained settings destination aligned with the Dia visual system.
//! Native controls use the original neutral selection and preference writer.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_domain::settings::{
    appearance::{AppearancePreference, ThemeIntensity, ThemePreset},
    fonts::{FontPreferences, FontTarget, TerminalLineHeight},
    locale::LocalePreference,
    material::{MaterialIntensity, MaterialPreferences},
    notifications::NotificationPreferences,
    shortcuts::{Shortcut, ShortcutPatch, ShortcutPreferences},
    syntax::SyntaxThemePreferences,
};
use morino_i18n::message::MessageId;
use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    design::{FeedbackLevel, motion, typography::TERMINAL},
    style::{self, ColorRole, ModernStyled, shape, space},
};
use morino_ui_surface::plugin::ClientPreferencesService;
use morino_ui_syntax::service::SyntaxService;
use nsh_core::{platform::Appearance, prelude::*};

use super::{
    copy::{Copy, SettingsCopy},
    navigation::{Page, document::Document},
    syntax::{
        SyntaxActions, SyntaxCatalogView, SyntaxOperation, SyntaxOperationKind, SyntaxPreview,
        SyntaxRequest, SyntaxResourcePicker, SyntaxResourceState, resources,
    },
    updates::UpdateView,
};
use crate::{
    SettingsPreferences,
    preferences::{Category, Preferences, Update},
    selection::{CategoryFeedback, Selection},
    style::{
        dimension::{SETTINGS_CHOICES, SETTINGS_MODE_PREVIEW, SETTINGS_STACK_WINDOW},
        typography::SETTINGS_ROW,
    },
};

#[derive(Clone, PartialEq)]
pub(super) struct Feedback {
    /// The neutral snapshot every category renders from.
    pub(super) preferences: SettingsPreferences,
    pub(super) loaded: bool,
    pub(super) local_loaded: bool,
    pub(super) appearance: CategoryFeedback,
    pub(super) preset: CategoryFeedback,
    pub(super) fonts: CategoryFeedback,
    pub(super) shortcuts: CategoryFeedback,
    pub(super) materials: CategoryFeedback,
    pub(super) notifications: CategoryFeedback,
    pub(super) locale: CategoryFeedback,
    pub(super) syntax_light: CategoryFeedback,
    pub(super) syntax_dark: CategoryFeedback,
    /// Worker bootstrap / document-read failure. Rendered once, never as a
    /// category's own error.
    pub(super) surface: Option<String>,
}

impl Feedback {
    fn of(selection: &Selection) -> Self {
        Self {
            preferences: selection.state.preferences().clone(),
            loaded: selection.loaded,
            local_loaded: selection.local_loaded,
            appearance: selection.feedback(Category::Appearance),
            preset: selection.feedback(Category::Preset),
            fonts: selection.feedback(Category::Fonts),
            shortcuts: selection.feedback(Category::Shortcuts),
            materials: selection.feedback(Category::Materials),
            notifications: selection.feedback(Category::Notifications),
            locale: selection.feedback(Category::Locale),
            syntax_light: selection.feedback(Category::SyntaxLight),
            syntax_dark: selection.feedback(Category::SyntaxDark),
            surface: selection.surface_error(),
        }
    }

    /// Retry is only offered after a category's save actually failed. Fresh
    /// choices save automatically, and an in-flight flush already owns Retry.
    pub(super) fn can_save(&self) -> bool {
        self.loaded
            && [
                &self.appearance,
                &self.preset,
                &self.fonts,
                &self.shortcuts,
                &self.materials,
                &self.notifications,
                &self.locale,
                &self.syntax_light,
                &self.syntax_dark,
            ]
            .into_iter()
            .any(|category| category.unsaved && category.error.is_some() && !category.flushing)
    }
}

#[derive(Clone)]
pub struct SettingsPanel {
    open: Signal<bool>,
    pub(super) page: Memo<Page>,
    pub(super) document: Document,
    pub(super) detail: Signal<bool>,
    pub(super) composing: Signal<bool>,
    pub(super) search: Signal<String>,
    pub(super) search_open: Signal<bool>,
    pub(super) search_composing: Signal<bool>,
    /// Settings Selects share the popup navigation pin. Font search IME is
    /// framework-owned, so pin for the whole popup lifetime.
    pub(super) font_picker_open: Signal<bool>,
    pub(super) syntax_picker_open: Signal<bool>,
    pub(super) syntax_preview: Signal<Option<SyntaxPreview>>,
    pub(super) copy: Copy,
    selection: Stored<Selection>,
    pub(super) feedback: Signal<Feedback>,
    /// Accepted service catalog; `None` until it is published.
    pub(super) catalog: Signal<Option<SyntaxCatalogView>>,
    pub(super) syntax_resource_error: Signal<Option<String>>,
    /// Real platform inventory, independent of persisted font overrides.
    pub(super) font_catalog: Signal<Result<Vec<String>, String>>,
    pub(super) actions: Signal<Option<SyntaxActions>>,
    /// Fixed-size resource-operation state: this view's own admission and last
    /// terminal result, plus the owner's current foreign operation.
    pub(super) syntax: Signal<SyntaxResourceState>,
    pub(super) updates: Signal<UpdateView>,
    pub(super) app_version: Option<Rc<str>>,
    pub(super) notification_bridge: Signal<Option<super::notifications::NotificationSystemBridge>>,
    worker: Option<Rc<Preferences>>,
    snapshot: Rc<RefCell<SettingsPreferences>>,
    hydrated: Rc<Cell<bool>>,
}
impl SettingsPanel {
    pub fn with_app_version(mut self, version: impl Into<String>) -> Self {
        self.app_version = Some(Rc::<str>::from(version.into()));
        self
    }

    /// Mount the destination over the injected worker. A worker that could not
    /// start is a surface failure: choices stay unsaved and say so.
    pub fn new(worker: Result<Preferences, String>) -> Self {
        crate::i18n::register();
        let mut selection = Selection::default();
        let worker = match worker {
            Ok(worker) => Some(Rc::new(worker)),
            Err(error) => {
                selection.state.save_failed(error);
                None
            }
        };
        let initial_feedback = Feedback::of(&selection);
        let initial_preferences = initial_feedback.preferences.clone();
        let document = Document::new();
        let page = computed(move || document.active.get().page());
        let panel = Self {
            open: signal(false),
            search: signal(String::new()),
            search_open: signal(false),
            search_composing: signal(false),
            font_picker_open: signal(false),
            syntax_picker_open: signal(false),
            syntax_preview: signal_with(None, SignalEquals::Never),
            page,
            document,
            detail: signal(false),
            composing: signal(false),
            copy: Copy::new(),
            feedback: signal(initial_feedback),
            selection: stored(selection),
            catalog: signal(None),
            syntax_resource_error: signal(None),
            font_catalog: signal(Err(String::new())),
            actions: signal_with(None, SignalEquals::Never),
            updates: signal_with(Default::default(), SignalEquals::Never),
            app_version: None,
            notification_bridge: signal_with(None, SignalEquals::Never),
            syntax: signal(SyntaxResourceState::default()),
            worker,
            snapshot: Rc::new(RefCell::new(initial_preferences)),
            hydrated: Rc::new(Cell::new(false)),
        };
        let feedback = panel.feedback;
        let copy = panel.copy;
        super::observe_feedback(move || {
            let all = feedback.get();
            let key = (
                all.surface.clone(),
                [
                    all.appearance.error.clone(),
                    all.preset.error.clone(),
                    all.fonts.error.clone(),
                    all.shortcuts.error.clone(),
                    all.materials.error.clone(),
                    all.notifications.error.clone(),
                    all.locale.error.clone(),
                    all.syntax_light.error.clone(),
                    all.syntax_dark.error.clone(),
                ],
            );
            let mut messages = all.surface.clone().into_iter().collect::<Vec<_>>();
            for (category, title) in [
                (
                    &all.appearance,
                    crate::i18n::SettingsMessage::SettingsAppearance,
                ),
                (
                    &all.preset,
                    crate::i18n::SettingsMessage::SettingsThemeColors,
                ),
                (&all.fonts, crate::i18n::SettingsMessage::SettingsFonts),
                (
                    &all.shortcuts,
                    crate::i18n::SettingsMessage::SettingsShortcuts,
                ),
                (
                    &all.materials,
                    crate::i18n::SettingsMessage::SettingsMaterial,
                ),
                (
                    &all.notifications,
                    crate::i18n::SettingsMessage::SettingsNotifications,
                ),
                (
                    &all.locale,
                    crate::i18n::SettingsMessage::LocaleAccessibility,
                ),
                (
                    &all.syntax_light,
                    crate::i18n::SettingsMessage::SyntaxLightTheme,
                ),
                (
                    &all.syntax_dark,
                    crate::i18n::SettingsMessage::SyntaxDarkTheme,
                ),
            ] {
                if let Some(reason) = &category.error {
                    messages.push(untracked(|| {
                        copy.format(
                            crate::i18n::SettingsMessage::SettingsPreferencesFailed,
                            &[("title", copy.text(title)), ("reason", reason.clone())],
                        )
                    }));
                }
            }
            (
                key,
                messages
                    .into_iter()
                    .map(|text| (text, FeedbackLevel::Error))
                    .collect(),
            )
        });
        let syntax = panel.syntax;
        let catalog = panel.catalog;
        let error = panel.syntax_resource_error;
        super::observe_feedback(move || {
            let state = syntax.get();
            let key = (
                state.clone(),
                catalog.get().map(|c| c.diagnostics),
                error.get(),
            );

            let mut messages = vec![(untracked(|| state.local_line(copy)), state.local_level())];
            messages.extend(
                untracked(|| state.external_line(copy)).map(|text| (text, state.external_level())),
            );
            messages.extend(
                catalog
                    .get()
                    .into_iter()
                    .flat_map(|catalog| catalog.diagnostics)
                    .map(|text| (text, FeedbackLevel::Warning)),
            );
            messages.extend(error.get().map(|text| (text, FeedbackLevel::Error)));
            (key, messages)
        });
        let fonts = panel.font_catalog;
        super::observe_feedback(move || {
            let value = fonts.get();
            let messages = match value.clone() {
                Err(error) if !error.is_empty() => {
                    vec![untracked(|| {
                        copy.text(crate::i18n::SettingsMessage::SettingsFontCatalogUnavailable)
                    })]
                }
                Ok(names) if names.is_empty() => {
                    vec![untracked(|| {
                        copy.text(crate::i18n::SettingsMessage::SettingsFontCatalogUnavailable)
                    })]
                }
                _ => Vec::new(),
            };
            (
                value,
                messages
                    .into_iter()
                    .map(|text| (text, FeedbackLevel::Warning))
                    .collect(),
            )
        });
        if let Some(mut wake) = panel
            .worker
            .as_ref()
            .map(|worker| worker.subscribe_updates())
        {
            let poll = panel.clone();
            let task = spawn(async move {
                loop {
                    wake.borrow_and_update();
                    batch(|| {
                        while let Some(update) =
                            poll.worker.as_ref().and_then(|worker| worker.take_next())
                        {
                            poll.apply(update);
                        }
                    });
                    if wake.changed().await.is_err() {
                        break;
                    }
                }
            });
            cleanup(move || task.cancel());
        }
        panel
    }
    /// Inject platform-enumerated family names. No preference revision is changed.
    /// Errors leave explicit custom entry and stored unavailable families usable.
    pub fn set_font_catalog(&self, catalog: Result<Vec<String>, String>) {
        self.font_catalog.set(catalog.map(|mut names| {
            names.retain(|name| !name.trim().is_empty());
            names.sort_by_key(|name| name.to_lowercase());
            names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            names
        }));
    }
    fn publish(&self) {
        let feedback = self.selection.with(|selection| Feedback::of(selection));
        if feedback.loaded || feedback.local_loaded {
            self.hydrated.set(true);
        }
        *self.snapshot.borrow_mut() = feedback.preferences.clone();
        // Before validated hydration, do not replace the OS choice with defaults.
        let previous = self.feedback.get_untracked();
        if (feedback.loaded || feedback.local_loaded || feedback.appearance.unsaved)
            && ((!previous.loaded && !previous.local_loaded && !previous.appearance.unsaved)
                || feedback.preferences.appearance != previous.preferences.appearance)
        {
            set_color_scheme(match feedback.preferences.appearance {
                AppearancePreference::System => Appearance::System,
                AppearancePreference::Light => Appearance::Light,
                AppearancePreference::Dark => Appearance::Dark,
            });
        }
        self.feedback.update(|current| *current = feedback);
    }
    /// Local decoding completed (successfully or with a surfaced failure). The
    /// app uses this barrier to release connections after consumers settle.
    pub fn local_ready(&self) -> Memo<bool> {
        let feedback = self.feedback;
        let unavailable = self.worker.is_none();
        computed(move || unavailable || feedback.get().local_loaded)
    }
    pub fn activate_preferences(&self) {
        if let Some(worker) = &self.worker {
            worker.activate();
        }
    }
    fn apply(&self, update: Update) {
        self.selection
            .with(|selection| selection.apply(update, self.worker.as_deref()));
        self.publish();
    }
    fn choose(&self, value: AppearancePreference) {
        self.selection
            .with(|selection| selection.select(value, self.worker.as_deref()));
        self.publish();
    }
    pub(super) fn choose_preset(&self, value: ThemePreset) {
        self.selection
            .with(|selection| selection.select_preset(value, self.worker.as_deref()));
        self.publish();
    }
    pub(super) fn choose_theme_intensity(&self, value: ThemeIntensity) {
        self.selection
            .with(|selection| selection.select_theme_intensity(value, self.worker.as_deref()));
        self.publish();
    }
    pub(super) fn choose_material_enabled(&self, enabled: bool) {
        self.selection
            .with(|selection| selection.select_material_enabled(enabled, self.worker.as_deref()));
        self.publish();
    }
    pub(super) fn choose_material_intensity(&self, intensity: MaterialIntensity) {
        self.selection.with(|selection| {
            selection.select_material_intensity(intensity, self.worker.as_deref())
        });
        self.publish();
    }
    pub fn material_preferences(&self) -> Memo<MaterialPreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.materials)
    }
    pub(super) fn choose_locale(&self, value: LocalePreference) {
        self.selection
            .with(|selection| selection.select_locale(value, self.worker.as_deref()));
        self.publish();
    }
    pub(super) fn choose_syntax_theme(&self, dark: bool, id: Option<String>) {
        self.selection.with(|selection| {
            selection.select_syntax_theme(dark, id, self.worker.as_deref());
        });
        self.publish();
    }
    /// Save outstanding choices through the same writer as immediate changes:
    /// flush admitted revisions and resubmit choices that were never admitted.
    pub(super) fn save(&self) {
        if self.interaction_blocked().get_untracked() || !self.feedback.get_untracked().can_save() {
            return;
        }
        self.selection.with(|selection| {
            for category in Category::ALL {
                selection.retry(category, self.worker.as_deref());
            }
        });
        self.publish();
    }
    /// Live accent preset for the shell style owner. Reading this memo subscribes
    /// the caller to the persisted choice.
    pub fn shortcuts(&self) -> Memo<ShortcutPreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.shortcuts.clone())
    }

    pub fn theme_preset(&self) -> Memo<ThemePreset> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.theme_preset)
    }

    pub fn theme_intensity(&self) -> Memo<ThemeIntensity> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.theme_intensity)
    }
    /// None until local or online hydration; other intents are not locale authority.
    /// Persisted language interpretation stays with the existing typed locale policy.
    pub fn locale_preference(&self) -> Memo<Option<LocalePreference>> {
        let feedback = self.feedback;
        computed(move || {
            let feedback = feedback.get();
            (feedback.local_loaded || feedback.loaded).then(|| {
                LocalePreference::from_persisted(feedback.preferences.locale_override.as_deref())
            })
        })
    }
    /// Live light/dark syntax theme IDs for the highlight owner.
    pub fn syntax_themes(&self) -> Memo<SyntaxThemePreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.syntax.clone())
    }
    /// Use the host's shared worker and platform picker, or show its startup error.
    pub fn attach_syntax_service(
        &self,
        service: Result<SyntaxService, String>,
        picker: SyntaxResourcePicker,
    ) {
        match service {
            Ok(service) => resources::attach(self.clone(), service, picker),
            Err(error) => self.set_syntax_resource_error(Some(error)),
        }
    }
    pub fn attach_notification_bridge(
        &self,
        bridge: super::notifications::NotificationSystemBridge,
    ) {
        self.notification_bridge.set(Some(bridge));
    }
    pub fn notification_preferences(&self) -> Memo<NotificationPreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.notifications)
    }
    pub fn choose_notifications(&self, notifications: NotificationPreferences) {
        self.selection.with(|selection| {
            selection.select_notifications(notifications, self.worker.as_deref())
        });
        self.publish();
    }
    pub fn jump_to_notifications(&self) {
        self.document
            .jump(super::navigation::document::Section::Notifications);
        self.detail.set(true);
    }
    /// Both previews belong to the retained continuous document, not the
    /// currently highlighted directory entry. Release work when Settings closes.
    pub(super) fn syntax_preview_active(&self) -> Memo<bool> {
        let open = self.open;
        computed(move || open.get())
    }
    /// Attach the syntax resource owner's catalog/status and actions. Until it is
    /// attached, the category shows only the persisted IDs, never an invented
    /// list of selectable resources.
    pub(super) fn attach_syntax_resources(
        &self,
        catalog: SyntaxCatalogView,
        actions: SyntaxActions,
    ) {
        // Same-owner refreshes keep in-flight state; a new owner token cannot
        // confirm the previous owner's pending request.
        self.syntax.update(|state| state.attached(catalog.owner));
        self.catalog.set(Some(catalog));
        self.actions.set(Some(actions));
    }
    /// Resource bootstrap/liveness failure, independent of admitted operations.
    pub(super) fn set_syntax_resource_error(&self, error: Option<String>) {
        self.syntax_resource_error.set(error);
    }
    /// Owner-published lifecycle for one request it admitted. Settings never
    /// invents these states: every admitted request needs a `Pending` followed by
    /// a terminal state, and a request that never ran stays a refusal instead.
    pub(super) fn publish_syntax_operation(&self, operation: SyntaxOperation) {
        self.syntax.update(|state| state.published(operation));
    }
    /// Use the same accepted resources as Files for the previews.
    pub(super) fn set_syntax_preview(&self, preview: SyntaxPreview) {
        self.syntax_preview.set(Some(preview));
    }
    /// Record this view's own admission outcome: the owner's request identity, or
    /// the reason nothing started.
    pub(super) fn record_syntax_admission(
        &self,
        kind: SyntaxOperationKind,
        outcome: Result<SyntaxRequest, String>,
    ) {
        self.syntax.update(|state| state.admitted(kind, outcome));
    }
    /// Read-only live resolution; never persist the resolved fallback as an override.
    pub fn font_family(&self, target: FontTarget) -> Memo<String> {
        let feedback = self.feedback;
        computed(move || {
            let state = feedback.get();
            let resolved = state.preferences.fonts.resolve(target);
            match target {
                FontTarget::File | FontTarget::Terminal => ui_kit::fonts::mono_font_stack(resolved),
                FontTarget::Unified | FontTarget::Ui => ui_kit::fonts::ui_font_stack(resolved),
            }
        })
    }
    /// Live terminal typography in points and relative line-height ticks.
    pub fn terminal_typography(&self) -> Memo<(u8, TerminalLineHeight)> {
        let feedback = self.feedback;
        computed(move || {
            let fonts = feedback.get().preferences.fonts;
            (
                fonts.terminal_size(TERMINAL.size as u8),
                fonts.terminal_line_height_scale,
            )
        })
    }

    /// Effective override, including Unified inheritance but not the theme default.
    pub fn resolved_font_size(&self, target: FontTarget) -> Memo<Option<u8>> {
        let feedback = self.feedback;
        computed(move || feedback.with(|f| f.preferences.fonts.resolve_size(target)))
    }

    pub(super) fn choose_font_size(&self, target: FontTarget, size: Option<u8>) {
        self.selection
            .with(|selection| selection.select_font_size(target, size, self.worker.as_deref()));
        self.publish();
    }

    /// Raw resolved UI family for native consumers with their own system fallback.
    pub fn resolved_ui_font_family(&self) -> Memo<Option<String>> {
        let feedback = self.feedback;
        computed(move || {
            feedback
                .get()
                .preferences
                .fonts
                .resolve(FontTarget::Ui)
                .map(str::to_owned)
        })
    }

    /// Build the neutral client-preferences projection exposed across `FrameServices`.
    pub fn client_preferences(&self) -> ClientPreferencesService {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            ClientPreferencesService {
                ui_font_family: self.font_family(FontTarget::Ui),
                resolved_ui_font_family: self.resolved_ui_font_family(),
                editor_font_family: self.font_family(FontTarget::File),
                mono_font_family: self.font_family(FontTarget::Terminal),
                mono_typography: self.terminal_typography(),
                shortcuts: self.shortcuts(),
            }
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            ClientPreferencesService {
                ui_font_family: computed(|| ui_kit::fonts::DEFAULT_UI_FONT_STACK.to_owned()),
                resolved_ui_font_family: computed(|| None),
                editor_font_family: computed(|| ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()),
                mono_font_family: computed(|| ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()),
                mono_typography: computed(|| (TERMINAL.size as u8, TerminalLineHeight::default())),
                shortcuts: computed(ShortcutPreferences::default),
            }
        }
    }
    pub(super) fn choose_shortcuts(&self, patch: ShortcutPatch) {
        self.selection
            .with(|selection| selection.select_shortcuts(patch, self.worker.as_deref()));
        self.publish();
    }

    pub(super) fn choose_font(&self, target: FontTarget, family: Option<String>) {
        self.selection.with(|selection| {
            selection.select_font(target, family, self.worker.as_deref());
        });
        self.publish();
    }

    /// Reactive neutral preference document, including optimistic local changes.
    pub fn preferences(&self) -> Memo<SettingsPreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences)
    }

    /// Latest neutral preference document, including optimistic local changes.
    pub fn preference_snapshot(&self) -> SettingsPreferences {
        self.snapshot.borrow().clone()
    }

    /// Whether the local preferences document has been decoded into the panel.
    pub fn preferences_hydrated(&self) -> bool {
        self.hydrated.get()
    }

    /// Applies one appearance change through the shared preference writer.
    pub fn select_appearance(&self, value: AppearancePreference) {
        self.choose(value);
    }

    /// Applies one theme preset through the shared preference writer.
    pub fn select_preset(&self, value: ThemePreset) {
        self.choose_preset(value);
    }

    /// Applies one theme tint intensity (`1..=9`) through the shared preference writer.
    pub fn select_theme_intensity(&self, value: ThemeIntensity) {
        self.choose_theme_intensity(value);
    }

    /// Applies one locale preference through the shared preference writer.
    pub fn select_locale(&self, value: LocalePreference) {
        self.choose_locale(value);
    }

    /// Applies the material toggle through the shared preference writer.
    pub fn select_material_enabled(&self, enabled: bool) {
        self.choose_material_enabled(enabled);
    }

    /// Applies the material intensity through the shared preference writer.
    pub fn select_material_intensity(&self, intensity: MaterialIntensity) {
        self.choose_material_intensity(intensity);
    }

    /// Applies one font family choice through the shared preference writer.
    pub fn select_font_family(&self, target: FontTarget, family: Option<String>) {
        self.choose_font(target, family);
    }

    /// Applies one font size choice through the shared preference writer.
    pub fn select_font_size(&self, target: FontTarget, size: Option<u8>) {
        self.choose_font_size(target, size);
    }

    /// Applies one syntax theme choice through the shared preference writer.
    pub fn select_syntax(&self, dark: bool, id: Option<String>) {
        self.choose_syntax_theme(dark, id);
    }

    /// Validates and applies a global shortcut patch through the shared writer.
    pub fn try_select_shortcuts(&self, patch: ShortcutPatch) -> bool {
        let mut next = self.preference_snapshot();
        next.shortcuts.apply(&patch);
        if next
            .shortcuts
            .validate(morino_domain::settings::shortcuts::Platform::current())
            .is_err()
        {
            return false;
        }
        self.choose_shortcuts(patch);
        true
    }

    pub(super) fn reset_fonts(&self) {
        self.selection
            .with(|selection| selection.reset_fonts(self.worker.as_deref()));
        self.publish();
    }
    /// Install the application's reactive, MessageId-backed localization adapter.
    /// Does not recreate controls, drafts or preference custody when locale changes.
    pub fn set_copy(&self, copy: SettingsCopy) {
        self.copy.0.set(copy);
    }
    pub fn is_open(&self) -> Signal<bool> {
        self.open
    }
    pub fn search_open(&self) -> Signal<bool> {
        self.search_open
    }
    pub fn is_search_active(&self) -> bool {
        self.search_open.get() || !self.search.get().is_empty()
    }
    pub fn toggle_search(&self) {
        if self.interaction_blocked().get_untracked() {
            return;
        }
        let next = !(self.search_open.get_untracked() || !self.search.get_untracked().is_empty());
        self.search_open.set(next);
        if !next && !self.search_composing.get_untracked() {
            self.search.set(String::new());
        }
    }
    pub fn active_category_title(&self) -> String {
        self.copy.text(
            self.page
                .get()
                .caption_for(super::navigation::mobile_pruned()),
        )
    }
    pub fn active_group_title(&self) -> String {
        self.copy.text(self.page.get().group_caption())
    }
    pub(crate) fn interaction_blocked(&self) -> Memo<bool> {
        let composing = self.composing;
        let search_composing = self.search_composing;
        let font_picker_open = self.font_picker_open;
        let syntax_picker_open = self.syntax_picker_open;
        computed(move || {
            composing.get()
                || search_composing.get()
                || font_picker_open.get()
                || syntax_picker_open.get()
        })
    }
    pub fn trigger(&self) -> impl IntoElement {
        self.guarded_trigger(|| false)
    }
    pub fn guarded_trigger(&self, blocked: impl Fn() -> bool + 'static) -> impl IntoElement {
        let open = self.open;
        let blocked = Rc::new(blocked);
        let unavailable = blocked.clone();
        let unavailable_style = blocked.clone();
        let interaction_blocked = self.interaction_blocked();
        let copy = self.copy;
        ui_kit::button::labeled_button(ButtonTone::Secondary, ButtonSize::Default, "settings")
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(unavailable_style(), 1.0))
            })
            .disabled(move || unavailable() || interaction_blocked.get())
            .accessibility_label(move || Some(copy.text(MessageId::SettingsTitle).into()))
            .selected(move || open.get())
            .on_press(move || {
                if !blocked() && !interaction_blocked.get() {
                    open.update(|open| *open = !*open);
                }
            })
            .child(text(move || copy.text(MessageId::SettingsTitle)))
    }
    /// Retained Settings navigation; mount once beside `page`.
    pub fn sidebar(&self) -> impl IntoElement + use<> {
        super::navigation::sidebar(self.clone())
    }
    /// One retained, independently scrollable Modern settings card.
    pub fn page(&self) -> impl IntoElement + use<> {
        super::navigation::page(self.clone())
    }
    /// Explicit directory-activation revision. The shell may dismiss its compact
    /// drawer without making this feature own global navigation layout.
    pub fn navigation_requests(&self) -> Memo<u64> {
        let requests = self.document.requests;
        computed(move || requests.get())
    }
    /// Typed category title; the shell renders it through its current locale.
    pub fn title(&self) -> Memo<morino_i18n::message::MessageRef> {
        let page = self.page;
        computed(move || page.get().caption())
    }
    /// Effective dark appearance, including the native System projection.
    pub fn is_dark(&self) -> Memo<bool> {
        let feedback = self.feedback;
        computed(move || match feedback.get().preferences.appearance {
            AppearancePreference::Light => false,
            AppearancePreference::Dark => true,
            AppearancePreference::System => dark(),
        })
    }
    /// Explicit light/dark choice through the same custody and preference worker.
    /// Native composition must finish before a titlebar action can change it.
    pub fn toggle_dark(&self) {
        if self.interaction_blocked().get_untracked() {
            return;
        }
        let effective_dark = match self.feedback.get().preferences.appearance {
            AppearancePreference::Light => false,
            AppearancePreference::Dark => true,
            AppearancePreference::System => dark(),
        };
        self.choose(if effective_dark {
            AppearancePreference::Light
        } else {
            AppearancePreference::Dark
        });
    }
    pub(super) fn page_is_modified(&self, page: Page) -> Memo<bool> {
        let feedback = self.feedback;
        computed(move || {
            let prefs = feedback.get().preferences;
            match page {
                Page::Appearance => {
                    prefs.appearance != AppearancePreference::default()
                        || prefs.theme_preset != ThemePreset::default()
                        || prefs.theme_intensity != ThemeIntensity::default()
                        || (!super::navigation::SOLID_ONLY
                            && !super::navigation::mobile_pruned()
                            && prefs.materials != MaterialPreferences::default())
                }
                Page::Fonts => prefs.fonts != FontPreferences::default(),
                Page::Syntax => prefs.syntax != SyntaxThemePreferences::default(),
                Page::Shortcuts => prefs.shortcuts != ShortcutPreferences::default(),
                Page::Language => prefs.locale_override.is_some(),
                Page::Notifications => prefs.notifications != NotificationPreferences::default(),
                Page::About => false,
            }
        })
    }
    pub(super) fn reset_category(&self, category: Page) {
        match category {
            Page::Appearance => {
                self.choose(AppearancePreference::default());
                self.choose_preset(ThemePreset::default());
                self.choose_theme_intensity(ThemeIntensity::default());
                self.selection
                    .with(|selection| selection.reset_materials(self.worker.as_deref()));
                self.publish();
            }
            Page::Fonts => self.reset_fonts(),
            Page::Syntax => {
                self.choose_syntax_theme(false, None);
                self.choose_syntax_theme(true, None);
            }
            Page::About => (),
            Page::Language => self.choose_locale(LocalePreference::System),
            Page::Notifications => {
                self.selection
                    .with(|selection| selection.reset_notifications(self.worker.as_deref()));
                self.publish();
            }
            Page::Shortcuts => self.choose_shortcuts(
                Shortcut::EDITABLE
                    .iter()
                    .map(|&action| (action, None))
                    .collect(),
            ),
        }
    }
    #[cfg(test)]
    pub(super) fn appearance(&self) -> impl IntoElement {
        view()
            .flex_col()
            .child(self.theme())
            .child(super::preset::category(self.clone()))
            .child(super::material::controls(self.clone()))
    }
    pub(super) fn theme(&self) -> impl IntoElement {
        let copy = self.copy;
        view().flex_col().child(crate::style::setting_row(
            move || copy.text(MessageId::SettingsTheme),
            None::<fn() -> String>,
            view()
                .flex_row()
                .flex_wrap()
                .w(px(SETTINGS_CHOICES))
                .max_w(percentage(1.0))
                .gap(px(10.0))
                .style_when(|| window().width.0 <= SETTINGS_STACK_WINDOW, |s| s.w_full())
                .style_when(style::is_mobile_layout, |s| s.gap(px(8.0)))
                .child(self.option(
                    AppearancePreference::Light,
                    crate::i18n::SettingsMessage::AppearanceLight,
                ))
                .child(self.option(
                    AppearancePreference::Dark,
                    crate::i18n::SettingsMessage::AppearanceDark,
                ))
                .child(self.option(
                    AppearancePreference::System,
                    crate::i18n::SettingsMessage::AppearanceSystem,
                )),
        ))
    }
    fn option(
        &self,
        value: AppearancePreference,
        label: impl Into<morino_i18n::message::MessageRef> + std::marker::Copy + 'static,
    ) -> impl IntoElement {
        let feedback = self.feedback;
        let copy = self.copy;
        let choose = self.clone();
        let composing = self.interaction_blocked();
        let is_selected = move || feedback.get().preferences.appearance == value;
        let mobile = style::is_mobile_layout();
        let preview_block = if mobile {
            view()
                .relative()
                .w_full()
                .child(miniature(value))
                .child(
                    view()
                        .absolute()
                        .top(px(5.0))
                        .right(px(5.0))
                        .size(px(18.0))
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(style::color(ColorRole::Pane))
                        .bg(style::color(ColorRole::Accent))
                        .style_when(move || !is_selected(), |s| s.opacity(0.0))
                        .child(
                            style::icon("check")
                                .size(px(11.0))
                                .text_color(style::color(ColorRole::OnAccent)),
                        ),
                )
                .into_element()
        } else {
            miniature(value).into_element()
        };
        let label_row = if mobile {
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .child(
                    text(move || copy.text(label))
                        .text_center()
                        .number_of_lines(1u32)
                        .truncate(),
                )
                .into_element()
        } else {
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(space::XS))
                .child(
                    text(move || copy.text(label))
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1u32)
                        .truncate(),
                )
                .child(
                    view()
                        .size(px(16.0))
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(style::color(ColorRole::Accent))
                        .style_when(move || !is_selected(), |s| s.opacity(0.0))
                        .child(
                            style::icon("check")
                                .size(px(12.0))
                                .text_color(style::color(ColorRole::OnAccent)),
                        ),
                )
                .into_element()
        };
        style::press_feedback(
            style::selectable_card()
                .min_w(px(0.0))
                .bg(style::surface_fill(style::SurfaceRole::Card))
                .px(px(6.0))
                .py(px(6.0))
                .style_when(style::is_mobile_layout, |s| s.pb(px(8.0)))
                .adaptive_rounded(10.0, shape::MOBILE_ROW)
                .border_curve(style::mobile_border_curve())
                .border(px(1.0))
                .border_color(AdaptiveColor::TRANSPARENT)
                .modern_type(SETTINGS_ROW)
                .hover(|s| s.bg(style::wash_surface()))
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || composing.get())
                .selected(is_selected)
                .selected_style(|s| {
                    s.bg(style::color(ColorRole::SelectedRow))
                        .border_color(style::tint(ColorRole::Accent, 0.50))
                        .shadow(style::glass_lifted_shadows())
                        .style_when(dark, |s| s.shadow(style::glass_lifted_shadows_for(true)))
                        .text_color(style::color(ColorRole::Text))
                })
                .accessibility_label(move || Some(copy.text(label).into()))
                .on_press(move || {
                    if !composing.get() {
                        choose.choose(value);
                    }
                })
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .child(preview_block)
                        .child(label_row),
                ),
            motion::PRESS_SCALE,
        )
    }
}
fn fixed(role: ColorRole, dark: bool) -> AdaptiveColor {
    let color = AdaptiveColor::from(style::color(role));
    let value = if dark { color.dark } else { color.light };
    AdaptiveColor::new(value, value)
}
fn miniature(value: AppearancePreference) -> impl IntoElement {
    if style::is_mobile_layout() {
        let phone =
            |dark| {
                view()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .bg(move || fixed(ColorRole::Shell, dark))
                    .child(
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .h(px(14.0))
                            .px(px(6.0))
                            .child(view().w(percentage(0.42)).h(px(3.5)).rounded_full().bg(
                                move || {
                                    fixed(
                                        if dark {
                                            ColorRole::Raised
                                        } else {
                                            ColorRole::Border
                                        },
                                        dark,
                                    )
                                },
                            ))
                            .child(view().size(px(5.0)).rounded_full().bg(move || {
                                fixed(
                                    if dark {
                                        ColorRole::Raised
                                    } else {
                                        ColorRole::Border
                                    },
                                    dark,
                                )
                            })),
                    )
                    .child(
                        view()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .justify_between()
                            .rounded_t(px(7.0))
                            .bg(move || fixed(ColorRole::Pane, dark))
                            .p(px(5.0))
                            .child(
                                view()
                                    .flex_col()
                                    .gap(px(3.5))
                                    .child(view().w(percentage(0.72)).h(px(5.0)).rounded_full().bg(
                                        move || {
                                            fixed(
                                                if dark {
                                                    ColorRole::Chrome
                                                } else {
                                                    ColorRole::Inset
                                                },
                                                dark,
                                            )
                                        },
                                    ))
                                    .child(
                                        view().w(percentage(0.50)).h(px(5.0)).rounded_full().bg(
                                            move || {
                                                fixed(
                                                    if dark {
                                                        ColorRole::Chrome
                                                    } else {
                                                        ColorRole::Inset
                                                    },
                                                    dark,
                                                )
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                view()
                                    .w_full()
                                    .h(px(10.0))
                                    .rounded_full()
                                    .border(px(0.5))
                                    .border_color(move || fixed(ColorRole::Border, dark))
                                    .bg(move || {
                                        fixed(
                                            if dark {
                                                ColorRole::Raised
                                            } else {
                                                ColorRole::Pane
                                            },
                                            dark,
                                        )
                                    }),
                            ),
                    )
            };
        return view()
            .flex_row()
            .w_full()
            .h(px(72.0))
            .mb(px(space::SM))
            .rounded(px(6.0))
            .border_curve(style::mobile_border_curve())
            .border(px(1.0))
            .border_color(style::line_border())
            .overflow_hidden()
            .child(phone(value == AppearancePreference::Dark))
            .children((value == AppearancePreference::System).then(|| phone(true)));
    }
    let pane = |dark| {
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .bg(move || fixed(ColorRole::Pane, dark))
            .child(
                view()
                    .w(percentage(0.25))
                    .h_full()
                    .bg(move || fixed(ColorRole::Shell, dark)),
            )
            .child(
                view()
                    .flex_col()
                    .flex_1()
                    .m(px(space::XS))
                    .gap(px(3.0))
                    .child(view().h(px(4.0)).rounded(px(shape::INLINE)).bg(move || {
                        fixed(
                            if dark {
                                ColorRole::Raised
                            } else {
                                ColorRole::Border
                            },
                            dark,
                        )
                    }))
                    .child(view().flex_1().rounded(px(shape::INLINE)).bg(move || {
                        fixed(
                            if dark {
                                ColorRole::Chrome
                            } else {
                                ColorRole::Inset
                            },
                            dark,
                        )
                    })),
            )
    };
    view()
        .flex_row()
        .w_full()
        .h(px(SETTINGS_MODE_PREVIEW))
        .mb(px(space::SM))
        .rounded(px(4.0))
        .border(px(1.0))
        .border_color(style::line_border())
        .overflow_hidden()
        .child(pane(value == AppearancePreference::Dark))
        .children((value == AppearancePreference::System).then(|| pane(true)))
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        collections::HashMap,
        path::Path,
        sync::mpsc,
        time::{Duration, Instant},
    };

    use morino_api::{BackendId, snapshots::RegistrySnapshot};
    use morino_client_store::{ClientPreferenceStore, ClientPreferences};
    use morino_domain::settings::{
        appearance::ThemePreset,
        fonts::FontPreferences,
        locale::SupportedLocale,
        material::{MaterialIntensity, MaterialPreferences},
        syntax::SyntaxThemePreferences,
    };
    use nsh_base::button;
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root,
    };

    use super::{
        super::{SettingsFeedback, syntax::SyntaxRequest},
        *,
    };
    use crate::style::dimension::SETTINGS_SEARCH_INSET;

    mod continuous {
        use super::*;
        use crate::view::{
            navigation::document::Section,
            updates::{ReleasePhase, UpdateStatus, UpdateView},
        };

        #[derive(Clone, PartialEq, Props)]
        struct DocumentProps {
            start_at_language: bool,
        }

        #[component]
        fn DocumentFixture(props: DocumentProps) -> impl IntoElement {
            let panel = SettingsPanel::new(Err("offline fixture".into()));
            panel.is_open().set(true);
            panel.set_font_catalog(Ok(vec!["Fixture Mono".into()]));
            panel.set_syntax_preview(Rc::new(|_| view().h(px(200.0)).into_element()));
            if props.start_at_language {
                panel.document.jump(Section::Language);
            }
            PANEL.with(|slot| *slot.borrow_mut() = Some(panel.clone()));
            view()
                .w_full()
                .h_full()
                .child(
                    view()
                        .flex_row()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(
                            view()
                                .w(px(195.0))
                                .flex_none()
                                .min_h(px(0.0))
                                .style_when(|| window().width.0 <= 560.0, |style| style.hidden())
                                .child(panel.sidebar()),
                        )
                        .child(panel.page()),
                )
                .child(
                    button()
                        .accessibility_label(Some("Fixture step".into()))
                        .on_press(|| {
                            STEP.with(|slot| {
                                if let Some(step) = slot.borrow_mut().take() {
                                    step();
                                }
                            })
                        }),
                )
        }

        struct DocumentUi {
            ui: Ui,
            scrolls: HashMap<NodeId, (nsh_core::Point<Points>, u32)>,
        }
        impl DocumentUi {
            fn new() -> Self {
                Self::with_initial_language(false)
            }
            fn with_initial_language(start_at_language: bool) -> Self {
                let mut core =
                    Core::new(ApproxTextEngine, nsh_core::Size::new(px(1180.0), px(780.0)));
                core.set_environment(nsh_core::element::Environment {
                    window: nsh_core::Size::new(px(1180.0), px(780.0)),
                    os: nsh_core::element::Os::MacOs,
                    idiom: nsh_core::element::Idiom::Desktop,
                    ..Default::default()
                });
                // Measure the entire retained document, not just the renderer's
                // viewport/overscan mount projection. Native culling is not unmounting.
                core.set_content_culling(false);
                core.set_components(nsh_base::registry());
                core.mount_root(&Root::new::<DocumentFixture>(move || DocumentProps {
                    start_at_language,
                }));
                let mut out = Self {
                    ui: Ui {
                        core,
                        labels: HashMap::new(),
                        texts: HashMap::new(),
                        inputs: HashMap::new(),
                        styles: HashMap::new(),
                        props: HashMap::new(),
                        parents: HashMap::new(),
                        scroll_commands: vec![],
                    },
                    scrolls: HashMap::new(),
                };
                out.settle();
                out
            }
            fn settle(&mut self) {
                for _ in 0..16 {
                    self.ui.settle_slider();
                    for (id, requested, relative) in std::mem::take(&mut self.ui.scroll_commands) {
                        let before = self
                            .scrolls
                            .get(&id)
                            .map_or_else(Default::default, |state| state.0);
                        self.scroll(
                            id,
                            if relative {
                                nsh_core::Point::new(before.x + requested.x, before.y + requested.y)
                            } else {
                                requested
                            },
                        );
                    }
                }
            }
            fn scroll(&mut self, id: NodeId, requested: nsh_core::Point<Points>) {
                let Some((_, content, viewport, _)) = self.ui.core.scroll_listener(id) else {
                    return;
                };
                let offset = nsh_core::Point::new(
                    px(requested
                        .x
                        .0
                        .clamp(0.0, (content.width.0 - viewport.width.0).max(0.0))),
                    px(requested
                        .y
                        .0
                        .clamp(0.0, (content.height.0 - viewport.height.0).max(0.0))),
                );
                let applied = self.scrolls.get(&id).map_or(1, |state| state.1 + 1);
                self.scrolls.insert(id, (offset, applied));
                self.ui.core.set_scroll_offset(id, offset, applied);
                self.ui
                    .core
                    .component_event(id, EventKind::Scroll, &EventPayload::Scroll(offset));
            }
            fn marker(&self, marker: &str) -> NodeId {
                self.ui
                    .props
                    .iter()
                    .find_map(|(id, props)| {
                        (props.test_id.as_deref() == Some(marker)).then_some(*id)
                    })
                    .unwrap_or_else(|| panic!("missing {marker}"))
            }
            fn viewport(&self) -> NodeId {
                self.marker("settings-document")
            }
            fn press(&mut self, label: &str) {
                self.ui.press(label);
                self.settle();
            }
            fn active(&mut self) -> Section {
                self.ui.engine(|panel| panel.document.active.get())
            }
            fn manual_scroll(&mut self, y: f32) {
                self.ui.engine(|panel| panel.document.drag_started());
                self.scroll(self.viewport(), nsh_core::Point::new(px(0.0), px(y)));
                self.settle();
            }
        }

        #[test]
        fn settings_content_is_centered_and_capped_only_on_wide_windows() {
            let mut ui = DocumentUi::new();
            for (width, expected_content_width) in [(1600.0, 720.0), (320.0, 288.0)] {
                ui.ui
                    .core
                    .set_viewport(nsh_core::Size::new(px(width), px(780.0)));
                ui.settle();
                let viewport = ui.ui.core.measure(ui.viewport()).unwrap();
                let section = ui.ui.core.measure(ui.marker(Section::Theme.id())).unwrap();
                assert!(
                    (section.frame.size.width.0 - expected_content_width).abs() <= 1.0,
                    "window={width}, section={section:?}"
                );
                let viewport_center = viewport.page.x.0 + viewport.frame.size.width.0 / 2.0;
                let section_center = section.page.x.0 + section.frame.size.width.0 / 2.0;
                assert!(
                    (section_center - viewport_center).abs() <= 1.0,
                    "window={width}, viewport={viewport:?}, section={section:?}"
                );
            }
        }

        #[test]
        fn settings_content_width_never_grows_as_viewport_shrinks() {
            let mut ui = DocumentUi::new();
            let widths = [
                1600.0, 1300.0, 1251.0, 1250.0, 1249.0, 1000.0, 900.0, 760.0, 600.0, 561.0, 560.0,
                480.0, 320.0,
            ];
            let mut prev: Option<(f32, f32)> = None;
            for width in widths {
                ui.ui
                    .core
                    .set_viewport(nsh_core::Size::new(px(width), px(780.0)));
                ui.settle();
                let viewport_width = ui
                    .ui
                    .core
                    .measure(ui.viewport())
                    .unwrap()
                    .frame
                    .size
                    .width
                    .0;
                let section_width = ui
                    .ui
                    .core
                    .measure(ui.marker(Section::Theme.id()))
                    .unwrap()
                    .frame
                    .size
                    .width
                    .0;
                if let Some((prev_viewport, prev_section)) = prev
                    && viewport_width <= prev_viewport + 0.5
                {
                    assert!(
                        section_width <= prev_section + 0.5,
                        "settings content width grew while shrinking viewport: {prev_viewport}->{viewport_width} (window={width}, {prev_section}->{section_width})"
                    );
                }
                prev = Some((viewport_width, section_width));
            }
        }

        #[test]
        fn all_categories_participate_in_one_continuous_document_before_navigation() {
            let mut ui = DocumentUi::new();
            for page in [
                Page::Appearance,
                Page::Fonts,
                Page::Syntax,
                Page::Shortcuts,
                Page::Language,
                Page::About,
            ] {
                let first = Section::first(page);
                let label = ui.ui.engine(move |panel| panel.copy.text(page.caption()));
                ui.press(&label);
                assert!(
                    ui.ui
                        .core
                        .measure(ui.marker(first.id()))
                        .unwrap()
                        .frame
                        .size
                        .height
                        .0
                        > 0.0,
                    "{first:?} must be visible when {page:?} is active"
                );
                for section in Section::ALL.into_iter().filter(|s| s.page() != page) {
                    assert_eq!(
                        ui.ui
                            .core
                            .measure(ui.marker(section.id()))
                            .unwrap()
                            .frame
                            .size
                            .height
                            .0,
                        0.0,
                        "{section:?} must be hidden when {page:?} is active"
                    );
                }
            }
        }

        #[test]
        fn indented_sidebar_entries_keep_the_same_trailing_inset_as_their_category() {
            let mut ui = DocumentUi::new();
            let bounds = |ui: &DocumentUi, label| ui.ui.core.measure(ui.ui.target(label)).unwrap();
            let first = bounds(&ui, "Appearance");
            let right = |b: nsh_core::Measurement| b.page.x.0 + b.frame.size.width.0;
            for label in [
                "Fonts",
                "Code highlighting",
                "Keyboard shortcuts",
                "Language",
                "About & Updates",
            ] {
                let row = bounds(&ui, label);
                assert!((row.page.x.0 - first.page.x.0).abs() <= 1.0, "{label}");
                assert!((right(row) - right(first)).abs() <= 1.0, "{label}");
            }
            let _ = ui.marker("settings-nav-indicator");
            let dot = ui.marker("settings-nav-update-dot");
            assert_eq!(ui.ui.core.measure(dot).unwrap().frame.size.width.0, 0.0);
            ui.ui.engine(|panel| {
                panel.set_updates(UpdateView {
                    status: UpdateStatus::Release {
                        version: "2.0.0".into(),
                        phase: ReleasePhase::Available,
                    },
                    ..Default::default()
                });
            });
            ui.settle();
            assert!(ui.ui.core.measure(dot).unwrap().frame.size.width.0 > 0.0);
        }

        #[test]
        fn directory_clicks_scroll_and_manual_scroll_updates_the_selected_anchor() {
            let mut ui = DocumentUi::new();
            let viewport = ui.viewport();
            let ids = Section::ALL.map(|section| ui.marker(section.id()));
            for page in [
                Page::Appearance,
                Page::Fonts,
                Page::Syntax,
                Page::Shortcuts,
                Page::Language,
                Page::About,
            ] {
                let section = Section::first(page);
                let label = ui.ui.engine(move |panel| panel.copy.text(page.caption()));
                ui.press(&label);
                assert_eq!(ui.active(), section);
                assert!(
                    ui.ui.props[&ui.ui.target(&label)]
                        .accessibility
                        .state
                        .selected
                );
                assert_eq!(ui.scrolls.get(&viewport).map_or(0.0, |(p, _)| p.y.0), 0.0);
                assert_eq!(Section::ALL.map(|section| ui.marker(section.id())), ids);
            }
            // Separated pages keep the active category pinned during scrolling.
            ui.manual_scroll(120.0);
            assert_eq!(ui.active(), Section::Updates);
            assert_eq!(
                ui.ui.engine(|panel| panel.title().get()),
                Page::About.caption()
            );
            ui.press("Appearance");
            assert_eq!(ui.active(), Section::Theme);
            assert_eq!(ui.scrolls.get(&viewport).map_or(0.0, |(p, _)| p.y.0), 0.0);
            assert!(
                !ui.ui
                    .engine(|panel| panel.feedback.get().appearance.unsaved)
            );
        }

        #[test]
        fn search_and_resize_retain_anchors_drafts_and_preview_lifetime() {
            let mut ui = DocumentUi::new();
            let anchors = Section::ALL.map(|section| ui.marker(section.id()));
            ui.ui
                .engine(|panel| panel.document.jump(Section::UnifiedFont));
            ui.settle();
            let input = ui.ui.target("Unified font — font size");
            ui.ui.core.component_event(
                input,
                EventKind::ChangeText,
                &EventPayload::Text {
                    text: "18".into(),
                    count: 1,
                },
            );
            ui.settle();
            let search = ui.ui.target("Find a settings category");
            ui.ui.core.component_event(
                search,
                EventKind::ChangeText,
                &EventPayload::Text {
                    text: "highlight".into(),
                    count: 1,
                },
            );
            ui.settle();
            assert_eq!(
                ui.active(),
                Section::UnifiedFont,
                "filter does not select or scroll"
            );
            for width in [560.0, 320.0, 1180.0] {
                ui.ui
                    .core
                    .set_viewport(nsh_core::Size::new(px(width), px(780.0)));
                ui.settle();
                assert_eq!(Section::ALL.map(|section| ui.marker(section.id())), anchors);
                assert_eq!(ui.ui.target("Unified font — font size"), input);
                assert_eq!(ui.ui.inputs[&input], "18");
            }
            assert!(ui.ui.engine(|panel| panel.syntax_preview_active().get()));
            ui.ui.engine(|panel| panel.document.jump(Section::Language));
            ui.settle();
            assert!(ui.ui.engine(|panel| panel.syntax_preview_active().get()));
            assert!(!ui.ui.engine(|panel| panel.feedback.get().fonts.unsaved));
            ui.ui.engine(|panel| panel.is_open().set(false));
            assert!(!ui.ui.engine(|panel| panel.syntax_preview_active().get()));
            ui.ui.engine(|panel| panel.is_open().set(true));
            ui.settle();
            assert_eq!(ui.ui.target("Unified font — font size"), input);
            assert_eq!(ui.ui.inputs[&input], "18");
        }

        #[test]
        fn deferred_and_repeated_jumps_work_without_making_scrollspy_a_directory_activation() {
            let mut ui = DocumentUi::with_initial_language(true);
            assert_eq!(ui.active(), Section::Language);
            let viewport = ui.viewport();
            assert_eq!(ui.scrolls.get(&viewport).map_or(0.0, |(p, _)| p.y.0), 0.0);
            assert_eq!(ui.ui.engine(|panel| panel.navigation_requests().get()), 1);
            ui.press("Language");
            assert_eq!(
                ui.ui.engine(|panel| panel.navigation_requests().get()),
                2,
                "repeated selection also closes the shell drawer"
            );
            ui.ui.engine(|panel| panel.composing.set(true));
            ui.press("Appearance");
            assert_eq!(
                ui.ui.engine(|panel| panel.navigation_requests().get()),
                2,
                "marked text blocks directory activation"
            );
            assert_eq!(ui.active(), Section::Language);
            ui.ui.engine(|panel| panel.composing.set(false));
            ui.manual_scroll(0.0);
            assert_eq!(ui.active(), Section::Language);
            assert_eq!(
                ui.ui.engine(|panel| panel.navigation_requests().get()),
                2,
                "scrolling must not close the drawer or switch pages"
            );
        }

        #[test]
        fn a_coalesced_notch_wheel_report_cannot_leave_navigation_waiting_for_a_scroll_ack() {
            let mut ui = DocumentUi::new();
            ui.ui.engine(|panel| panel.document.jump(Section::Language));
            ui.ui.scroll_commands.clear();
            ui.scroll(ui.viewport(), nsh_core::Point::new(px(0.0), px(0.0)));
            ui.settle();
            assert_eq!(ui.active(), Section::Language);
            ui.ui
                .core
                .set_viewport(nsh_core::Size::new(px(1024.0), px(780.0)));
            ui.settle();
            assert_eq!(ui.active(), Section::Language);
        }

        #[test]
        fn layout_reflow_waits_for_the_outstanding_jump_before_retargeting() {
            let mut ui = DocumentUi::new();
            ui.ui.engine(move |panel| {
                panel.document.jump(Section::UnifiedFont);
                panel.document.scrolled(&nsh_core::element::ScrollEvent {
                    offset: nsh_core::Point::new(px(0.0), px(120.0)),
                    ..Default::default()
                });
            });
            assert_eq!(ui.active(), Section::UnifiedFont);
        }

        #[test]
        fn rapid_directory_clicks_finish_at_the_latest_destination() {
            let mut ui = DocumentUi::new();
            ui.ui.engine(|panel| {
                panel.document.jump(Section::UnifiedFont);
                panel.document.jump(Section::SyntaxDark);
            });
            ui.settle();
            assert_eq!(ui.active(), Section::SyntaxDark);
            assert_eq!(ui.scrolls[&ui.viewport()].0.y.0, 0.0);
        }

        #[test]
        fn wheel_after_rapid_clicks_cancels_the_latest_pending_destination_too() {
            let mut ui = DocumentUi::new();
            ui.ui.engine(|panel| {
                panel.document.jump(Section::UnifiedFont);
                panel.document.jump(Section::SyntaxDark);
                panel
                    .document
                    .scrolled(&nsh_core::element::ScrollEvent::default());
            });
            ui.ui.scroll_commands.clear();
            ui.ui.engine(|panel| {
                panel.document.content_layout(&nsh_core::Bounds::new(
                    nsh_core::Point::new(px(0.0), px(0.0)),
                    nsh_core::Size::new(px(985.0), px(2400.0)),
                ))
            });
            assert_eq!(ui.active(), Section::SyntaxDark);
            assert!(ui.ui.scroll_commands.is_empty());
        }

        #[test]
        fn collapsing_active_group_hides_indicator_completely() {
            let mut ui = DocumentUi::new();
            let indicator = ui.marker("settings-nav-indicator");
            assert!(
                ui.ui.core.measure(indicator).unwrap().frame.size.height.0 > 0.0,
                "active indicator visible while Interface group is expanded"
            );
            ui.press("Interface");
            assert_eq!(
                ui.ui.core.measure(indicator).unwrap().frame.size.height.0,
                0.0,
                "active indicator must disappear completely when its group is collapsed"
            );
            ui.press("Interface");
            assert!(
                ui.ui.core.measure(indicator).unwrap().frame.size.height.0 > 0.0,
                "active indicator returns when Interface group is expanded again"
            );
        }

        #[test]
        fn import_picker_pins_all_retained_selectors_and_custom_font_inputs() {
            let mut ui = DocumentUi::new();
            let font = ui
                .ui
                .labels
                .values()
                .find(|label| label.starts_with("Unified font:"))
                .unwrap()
                .clone();
            let input = ui.ui.target("Unified font — font size");
            ui.ui.engine(|panel| panel.syntax_picker_open.set(true));
            ui.settle();
            for label in [
                &*font,
                "Light highlight theme",
                "Dark highlight theme",
                "Interface language",
                "Unified font — font size",
            ] {
                assert!(
                    ui.ui.props[&ui.ui.target(label)]
                        .accessibility
                        .state
                        .disabled,
                    "import must pin {label}"
                );
            }
            ui.ui.engine(|panel| panel.syntax_picker_open.set(false));
            ui.settle();
            assert_eq!(ui.ui.target("Unified font — font size"), input);
            assert!(!ui.ui.props[&input].accessibility.state.disabled);
        }

        #[test]
        fn category_reset_is_explicit_and_independent_of_the_active_anchor() {
            let mut ui = DocumentUi::new();
            let reset_btn = ui.ui.target("Reset · Appearance");
            assert_eq!(
                ui.ui.core.measure(reset_btn).unwrap().frame.size.height.0,
                0.0,
                "reset stays hidden while Appearance matches defaults"
            );
            ui.ui.engine(|panel| {
                panel.choose(AppearancePreference::Dark);
                panel.choose_font(FontTarget::Unified, Some("Keep Font".into()));
            });
            ui.settle();
            assert!(
                ui.ui.core.measure(reset_btn).unwrap().frame.size.height.0 > 0.0,
                "reset appears once Appearance differs from defaults"
            );
            ui.press("Reset · Appearance");
            assert_eq!(
                ui.ui
                    .engine(|panel| panel.feedback.get().preferences.appearance),
                AppearancePreference::default()
            );
            assert_eq!(
                ui.ui.engine(|panel| panel
                    .feedback
                    .get()
                    .preferences
                    .fonts
                    .get(FontTarget::Unified)
                    .map(str::to_owned)),
                Some("Keep Font".into())
            );
            assert_eq!(
                ui.active(),
                Section::Theme,
                "reset scope keeps the active page unchanged"
            );
        }
    }

    mod geometry {
        //! Style-only containment checks for Settings rows at real window breakpoints.
        use morino_domain::settings::locale::SupportedLocale;
        use morino_i18n::{I18n, message::UiValue};

        use super::*;
        use crate::{
            style::dimension::SETTINGS_SWATCH,
            view::updates::{ReleasePhase, UpdateAction, UpdateStatus, UpdateView},
        };

        thread_local! {
            static CATEGORY: RefCell<Page> = const { RefCell::new(Page::Appearance) };
            static LOCALE: RefCell<SupportedLocale> = const { RefCell::new(SupportedLocale::EnUs) };
            static UPDATES: RefCell<UpdateView> = RefCell::new(UpdateView::default());
        }

        #[component]
        fn GeometryFixture() -> impl IntoElement {
            let panel = SettingsPanel::new(Err("geometry fixture".into()))
                .with_app_version("2.3.4-nightly.202612041920+0200169523b6");
            let copy = RefCell::new(I18n::new(LOCALE.with(|slot| *slot.borrow())));
            panel.set_copy(Rc::new(move |id, args| {
                let args = args
                    .iter()
                    .map(|(key, value)| (*key, UiValue::Text(value.clone())))
                    .collect::<Vec<_>>();
                copy.borrow_mut().tr_ref(id, &args)
            }));
            let content = match CATEGORY.with(|slot| *slot.borrow()) {
                Page::Appearance => view().flex_col().child(panel.appearance()),
                Page::Fonts => view().child(super::super::super::fonts::category(panel)),
                Page::Language => view().child(super::super::super::locale::category(panel)),
                Page::Notifications => {
                    view().child(super::super::super::notifications::category(panel))
                }
                Page::Shortcuts => view().child(super::super::super::shortcuts::category(panel)),
                Page::About => {
                    panel.set_updates(UPDATES.with(|slot| slot.borrow().clone()));
                    view().child(super::super::super::updates::category(panel))
                }
                Page::Syntax => unreachable!("syntax has its own catalog geometry suite"),
            };
            view().flex_col().w_full().child(content)
        }

        #[test]
        fn accent_choices_keep_usable_width_and_contain_their_circular_swatches() {
            CATEGORY.with(|slot| *slot.borrow_mut() = Page::Appearance);
            LOCALE.with(|slot| *slot.borrow_mut() = SupportedLocale::EnUs);
            for width in [284.0, 616.0, 1040.0] {
                let mut core = Core::new(
                    ApproxTextEngine,
                    nsh_core::Size::new(Points(width), Points(1400.0)),
                );
                core.set_components(nsh_base::registry());
                core.mount_root(&Root::new::<GeometryFixture>(|| ()));
                let mut cards = Vec::new();
                let mut parents = HashMap::new();
                let mut styles = HashMap::new();
                for item in core.commit().unwrap().items {
                    match item {
                        MountItem::ViewStyle { id, style } => {
                            styles.insert(id, *style);
                        }
                        MountItem::ViewProps { id, props }
                            if props.accessibility.label.as_ref().is_some_and(|label| {
                                [
                                    "Original", "Blue", "Indigo", "Violet", "Rose", "Amber",
                                    "Green",
                                ]
                                .contains(&label.as_ref())
                            }) =>
                        {
                            cards.push(id)
                        }
                        MountItem::Insert { parent, child, .. } => {
                            parents.insert(child, parent);
                        }
                        _ => {}
                    }
                }
                assert_eq!(cards.len(), ThemePreset::ALL.len());
                for card in cards {
                    assert!(
                        !styles[&card].borders.is_visible(),
                        "accent targets must not regain rectangular card borders"
                    );
                    let bounds = core.measure(card).unwrap();
                    assert!(
                        bounds.frame.size.width.0
                            >= crate::style::dimension::SETTINGS_SWATCH_OPTION - 0.1,
                        "accent card collapsed at {width}: {bounds:?}"
                    );
                    assert!(
                        bounds.frame.size.height.0 <= 100.0,
                        "accent card became a rail: {bounds:?}"
                    );
                    let disc = parents
                        .keys()
                        .find_map(|id| {
                            let mut ancestor = *id;
                            while let Some(parent) = parents.get(&ancestor) {
                                if *parent == card {
                                    let node = core.measure(*id)?;
                                    return ((node.frame.size.width.0 - SETTINGS_SWATCH).abs()
                                        < 0.1
                                        && (node.frame.size.height.0 - SETTINGS_SWATCH).abs()
                                            < 0.1)
                                        .then_some(node);
                                }
                                ancestor = *parent;
                            }
                            None
                        })
                        .expect("each accent retains its circular swatch");
                    assert!(
                        disc.page.x.0 >= bounds.page.x.0
                            && disc.page.x.0 + disc.frame.size.width.0
                                <= bounds.page.x.0 + bounds.frame.size.width.0
                    );
                }
            }
        }

        #[test]
        fn updates_keep_both_actions_on_the_right_across_source_and_download_states() {
            use morino_i18n::message::MessageId;

            use super::super::super::updates::UpdateProgress;

            CATEGORY.with(|slot| *slot.borrow_mut() = Page::About);
            let mut hero_height: Option<f32> = None;
            for (model, expected_label, expected_disabled, expected_fill_ratio) in [
                (UpdateView::default(), "Check for Updates", true, None),
                (
                    UpdateView {
                        status: UpdateStatus::Current,
                        check: Some(Rc::new(|| {})),
                        nightly_channel: Some(true),
                        set_nightly_channel: Some(Rc::new(|_| {})),
                        ..Default::default()
                    },
                    "Check for Updates",
                    false,
                    None,
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Checking,
                        check: Some(Rc::new(|| {})),
                        ..Default::default()
                    },
                    "Checking for updates…",
                    true,
                    Some(0.36_f32),
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Release {
                            version: "2.0.0".into(),
                            phase: ReleasePhase::Available,
                        },
                        check: Some(Rc::new(|| {})),
                        primary: Some(UpdateAction {
                            label: MessageId::SettingsUpdatesInstallRestart.into(),
                            run: Rc::new(|| {}),
                        }),
                        ..Default::default()
                    },
                    "Update and Restart",
                    false,
                    None,
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Release {
                            version: "2.0.0".into(),
                            phase: ReleasePhase::Downloading,
                        },
                        progress: None,
                        check: Some(Rc::new(|| {})),
                        nightly_channel: Some(true),
                        set_nightly_channel: Some(Rc::new(|_| {})),
                        primary: Some(UpdateAction {
                            label: MessageId::SettingsUpdatesCancelDownload.into(),
                            run: Rc::new(|| {}),
                        }),
                        ..Default::default()
                    },
                    "Cancel",
                    false,
                    Some(0.36_f32),
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Release {
                            version: "2.0.0".into(),
                            phase: ReleasePhase::Downloading,
                        },
                        progress: Some(UpdateProgress {
                            downloaded_bytes: 14_300_000,
                            total_bytes: Some(28_600_000),
                        }),
                        check: Some(Rc::new(|| {})),
                        nightly_channel: Some(true),
                        set_nightly_channel: Some(Rc::new(|_| {})),
                        primary: Some(UpdateAction {
                            label: MessageId::SettingsUpdatesCancelDownload.into(),
                            run: Rc::new(|| {}),
                        }),
                        ..Default::default()
                    },
                    "Cancel",
                    false,
                    Some(0.5_f32),
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Release {
                            version: "2.0.0".into(),
                            phase: ReleasePhase::Ready,
                        },
                        check: Some(Rc::new(|| {})),
                        primary: Some(UpdateAction {
                            label: MessageId::SettingsUpdatesInstallRestart.into(),
                            run: Rc::new(|| {}),
                        }),
                        ..Default::default()
                    },
                    "Update and Restart",
                    false,
                    None,
                ),
                (
                    UpdateView {
                        status: UpdateStatus::Failed,
                        check: Some(Rc::new(|| {})),
                        ..Default::default()
                    },
                    "Retry",
                    false,
                    None,
                ),
            ] {
                let has_channel = model.nightly_channel.is_some();
                UPDATES.with(|slot| *slot.borrow_mut() = model);
                let mut core = Core::new(
                    ApproxTextEngine,
                    nsh_core::Size::new(Points(740.0), Points(400.0)),
                );
                core.set_environment(nsh_core::element::Environment {
                    reduce_motion: true,
                    window: nsh_core::Size::new(Points(1024.0), Points(400.0)),
                    ..Default::default()
                });
                core.set_components(nsh_base::registry());
                core.mount_root(&Root::new::<GeometryFixture>(|| ()));
                let mut buttons = HashMap::new();
                let mut markers = HashMap::new();
                let mut version = None;
                for item in core.commit().unwrap().items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(test_id) = props.test_id {
                                markers.insert(test_id.to_string(), id);
                            }
                            if let Some(name) = props.accessibility.label {
                                buttons.insert(
                                    name.to_string(),
                                    (id, props.accessibility.state.disabled),
                                );
                            }
                        }
                        MountItem::Text { id, text, .. }
                            if text.text == "2.3.4-nightly.202612041920+0200169523b6" =>
                        {
                            version = Some(id);
                        }
                        _ => {}
                    }
                }
                let (action_id, is_disabled) = buttons[expected_label];
                assert_eq!(is_disabled, expected_disabled, "{expected_label}");
                assert_eq!(action_id, markers["settings-update-action"]);
                let action = core.measure(action_id).unwrap();
                let hero = core.measure(markers["settings-about-hero"]).unwrap();
                let version = core
                    .measure(version.expect("About shows the installed version"))
                    .unwrap();
                assert!(action.page.x.0 >= 370.0, "{action:?}");
                assert!(version.page.x.0 + version.frame.size.width.0 <= action.page.x.0);
                if let Some(expected_height) = hero_height {
                    assert!(
                        (hero.frame.size.height.0 - expected_height).abs() <= 0.5,
                        "hero height jumped for {expected_label}: {hero:?} vs {expected_height}"
                    );
                } else {
                    hero_height = Some(hero.frame.size.height.0);
                }
                let track = core
                    .measure(markers["settings-update-edge-progress"])
                    .unwrap();
                assert!(
                    (track.frame.size.width.0 - hero.frame.size.width.0).abs() <= 0.5,
                    "progress bar should match hero content width: track={track:?} hero={hero:?}"
                );
                if let Some(expected_ratio) = expected_fill_ratio {
                    let fill = core
                        .measure(markers["settings-update-edge-progress-fill"])
                        .unwrap();
                    let ratio = fill.frame.size.width.0 / track.frame.size.width.0;
                    assert!(
                        (ratio - expected_ratio).abs() <= 0.02,
                        "unexpected fill ratio for {expected_label}: {ratio} vs {expected_ratio}"
                    );
                }
                if let Some(meta_id) = markers.get("settings-update-progress-meta") {
                    let meta = core.measure(*meta_id).unwrap();
                    assert!(
                        meta.page.x.0 + meta.frame.size.width.0 <= action.page.x.0,
                        "progress meta collided with action button: meta={meta:?} action={action:?}"
                    );
                }
                if has_channel {
                    let channel_row = core
                        .measure(markers["settings-update-channel-row"])
                        .unwrap();
                    let progress_bottom = track.page.y.0 + track.frame.size.height.0;
                    assert!(
                        progress_bottom <= channel_row.page.y.0 - 4.0,
                        "progress bar overlaps channel divider: track={track:?} channel_row={channel_row:?}"
                    );
                    let channel = core.measure(markers["settings-update-channel"]).unwrap();
                    assert!(channel.page.y.0 >= hero.page.y.0 + hero.frame.size.height.0);
                }
            }
            // Verify determinate download readout also fits at the narrowest 320pt window.
            UPDATES.with(|slot| {
                *slot.borrow_mut() = UpdateView {
                    status: UpdateStatus::Release {
                        version: "2.3.4-nightly.202612211457".into(),
                        phase: ReleasePhase::Downloading,
                    },
                    progress: Some(UpdateProgress {
                        downloaded_bytes: 14_300_000,
                        total_bytes: Some(28_600_000),
                    }),
                    check: Some(Rc::new(|| {})),
                    nightly_channel: Some(true),
                    set_nightly_channel: Some(Rc::new(|_| {})),
                    primary: Some(UpdateAction {
                        label: MessageId::SettingsUpdatesCancelDownload.into(),
                        run: Rc::new(|| {}),
                    }),
                    ..Default::default()
                };
            });
            let mut narrow = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(284.0), Points(400.0)),
            );
            narrow.set_environment(nsh_core::element::Environment {
                reduce_motion: true,
                window: nsh_core::Size::new(Points(320.0), Points(400.0)),
                ..Default::default()
            });
            narrow.set_components(nsh_base::registry());
            narrow.mount_root(&Root::new::<GeometryFixture>(|| ()));
            let mut narrow_markers = HashMap::new();
            for item in narrow.commit().unwrap().items {
                if let MountItem::ViewProps { id, props } = item
                    && let Some(test_id) = props.test_id
                {
                    narrow_markers.insert(test_id.to_string(), id);
                }
            }
            let hero = narrow
                .measure(narrow_markers["settings-about-hero"])
                .unwrap();
            let meta = narrow
                .measure(narrow_markers["settings-update-progress-meta"])
                .unwrap();
            assert!(
                meta.page.x.0 >= hero.page.x.0 - 0.1
                    && meta.page.x.0 + meta.frame.size.width.0
                        <= hero.page.x.0 + hero.frame.size.width.0 + 0.1,
                "narrow progress meta escapes hero: meta={meta:?} hero={hero:?}"
            );
        }

        #[test]
        fn settings_fields_and_captions_fit_at_window_breakpoints_and_large_type() {
            for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
                LOCALE.with(|slot| *slot.borrow_mut() = locale);
                for font_scale in [1.0, 2.0] {
                    for page in [Page::Appearance, Page::Fonts, Page::Language, Page::About] {
                        CATEGORY.with(|slot| *slot.borrow_mut() = page);
                        for (window_width, content_width) in [
                            (320.0, 284.0),
                            (560.0, 524.0),
                            (900.0, 616.0),
                            (901.0, 617.0),
                            (1024.0, 740.0),
                            (1440.0, 1120.0),
                        ] {
                            let mut core = Core::new(
                                ApproxTextEngine,
                                nsh_core::Size::new(Points(content_width), Points(3000.0)),
                            );
                            core.set_environment(nsh_core::element::Environment {
                                font_scale,
                                window: nsh_core::Size::new(Points(window_width), Points(3000.0)),
                                ..Default::default()
                            });
                            core.set_components(nsh_base::registry());
                            core.mount_root(&Root::new::<GeometryFixture>(|| ()));
                            let mut texts = HashMap::new();
                            let mut labels = HashMap::new();
                            let mut parents = HashMap::new();
                            for item in core.commit().unwrap().items {
                                match item {
                                    MountItem::Text { id, text, .. } => {
                                        texts.insert(id, text.text.clone());
                                    }
                                    MountItem::ViewProps { id, props } => {
                                        if let Some(label) = props.accessibility.label {
                                            labels.insert(id, label.to_string());
                                        }
                                    }
                                    MountItem::Insert { parent, child, .. } => {
                                        parents.insert(child, parent);
                                    }
                                    _ => {}
                                }
                            }
                            assert!(!texts.is_empty());
                            assert!(!labels.is_empty());
                            if page == Page::Fonts {
                                let pickers = labels
                                    .iter()
                                    .filter(|(_, caption)| caption.contains(": "))
                                    .map(|(id, _)| *id)
                                    .collect::<Vec<_>>();
                                assert_eq!(
                                    pickers.len(),
                                    4,
                                    "each font row retains one labelled picker"
                                );
                                for picker in pickers {
                                    let field = core.measure(picker).unwrap();
                                    assert!(
                                        field.frame.size.height.0
                                            >= crate::style::typography::SETTINGS_ROW.line_height
                                                + crate::style::dimension::SETTINGS_FONT_SELECT_INSET_Y * 2.0,
                                        "{locale:?} window={window_width} scale={font_scale}: picker {field:?}"
                                    );
                                }
                            }
                            for (id, caption) in texts.iter().chain(labels.iter()) {
                                let Some(node) = core.measure(*id) else {
                                    continue;
                                };
                                if node.frame.size.height.0 <= 0.0 {
                                    continue;
                                }
                                assert!(
                                    node.page.x.0 >= -0.1
                                        && node.page.x.0 + node.frame.size.width.0
                                            <= content_width + 0.1,
                                    "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                             {caption:?} outside content: {node:?}"
                                );
                                if texts.contains_key(id)
                                    && let Some(parent) =
                                        parents.get(id).and_then(|id| core.measure(*id))
                                {
                                    assert!(
                                        node.frame.origin.x.0 >= -0.1
                                            && node.frame.origin.x.0 + node.frame.size.width.0
                                                <= parent.frame.size.width.0 + 0.1,
                                        "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                                 caption {caption:?} escapes parent: {node:?} in {parent:?}"
                                    );
                                    assert!(
                                        node.frame.origin.y.0 >= -0.1
                                            && node.frame.origin.y.0 + node.frame.size.height.0
                                                <= parent.frame.size.height.0 + 0.1,
                                        "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                                 caption {caption:?} escapes parent vertically: {node:?} in {parent:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    thread_local! {
        static TOASTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static SAVED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
        static WORKER: RefCell<Option<Result<Preferences, String>>> = const { RefCell::new(None) };
        static PANEL: RefCell<Option<SettingsPanel>> = const { RefCell::new(None) };
        static STEP: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static SIBLING: RefCell<(usize, usize)> = const { RefCell::new((0, 0)) };
        static SPLIT: RefCell<bool> = const { RefCell::new(false) };
        static CARD_WIDTH: RefCell<f32> = const { RefCell::new(360.0) };
    }

    #[component]
    fn CardGeometry() -> impl IntoElement {
        let panel = SettingsPanel::new(Err("test".into()));
        view()
            .w(px(CARD_WIDTH.with(|w| *w.borrow())))
            .child(panel.option(
                AppearancePreference::Light,
                crate::i18n::SettingsMessage::AppearanceLight,
            ))
            .child(super::super::preset::category(panel))
    }

    #[test]
    fn appearance_card_children_fit_at_wide_and_narrow_widths() {
        for width in [360.0, 120.0] {
            CARD_WIDTH.with(|w| *w.borrow_mut() = width);
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(width), Points(600.0)),
            );
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<CardGeometry>(|| ()));
            let mut frames = HashMap::new();
            let mut parents = HashMap::new();
            let mut cards = HashMap::new();
            for item in core.commit().unwrap().items {
                match item {
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        parents.insert(child, parent);
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label
                            && [
                                "Light", "Original", "Blue", "Indigo", "Violet", "Rose", "Amber",
                                "Green",
                            ]
                            .contains(&label.as_ref())
                        {
                            cards.insert(id, label);
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(cards.len(), 8);
            for card in cards.keys() {
                let frame = frames[card];
                for (child, parent) in &parents {
                    if parent == card {
                        let child = frames[child];
                        assert!(
                            child.origin.x.0 + child.size.width.0 <= frame.size.width.0 + 0.1,
                            "width {width}: child {child:?} exceeds card {frame:?}"
                        );
                    }
                }
            }
        }
    }

    #[component]
    fn Sibling() -> impl IntoElement {
        SIBLING.with(|counts| counts.borrow_mut().0 += 1);
        cleanup(|| SIBLING.with(|counts| counts.borrow_mut().1 += 1));
        text("Retained workspace sentinel")
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        style::install_surface_mode(
            computed(|| style::SurfaceMode::Vibrancy),
            computed(MaterialIntensity::default),
        );
        TOASTS.with(|slot| slot.borrow_mut().clear());
        provide_context(SettingsFeedback(std::rc::Rc::new(|message, _level| {
            TOASTS.with(|slot| slot.borrow_mut().push(message));
        })));
        let panel = SettingsPanel::new(WORKER.with(|slot| slot.borrow_mut().take().unwrap()));
        PANEL.with(|slot| *slot.borrow_mut() = Some(panel.clone()));
        let destination = if SPLIT.with(|split| *split.borrow()) {
            let title = panel.title();
            view()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(panel.sidebar())
                .child(panel.page())
                .child(text(move || format!("{:?}", title.get())))
                .into_element()
        } else {
            view()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(panel.sidebar())
                .child(panel.page())
                .into_element()
        };
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(panel.trigger())
            .child(destination)
            .child(sibling())
            .child(
                button()
                    .accessibility_label(Some("Fixture step".into()))
                    .on_press(|| {
                        STEP.with(|slot| {
                            let step = slot.borrow_mut().take();
                            if let Some(step) = step {
                                step();
                            }
                        });
                    })
                    .child(text("Fixture step")),
            )
    }
    struct Ui {
        core: Core<ApproxTextEngine>,
        labels: HashMap<NodeId, String>,
        texts: HashMap<NodeId, String>,
        inputs: HashMap<NodeId, String>,
        styles: HashMap<NodeId, nsh_core::ViewStyle>,
        props: HashMap<NodeId, nsh_core::ViewProps>,
        parents: HashMap<NodeId, NodeId>,
        scroll_commands: Vec<(NodeId, nsh_core::Point<Points>, bool)>,
    }
    impl Ui {
        fn new(worker: Result<Preferences, String>) -> Self {
            Self::mount(worker, false)
        }
        fn split(worker: Result<Preferences, String>) -> Self {
            Self::mount(worker, true)
        }
        fn mount(worker: Result<Preferences, String>, split: bool) -> Self {
            SPLIT.with(|slot| *slot.borrow_mut() = split);
            WORKER.with(|slot| *slot.borrow_mut() = Some(worker));
            SAVED.with(|slot| slot.borrow_mut().clear());
            SIBLING.with(|counts| *counts.borrow_mut() = (0, 0));
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(1000.0), Points(800.0)),
            );
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut ui = Self {
                core,
                labels: HashMap::new(),
                texts: HashMap::new(),
                inputs: HashMap::new(),
                styles: HashMap::new(),
                props: HashMap::new(),
                parents: HashMap::new(),
                scroll_commands: Vec::new(),
            };
            ui.commit();
            ui
        }
        fn commit(&mut self) {
            if let Some(batch) = self.core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            self.props.insert(id, (*props).clone());
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(id, label.to_string());
                            }
                        }
                        MountItem::AccessibilityLabel {
                            id,
                            label: Some(label),
                        } => {
                            self.labels.insert(id, label.to_string());
                        }
                        MountItem::Text { id, text, .. } => {
                            self.texts.insert(id, text.text.clone());
                        }
                        MountItem::InputValue { id, text, .. } => {
                            self.inputs.insert(id, text);
                        }
                        MountItem::ViewStyle { id, style } => {
                            self.styles.insert(id, *style);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            self.parents.insert(child, parent);
                        }
                        MountItem::Command {
                            id,
                            command: nsh_core::Command::ScrollTo { x, y, .. },
                        } => {
                            self.scroll_commands
                                .push((id, nsh_core::Point::new(x, y), false));
                        }
                        MountItem::ScrollBy { id, dx, dy } => {
                            self.scroll_commands
                                .push((id, nsh_core::Point::new(dx, dy), true));
                        }
                        MountItem::Delete { id } => {
                            self.labels.remove(&id);
                            self.texts.remove(&id);
                            self.inputs.remove(&id);
                            self.styles.remove(&id);
                            self.props.remove(&id);
                            self.parents.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
        fn settle_slider(&mut self) {
            for _ in 0..8 {
                let mut events = Vec::new();
                self.core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            self.core.component_event(id, kind, &payload);
                        }
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            self.core.component_layout(host, id, &listener, frame);
                        }
                        _ => {}
                    }
                }
                self.core.run_component_tasks();
                self.commit();
            }
        }
        /// Observe the controlled value while the pointer is still down.
        fn drag_intensity(&mut self, percent: u8, before_release: impl FnOnce(&mut Self)) {
            use nsh_core::{PointerType, TouchEvent, TouchPhase, TouchPoint};
            self.settle_slider();
            let thumb = self.target("Frosted intensity");
            let indicator = self.parents[&thumb];
            let width = self.core.measure(indicator).unwrap().frame.size.width.0;
            assert!(width > 0.0);
            let from = self.engine(|panel| panel.material_preferences().get().intensity.percent());
            let frame = self.core.measure(thumb).unwrap();
            let local = nsh_core::Point::new(Points(8.0), Points(8.0));
            let start = nsh_core::Point::new(frame.page.x + local.x, frame.page.y + local.y);
            let dx = (f32::from(percent) - f32::from(from)) * width / 100.0;
            let touch = |ui: &mut Self, phase, timestamp, delta| {
                ui.core.component_event(
                    nsh_core::ROOT_ID,
                    EventKind::Touch,
                    &EventPayload::Touch(Box::new(TouchEvent {
                        phase,
                        timestamp,
                        activated: None,
                        modifiers: Default::default(),
                        points: vec![TouchPoint {
                            id: 1,
                            target: thumb,
                            path: vec![thumb],
                            page: nsh_core::Point::new(start.x + Points(delta), start.y),
                            location: nsh_core::Point::new(local.x + Points(delta), local.y),
                            changed: true,
                            pointer_type: PointerType::Mouse,
                            pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                                0.5
                            } else {
                                0.0
                            },
                            tilt_x: 0.0,
                            tilt_y: 0.0,
                            coalesced: Vec::new(),
                            eraser: false,
                            barrel: false,
                        }],
                    })),
                );
                ui.settle_slider();
            };
            touch(self, TouchPhase::Start, 1.0, 0.0);
            touch(self, TouchPhase::Move, 17.0, dx);
            before_release(self);
            touch(self, TouchPhase::End, 33.0, dx);
        }
        fn adjust_intensity(&mut self) {
            let thumb = self.target("Frosted intensity");
            self.core.component_event(
                thumb,
                EventKind::AccessibilityAction,
                &EventPayload::Map(vec![(
                    "actionName",
                    nsh_core::PayloadValue::Str("increment".into()),
                )]),
            );
            self.commit();
        }
        fn target(&self, name: &str) -> NodeId {
            let mut matches: Vec<NodeId> = self
                .labels
                .iter()
                .filter(|(_, label)| label.as_str() == name)
                .map(|(id, _)| *id)
                .collect();
            matches.sort_unstable();
            let visible: Vec<NodeId> = matches
                .iter()
                .copied()
                .filter(|id| {
                    self.core
                        .measure(*id)
                        .is_some_and(|measurement| measurement.frame.size.height > Points(0.0))
                })
                .collect();
            match visible.as_slice() {
                [only] => *only,
                _ => *matches.last().unwrap_or_else(|| panic!("{name}")),
            }
        }
        fn press(&mut self, name: &str) {
            assert!(self.core.component_event(
                self.target(name),
                EventKind::Press,
                &EventPayload::None
            ));
            self.commit();
        }
        fn engine<R: 'static>(&mut self, f: impl FnOnce(SettingsPanel) -> R + 'static) -> R {
            let result = Rc::new(RefCell::new(None));
            let output = result.clone();
            STEP.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    PANEL.with(|panel| {
                        *output.borrow_mut() = Some(f(panel.borrow().as_ref().unwrap().clone()))
                    })
                }))
            });
            self.press("Fixture step");
            result.borrow_mut().take().unwrap()
        }
        fn poll_until(&mut self, ready: impl Fn(&Feedback) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let feedback = self.engine(|panel| {
                    if let Some(update) = panel.worker.as_ref().and_then(|worker| worker.take()) {
                        if let Update::Saved {
                            category: Category::Appearance,
                            submission,
                            ..
                        } = &update
                        {
                            SAVED.with(|slot| slot.borrow_mut().push(*submission));
                        }
                        panel.apply(update);
                    }
                    panel.feedback.get()
                });
                if ready(&feedback) {
                    return;
                }
                assert!(Instant::now() < deadline, "preference fixture timeout");
                std::thread::yield_now();
            }
        }
        fn has(&self, copy: &str) -> bool {
            self.texts.values().any(|text| text.contains(copy))
        }
    }
    fn store(path: &Path) -> ClientPreferenceStore {
        ClientPreferenceStore::remote(
            path,
            BackendId::parse("mounted-appearance").unwrap(),
            || {
                Ok(RegistrySnapshot {
                    version: None,
                    archived_projects: Default::default(),
                    host_name: None,
                    projects: vec![],
                    workspaces: vec![],
                    workspace_naming: Default::default(),
                })
            },
        )
        .unwrap()
    }
    #[test]
    fn mounted_early_system_late_hydration_original_save_and_reopen_preserve_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Dark,
                ThemePreset::Amber,
                Some("en-US".into()),
            ))
            .unwrap();
        let before = store.load_document().unwrap();
        let worker_store = store.clone();
        let (release, wait) = mpsc::channel();
        let worker = Preferences::start(move || {
            wait.recv().unwrap();
            Ok(worker_store)
        })
        .unwrap();
        let mut ui = Ui::new(Ok(worker));
        ui.press("Settings");
        ui.press("System");
        assert!(ui.props[&ui.target("System")].accessibility.state.selected);
        assert!(!ui.props[&ui.target("Dark")].accessibility.state.selected);
        assert!(!ui.has("Loading Appearance preferences"));
        release.send(()).unwrap();
        ui.poll_until(|view| view.loaded && !view.appearance.unsaved);
        assert!(!ui.has("Appearance preferences persisted."));
        TOASTS.with(|slot| assert!(slot.borrow().is_empty(), "hydration and success stay quiet"));
        let mut expected = before;
        expected.appearance = AppearancePreference::System;
        assert_eq!(store.load_document().unwrap(), expected);
        ui.press("Return to workspace");
        ui.press("Settings");
        assert!(ui.engine(|panel| panel.open.get()));
        SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
    }
    #[test]
    fn retry_save_button_stays_hidden_during_ordinary_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = store(&path);
        let worker_store = store.clone();
        let worker = Preferences::start(move || Ok(worker_store)).unwrap();
        let mut ui = Ui::new(Ok(worker));
        ui.poll_until(|view| view.loaded);
        let hidden = |ui: &Ui| {
            ui.core
                .measure(ui.target("Retry save"))
                .unwrap()
                .frame
                .size
                .height
                .0
                == 0.0
        };
        assert!(hidden(&ui));
        ui.engine(|panel| panel.choose(AppearancePreference::Light));
        let pending = ui.engine(|panel| panel.feedback.get());
        assert!(pending.appearance.unsaved && pending.appearance.error.is_none());
        assert!(!pending.can_save(), "ordinary save must not offer Retry");
        assert!(hidden(&ui));
        ui.poll_until(|view| view.loaded && !view.appearance.unsaved);
        assert!(!ui.engine(|panel| panel.feedback.get().can_save()));
        assert!(hidden(&ui));
    }

    #[test]
    fn unified_save_retries_original_submission_without_early_success() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = store(&path);
        let original = std::fs::read(&path).unwrap();
        let worker_store = store.clone();
        let worker = Preferences::start(move || Ok(worker_store)).unwrap();
        let mut ui = Ui::new(Ok(worker));
        ui.poll_until(|view| view.loaded);
        std::fs::write(&path, b"corrupt fixture").unwrap();
        ui.press("Light");
        ui.poll_until(|view| view.appearance.unsaved && view.appearance.error.is_some());
        assert!(!ui.has("Appearance preferences:"));
        TOASTS.with(|slot| {
            assert!(
                slot.borrow()
                    .iter()
                    .any(|text| text.contains("Appearance preferences:"))
            )
        });
        assert!(ui.has("Retry save"));
        assert!(!ui.texts.values().any(|text| text == "Save"));
        assert!(ui.engine(|panel| panel.feedback.get().can_save()));
        let submission = SAVED.with(|slot| *slot.borrow().last().unwrap());
        ui.engine(|panel| {
            panel.apply(Update::Saved {
                category: Category::Appearance,
                revision: 0,
                submission: 0,
                result: Ok(()),
            })
        });
        assert!(ui.engine(|panel| panel.feedback.get().appearance.unsaved));
        std::fs::write(&path, original).unwrap();
        ui.press("Retry save");
        ui.poll_until(|view| {
            view.loaded && !view.appearance.unsaved && view.appearance.error.is_none()
        });
        assert!(!ui.engine(|panel| panel.feedback.get().can_save()));
        SAVED.with(|slot| assert_eq!(slot.borrow().as_slice(), &[submission, submission]));
        assert_eq!(
            store.load_document().unwrap().appearance,
            AppearancePreference::Light
        );
    }
    #[test]
    fn unified_save_recovers_unsaved_choices_from_hidden_categories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = store(&path);
        let original = std::fs::read(&path).unwrap();
        let worker_store = store.clone();
        let worker = Preferences::start(move || Ok(worker_store)).unwrap();
        let mut ui = Ui::new(Ok(worker));
        ui.poll_until(|view| view.loaded);
        std::fs::write(&path, b"corrupt fixture").unwrap();
        ui.engine(|panel| {
            panel.choose(AppearancePreference::Light);
            panel.choose_preset(ThemePreset::Amber);
            panel.choose_font(FontTarget::Unified, Some("Custom Family".into()));
            panel.choose_locale(LocalePreference::System);
            panel.choose_syntax_theme(false, Some("light-id".into()));
            panel.choose_syntax_theme(true, Some("dark-id".into()));
        });
        ui.poll_until(|view| {
            [
                &view.appearance,
                &view.preset,
                &view.fonts,
                &view.locale,
                &view.syntax_light,
                &view.syntax_dark,
            ]
            .into_iter()
            .all(|category| category.unsaved && category.error.is_some())
        });
        std::fs::write(&path, original).unwrap();
        ui.press("Settings");
        ui.press("Fonts");
        ui.press("Retry save");
        ui.poll_until(|view| !view.can_save() && !view.fonts.flushing);
        ui.poll_until(|view| {
            [
                &view.appearance,
                &view.preset,
                &view.fonts,
                &view.locale,
                &view.syntax_light,
                &view.syntax_dark,
            ]
            .into_iter()
            .all(|category| !category.unsaved && category.error.is_none())
        });
        let persisted = store.load_document().unwrap();
        assert_eq!(persisted.appearance, AppearancePreference::Light);
        assert_eq!(persisted.theme_preset, ThemePreset::Amber);
        assert_eq!(persisted.fonts.unified.as_deref(), Some("Custom Family"));
        assert_eq!(persisted.syntax_themes.light.as_deref(), Some("light-id"));
        assert_eq!(persisted.syntax_themes.dark.as_deref(), Some("dark-id"));
    }

    #[test]
    fn refused_bootstrap_retains_explicit_choice_without_saving_defaults() {
        let mut ui = Ui::new(Err("backend identity refused".into()));
        ui.press("Dark");
        let view = ui.engine(|panel| panel.feedback.get());
        assert!(!view.loaded && view.appearance.unsaved);
        assert!(!ui.has("backend identity refused"));
        TOASTS.with(|slot| {
            assert!(
                slot.borrow()
                    .iter()
                    .any(|text| text.contains("backend identity refused"))
            )
        });
        assert!(ui.props[&ui.target("Dark")].accessibility.state.selected);
        assert!(!ui.props[&ui.target("System")].accessibility.state.selected);
        ui.engine(|panel| panel.apply(Update::Loaded(SettingsPreferences::default())));
        assert!(ui.engine(|panel| panel.feedback.get().surface.is_some()));
    }

    #[test]
    fn every_local_projection_is_available_while_daemon_opener_is_still_blocked() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let opened = Arc::new(AtomicBool::new(false));
        let opening = opened.clone();
        let local = SettingsPreferences {
            appearance: AppearancePreference::Dark,
            theme_preset: ThemePreset::Amber,
            theme_intensity: ThemeIntensity::default(),
            locale_override: Some("zh-CN".into()),
            shortcuts: Default::default(),
            fonts: FontPreferences {
                unified: Some("Local Family".into()),
                ..Default::default()
            },
            materials: MaterialPreferences {
                enabled: false,
                intensity: MaterialIntensity::new(35).unwrap(),
            },
            notifications: Default::default(),
            syntax: SyntaxThemePreferences {
                light: Some("local-light".into()),
                dark: Some("local-dark".into()),
            },
        };
        let expected = local.clone();
        let worker = Preferences::start_with_local(
            move || Ok(local),
            move || {
                opening.store(true, Ordering::Release);
                Err::<ClientPreferenceStore, _>("daemon offline".into())
            },
        )
        .unwrap();
        let mut ui = Ui::new(Ok(worker));
        ui.poll_until(|feedback| feedback.local_loaded);
        assert!(!opened.load(Ordering::Acquire));
        ui.engine(move |panel| {
            assert!(panel.local_ready().get());
            assert!(!panel.feedback.get().loaded);
            assert_eq!(panel.feedback.get().preferences, expected);
            assert_eq!(panel.theme_preset().get(), ThemePreset::Amber);
            assert_eq!(
                panel.locale_preference().get(),
                Some(LocalePreference::from_persisted(Some("zh-CN")))
            );
            for target in [FontTarget::Ui, FontTarget::File, FontTarget::Terminal] {
                let expected_stack = if target == FontTarget::Ui {
                    ui_kit::fonts::ui_font_stack(Some("Local Family"))
                } else {
                    ui_kit::fonts::mono_font_stack(Some("Local Family"))
                };
                assert_eq!(panel.font_family(target).get(), expected_stack);
            }
            assert_eq!(panel.material_preferences().get(), expected.materials);
            assert_eq!(panel.syntax_themes().get(), expected.syntax);
            panel.activate_preferences();
        });
        ui.poll_until(|feedback| feedback.surface.is_some());
        assert!(opened.load(Ordering::Acquire));
        assert_eq!(
            ui.engine(|panel| panel.theme_preset().get()),
            ThemePreset::Amber
        );
    }

    #[test]
    fn locale_gateway_is_absent_until_validated_hydration() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("preferences.json"));
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Dark,
                ThemePreset::Amber,
                Some("en-US".into()),
            ))
            .unwrap();
        let (release, wait) = mpsc::channel();
        let worker = Preferences::start(move || {
            wait.recv().unwrap();
            Ok(store)
        })
        .unwrap();
        let mut ui = Ui::new(Ok(worker));
        assert_eq!(ui.engine(|panel| panel.locale_preference().get()), None);
        ui.engine(|panel| panel.choose_locale(LocalePreference::System));
        assert_eq!(ui.engine(|panel| panel.locale_preference().get()), None);
        release.send(()).unwrap();
        ui.poll_until(|view| view.loaded && !view.locale.unsaved);
        assert_eq!(
            ui.engine(|panel| panel.locale_preference().get()),
            Some(LocalePreference::System)
        );
    }

    #[test]
    fn categories_and_drafts_survive_narrow_list_detail_and_reopen() {
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        let input = ui.target("Unified font — font size");
        assert!(ui.core.component_event(
            input,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: "18".into(),
                count: 1
            }
        ));
        ui.commit();
        ui.press("Appearance");
        ui.core
            .set_viewport(nsh_core::Size::new(Points(480.0), Points(700.0)));
        ui.commit();
        // Modern keeps one retained sidebar/page tree; compact navigation is a
        // shell overlay rather than the retired feature-local list/detail pager.
        ui.press("Fonts");
        assert!(ui.engine(|panel| panel.detail.get()));
        assert_eq!(ui.target("Unified font — font size"), input);
        assert_eq!(ui.inputs.get(&input).map(String::as_str), Some("18"));
        ui.press("Return to workspace");
        ui.press("Settings");
        assert_eq!(ui.target("Unified font — font size"), input);
        assert_eq!(ui.inputs.get(&input).map(String::as_str), Some("18"));
        SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
    }

    #[test]
    fn font_page_uses_one_primary_selector_without_custom_entry() {
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.engine(|panel| panel.set_font_catalog(Ok(vec!["JetBrains Mono".into()])));
        ui.press("Settings");
        ui.press("Fonts");
        assert!(
            !ui.labels
                .values()
                .any(|label| label.as_str() == "Unified font"),
            "font rows should not expose a custom-family input"
        );
        let picker = ui
            .labels
            .values()
            .find(|s| s.starts_with("Unified font:"))
            .unwrap()
            .clone();
        ui.press(&picker);
        assert!(
            !ui.labels
                .values()
                .any(|label| label.as_str() == "Enter a family name"),
            "font picker should omit the custom-entry option"
        );
        ui.press("Morino default");
        assert_eq!(
            ui.engine(|panel| panel
                .feedback
                .get()
                .preferences
                .fonts
                .get(FontTarget::Unified)
                .map(str::to_owned)),
            None
        );
        ui.press(&picker);
        ui.press("JetBrains Mono");
        assert_eq!(
            ui.engine(|panel| panel
                .feedback
                .get()
                .preferences
                .fonts
                .get(FontTarget::Unified)
                .map(str::to_owned)),
            Some("JetBrains Mono".into())
        );
    }

    #[test]
    fn shortcut_recording_changes_binding_only_on_save() {
        use morino_domain::settings::shortcuts::{Platform, Shortcut, ShortcutOverride};
        use nsh_core::{KeyEvent, keymap::Modifiers};

        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Keyboard shortcuts");
        let open = |ui: &mut Ui| {
            let pill = ui
                .labels
                .values()
                .find(|label| label.starts_with("Send message:"))
                .unwrap()
                .clone();
            ui.press(&pill);
        };
        let platform = Platform::current();
        let send_key = |ui: &mut Ui, key: &str, shift| {
            let target = ui.target("Press shortcut…");
            let mut event = KeyEvent::default();
            event.key = key.to_owned().into();
            event.modifiers = Modifiers {
                cmd: platform == Platform::MacOs,
                ctrl: platform == Platform::Other,
                shift,
                ..Default::default()
            };
            event.default_prevented = true;
            assert!(
                ui.core
                    .component_event(target, EventKind::KeyDown, &EventPayload::Key(event))
            );
            ui.commit();
        };
        let send_escape = |ui: &mut Ui| {
            let target = ui.target("Press shortcut…");
            let mut event = KeyEvent::default();
            event.key = "Escape".to_owned().into();
            event.default_prevented = true;
            assert!(
                ui.core
                    .component_event(target, EventKind::KeyDown, &EventPayload::Key(event))
            );
            ui.commit();
        };
        let binding = |ui: &mut Ui, action| {
            ui.engine(move |panel| panel.shortcuts().get().override_for(action).cloned())
        };

        // Conflict shows inline banner and requires explicit replacement.
        open(&mut ui);
        send_key(&mut ui, "B", true);
        assert!(
            ui.texts
                .values()
                .any(|value| value == "Already assigned to Toggle sidebar.")
        );
        assert_eq!(binding(&mut ui, Shortcut::ComposerSend), None);
        ui.press("Replace binding");
        let conflict_stroke = if platform == Platform::MacOs {
            "cmd-shift-b"
        } else {
            "ctrl-shift-b"
        };
        assert_eq!(
            binding(&mut ui, Shortcut::ComposerSend),
            Some(ShortcutOverride::Bound(conflict_stroke.into()))
        );
        assert_eq!(
            binding(&mut ui, Shortcut::ToggleSidebar),
            Some(ShortcutOverride::Unbound)
        );
        ui.press("Reset · Keyboard shortcuts");

        // Escape cancels without changing binding.
        open(&mut ui);
        send_escape(&mut ui);
        assert_eq!(binding(&mut ui, Shortcut::ComposerSend), None);

        // Valid non-conflicting chord commits immediately.
        open(&mut ui);
        send_key(&mut ui, "J", true);
        let expected = if platform == Platform::MacOs {
            "cmd-shift-j"
        } else {
            "ctrl-shift-j"
        };
        assert_eq!(
            binding(&mut ui, Shortcut::ComposerSend),
            Some(ShortcutOverride::Bound(expected.into()))
        );

        // Clear unbinds and per-row reset restores default.
        open(&mut ui);
        ui.press("Clear");
        assert_eq!(
            binding(&mut ui, Shortcut::ComposerSend),
            Some(ShortcutOverride::Unbound)
        );
        ui.press("Send message — Use default");
        assert_eq!(binding(&mut ui, Shortcut::ComposerSend), None);
    }

    #[test]
    fn unified_size_updates_the_other_steppers_until_overridden() {
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        let size =
            |ui: &mut Ui, target| ui.engine(move |panel| panel.resolved_font_size(target).get());
        ui.press("Unified font — increase font size");
        for target in FontTarget::ALL {
            assert_eq!(size(&mut ui, target), Some(15));
        }
        ui.press("File editor — decrease font size");
        assert_eq!(size(&mut ui, FontTarget::File), Some(14));
        ui.press("Unified font — increase font size");
        assert_eq!(size(&mut ui, FontTarget::File), Some(14));
        assert_eq!(size(&mut ui, FontTarget::Ui), Some(16));
        ui.press("File editor — Reset font size");
        assert_eq!(size(&mut ui, FontTarget::File), Some(16));
        ui.press("Unified font — Reset font size");
        assert_eq!(size(&mut ui, FontTarget::File), None);
        assert_eq!(size(&mut ui, FontTarget::Terminal), None);
    }

    #[test]
    fn terminal_font_stepper_validates_input_and_keeps_its_geometry() {
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        let size = || "Terminal font size";
        let minus = "Decrease terminal font size";
        let plus = "Increase terminal font size";
        let input = ui.target(size());
        let effective = |ui: &mut Ui| ui.engine(|panel| panel.terminal_typography().get().0);
        assert_eq!(effective(&mut ui), 14);
        ui.press(plus);
        assert_eq!(effective(&mut ui), 15);
        let edit = |ui: &mut Ui, value: &str, event| {
            let payload = EventPayload::Text {
                text: value.into(),
                count: 1,
            };
            assert!(
                ui.core
                    .component_event(input, EventKind::ChangeText, &payload)
            );
            ui.commit();
            let payload = if event == EventKind::Blur {
                EventPayload::None
            } else {
                payload
            };
            assert!(ui.core.component_event(input, event, &payload));
            ui.commit();
        };
        edit(&mut ui, "99", EventKind::SubmitEditing);
        assert_eq!(effective(&mut ui), 32);
        assert!(ui.props[&ui.target(plus)].accessibility.state.disabled);
        edit(&mut ui, "oops", EventKind::Blur);
        assert_eq!(ui.inputs[&input], "32");
        edit(&mut ui, "", EventKind::SubmitEditing);
        assert_eq!(ui.inputs[&input], "32");
        edit(&mut ui, "1", EventKind::Blur);
        assert_eq!(effective(&mut ui), 8);
        assert!(ui.props[&ui.target(minus)].accessibility.state.disabled);
        ui.press(plus);
        ui.press(minus);
        assert_eq!(effective(&mut ui), 8);

        let selector_label = ui
            .labels
            .values()
            .find(|s| s.starts_with("Terminal:"))
            .unwrap()
            .clone();
        let selector = ui.target(&selector_label);
        let stepper = ui.parents[&input];
        for (viewport_width, runner, side_by_side) in [
            (1120.0, (1440.0, 1800.0), true),
            // With the directory beside it, the font row has less than 356 pt.
            (784.0, (820.0, 1800.0), false),
            (284.0, (320.0, 1800.0), false),
            // GPUI Fast reports the invisible runner, not the window laid out by Core.
            (1120.0, (1.0, 1.0), true),
            (284.0, (1.0, 1.0), false),
            (1120.0, (1.0, 1.0), true),
        ] {
            ui.core
                .set_viewport(nsh_core::Size::new(Points(viewport_width), Points(1800.0)));
            ui.core.set_environment(nsh_core::element::Environment {
                window: nsh_core::Size::new(Points(runner.0), Points(runner.1)),
                ..Default::default()
            });
            ui.commit();
            let trigger = ui.core.measure(selector).unwrap();
            let step = ui.core.measure(stepper).unwrap();
            assert_eq!(
                step.frame.size.width.0,
                crate::style::dimension::SETTINGS_FONT_STEPPER
            );
            let context =
                format!("viewport {viewport_width}, runner {runner:?}: {trigger:?} / {step:?}");
            if side_by_side {
                assert_eq!(trigger.page.y, step.page.y, "{context}");
                assert!(
                    trigger.page.x.0 + trigger.frame.size.width.0 <= step.page.x.0,
                    "{context}"
                );
                assert_eq!(
                    trigger.frame.size.width.0,
                    crate::style::dimension::SETTINGS_FONT_SELECT,
                    "{context}"
                );
            } else {
                assert!(
                    step.page.y.0 >= trigger.page.y.0 + trigger.frame.size.height.0,
                    "{context}"
                );
            }
            assert_eq!(
                trigger.frame.size.height, step.frame.size.height,
                "{context}"
            );
            assert!(
                step.page.x.0 + step.frame.size.width.0 <= viewport_width,
                "{context}"
            );
        }
    }

    #[test]
    fn injected_font_catalog_is_searchable_without_mutating_saved_overrides() {
        let mut ui = Ui::split(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        ui.engine(|panel| {
            panel.choose_font(FontTarget::Unified, Some("Unavailable Custom".into()));
            panel.set_font_catalog(Ok(vec![
                "Zeta Family".into(),
                "Alpha Family".into(),
                "alpha family".into(),
                String::new(),
            ]));
            assert_eq!(
                panel.font_catalog.get().unwrap(),
                vec!["Alpha Family", "Zeta Family"]
            );
        });
        let picker = ui
            .labels
            .values()
            .find(|s| s.starts_with("Unified font:"))
            .unwrap()
            .clone();
        ui.press(&picker);
        assert!(ui.engine(|panel| panel.font_picker_open.get()));
        ui.press("Appearance");
        ui.press("Return to workspace");
        assert_eq!(ui.engine(|panel| panel.page.get()), Page::Fonts);
        assert!(ui.engine(|panel| panel.open.get()));
        let search = ui.target("Search installed fonts");
        let field = ui.core.measure(search).unwrap();
        let popup = ui.core.measure(ui.parents[&search]).unwrap();
        let inset = SETTINGS_SEARCH_INSET;
        assert!(
            field.frame.size.height.0
                >= crate::style::typography::SETTINGS_SEARCH.line_height + inset * 2.0,
            "search field {field:?}, popup {popup:?}"
        );
        assert!(field.frame.origin.x.0 >= space::SM);
        assert!(field.frame.origin.y.0 >= space::SM);
        assert!(popup.frame.size.width.0 >= field.frame.size.width.0 + space::SM * 2.0);
        let sidebar_search = ui.target("Find a settings category");
        let sidebar_style = &ui.styles[&ui.parents[&sidebar_search]];
        let field_style = &ui.styles[&search];
        assert_ne!(
            field_style.background_color, sidebar_style.background_color,
            "the popup search must read as an inset editable field, not menu chrome"
        );
        assert_eq!(
            field_style.border_radius,
            Points(morino_ui_kit::style::shape::MOBILE_INPUT)
        );
        assert!(field_style.borders.is_visible());
        assert!(ui.core.component_event(
            search,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: "missing family".into(),
                count: 1
            }
        ));
        ui.commit();
        assert!(ui.has("No matching settings"));
        assert_eq!(
            ui.engine(|panel| panel
                .feedback
                .get()
                .preferences
                .fonts
                .get(FontTarget::Unified)
                .map(str::to_owned)),
            Some("Unavailable Custom".into())
        );
        assert!(ui.core.component_event(
            search,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: "Alpha".into(),
                count: 2
            }
        ));
        ui.commit();
        assert!(ui.has("Alpha Family"));
        ui.press("Alpha Family");
        assert!(!ui.engine(|panel| panel.font_picker_open.get()));
        assert_eq!(
            ui.engine(|panel| panel
                .feedback
                .get()
                .preferences
                .fonts
                .get(FontTarget::Unified)
                .map(str::to_owned)),
            Some("Alpha Family".into())
        );
        ui.engine(|panel| panel.set_font_catalog(Err("enumeration unavailable".into())));
        assert_eq!(
            ui.engine(|panel| panel
                .feedback
                .get()
                .preferences
                .fonts
                .get(FontTarget::Unified)
                .map(str::to_owned)),
            Some("Alpha Family".into())
        );
    }

    #[test]
    fn native_composition_blocks_navigation_and_done_until_composition_ends() {
        use nsh_core::PayloadValue;
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        let input = ui.target("Unified font — font size");
        assert!(ui.core.component_event(
            input,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(true)),
                ("text", PayloadValue::Str("拼".into())),
            ])
        ));
        ui.commit();
        assert!(ui.engine(|panel| panel.composing.get()));
        // Direct event delivery is stricter than native hit testing: handlers also
        // defend themselves while the native controls are disabled.
        ui.press("Appearance");
        ui.press("Return to workspace");
        assert_eq!(ui.engine(|panel| panel.page.get()), Page::Fonts);
        assert!(ui.engine(|panel| panel.open.get()));
        assert!(ui.core.component_event(
            input,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ])
        ));
        ui.commit();
        ui.press("Appearance");
        assert_eq!(ui.engine(|panel| panel.page.get()), Page::Appearance);
        ui.press("Return to workspace");
        assert!(!ui.engine(|panel| panel.open.get()));
    }

    #[test]
    fn copy_callback_is_reactive_without_remounting_inputs() {
        let mut ui = Ui::split(Err("offline fixture".into()));
        let input = ui.target("Unified font — font size");
        let search = ui.target("Find a settings category");
        let chinese = ui.engine(|panel| {
            let chinese = signal(false);
            panel.set_copy(Rc::new(move |id, args| {
                use morino_i18n::{I18n, message::UiValue};
                let locale = if chinese.get() {
                    SupportedLocale::ZhCn
                } else {
                    SupportedLocale::EnUs
                };
                let args = args
                    .iter()
                    .map(|(key, value)| (*key, UiValue::Text(value.clone())))
                    .collect::<Vec<_>>();
                I18n::new(locale).tr_ref(id, &args)
            }));
            chinese
        });
        ui.press("Settings");
        let feedback_count = TOASTS.with(|slot| slot.borrow().len());
        ui.engine(move |_| chinese.set(true));
        TOASTS.with(|slot| {
            assert_eq!(
                slot.borrow().len(),
                feedback_count,
                "locale changes must not replay retained failures"
            )
        });
        assert!(ui.has("设置"));
        assert_eq!(ui.target("统一字体：字号"), input);
        assert_eq!(ui.target("查找设置分类"), search);
    }

    #[test]
    fn split_navigation_search_and_resize_keep_one_input_and_workspace() {
        let mut ui = Ui::split(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Fonts");
        let input = ui.target("Unified font — font size");
        let search = ui.target("Find a settings category");
        for (id, value) in [(input, "18"), (search, "  coDE  ")] {
            assert!(ui.core.component_event(
                id,
                EventKind::ChangeText,
                &EventPayload::Text {
                    text: value.into(),
                    count: 1
                }
            ));
            ui.commit();
        }
        // The query filters localized category captions only. It never changes the
        // current page or submits a preference, even if that page is not a match.
        assert_eq!(
            ui.engine(|panel| panel.title().get()),
            crate::i18n::SettingsMessage::SettingsFonts.into()
        );
        assert!(!ui.engine(|panel| panel.feedback.get().fonts.unsaved));
        ui.press("Code highlighting");
        assert_eq!(
            ui.engine(|panel| panel.title().get()),
            crate::i18n::SettingsMessage::SettingsCodeHighlighting.into()
        );
        ui.core
            .set_viewport(nsh_core::Size::new(Points(500.0), Points(700.0)));
        ui.commit();
        ui.core
            .set_viewport(nsh_core::Size::new(Points(1600.0), Points(900.0)));
        ui.commit();
        ui.press("Return to workspace");
        ui.press("Settings");
        assert_eq!(ui.target("Unified font — font size"), input);
        assert_eq!(ui.inputs.get(&input).map(String::as_str), Some("18"));
        assert_eq!(ui.target("Find a settings category"), search);
        assert_eq!(ui.inputs.get(&search).map(String::as_str), Some("  coDE  "));
        assert!(ui.has("settings-code-highlighting"));
        SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
    }

    #[test]
    fn settings_search_enter_opens_first_match_only_after_ime_commit() {
        use nsh_core::PayloadValue;
        let mut ui = Ui::split(Err("offline fixture".into()));
        ui.press("Settings");
        let search = ui.target("Find a settings category");
        let text = EventPayload::Text {
            text: "code".into(),
            count: 1,
        };
        let set_composing = |composing| {
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(composing)),
                ("text", PayloadValue::Str(String::new())),
            ])
        };
        assert!(
            ui.core
                .component_event(search, EventKind::ChangeText, &text)
        );
        ui.commit();
        assert!(ui.core.component_event(
            search,
            EventKind::CompositionChange,
            &set_composing(true)
        ));
        ui.commit();
        ui.core
            .component_event(search, EventKind::SubmitEditing, &text);
        ui.commit();
        assert_eq!(
            ui.engine(|panel| panel.title().get()),
            crate::i18n::SettingsMessage::SettingsAppearance.into()
        );
        assert!(ui.core.component_event(
            search,
            EventKind::CompositionChange,
            &set_composing(false)
        ));
        ui.commit();
        assert!(
            ui.core
                .component_event(search, EventKind::SubmitEditing, &text)
        );
        ui.commit();
        assert_eq!(
            ui.engine(|panel| panel.title().get()),
            crate::i18n::SettingsMessage::SettingsCodeHighlighting.into()
        );
    }

    #[test]
    fn material_controls_save_live_choices_and_disabling_retains_strength_and_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let original = store.clone();
        let mut ui = Ui::split(Preferences::start(move || Ok(original)));
        ui.poll_until(|feedback| feedback.loaded);
        ui.press("Settings");
        assert!(ui.has("Frosted intensity"));
        ui.drag_intensity(88, |ui| {
            assert_eq!(
                ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
                88,
                "updates before pointer release"
            );
            assert!(ui.has("88%"));
        });
        ui.poll_until(|feedback| !feedback.materials.unsaved);
        assert_eq!(
            store.load_materials().unwrap().intensity,
            MaterialIntensity::new(88).unwrap()
        );
        ui.press("Transparent shell");
        ui.poll_until(|feedback| !feedback.materials.unsaved);
        let expected = MaterialPreferences {
            enabled: false,
            intensity: MaterialIntensity::new(88).unwrap(),
        };
        assert_eq!(store.load_materials().unwrap(), expected);
        let collapsed = ui.target("Frosted intensity");
        assert_eq!(
            ui.core.measure(collapsed).unwrap().frame.size.width.0,
            0.0,
            "intensity row collapses while transparent shell is disabled"
        );
        ui.adjust_intensity();
        assert_eq!(
            ui.engine(|panel| panel.material_preferences().get()),
            expected,
            "disabled controls cannot change intensity"
        );
        ui.press("Transparent shell");
        ui.poll_until(|feedback| !feedback.materials.unsaved);
        assert_eq!(
            store.load_materials().unwrap(),
            MaterialPreferences {
                enabled: true,
                ..expected
            }
        );
        ui.drag_intensity(37, |ui| {
            assert_eq!(
                ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
                37,
                "continuous percentage, not tiers"
            );
        });
        ui.poll_until(|feedback| !feedback.materials.unsaved);
        assert_eq!(store.load_materials().unwrap().intensity.percent(), 37);
        ui.press("Return to workspace");
        ui.press("Settings");
        assert_eq!(
            ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
            37
        );
        SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
        ui.press("Reset · Appearance");
        ui.poll_until(|feedback| {
            !feedback.appearance.unsaved && !feedback.preset.unsaved && !feedback.materials.unsaved
        });
        assert_eq!(
            store.load_materials().unwrap(),
            MaterialPreferences::default()
        );
    }

    #[test]
    fn per_page_reset_uses_existing_custody_without_clearing_other_categories() {
        let mut ui = Ui::split(Err("offline fixture".into()));
        ui.engine(|panel| {
            panel.choose(AppearancePreference::Dark);
            panel.choose_preset(ThemePreset::Amber);
            panel.choose_material_enabled(false);
            panel.choose_material_intensity(MaterialIntensity::new(88).unwrap());
            panel.choose_font(FontTarget::Unified, Some("Retained Font".into()));
            panel.choose_locale(LocalePreference::Explicit(SupportedLocale::ZhCn));
            panel.choose_syntax_theme(false, Some("real-light-id".into()));
            panel.choose_syntax_theme(true, Some("real-dark-id".into()));
        });
        ui.press("Reset · Appearance");
        let feedback = ui.engine(|panel| panel.feedback.get());
        assert_eq!(
            feedback.preferences.appearance,
            AppearancePreference::default()
        );
        assert_eq!(feedback.preferences.theme_preset, ThemePreset::default());
        assert_eq!(
            feedback.preferences.fonts.get(FontTarget::Unified),
            Some("Retained Font")
        );
        assert_eq!(
            feedback.preferences.locale_override.as_deref(),
            Some("zh-CN")
        );
        assert_eq!(
            feedback.preferences.syntax.light.as_deref(),
            Some("real-light-id")
        );
        assert!(
            feedback.appearance.unsaved && feedback.preset.unsaved && feedback.materials.unsaved
        );
        assert_eq!(
            feedback.preferences.materials,
            MaterialPreferences::default()
        );
        ui.press("Code highlighting");
        ui.press("Reset · Code highlighting");
        let feedback = ui.engine(|panel| panel.feedback.get());
        assert_eq!(
            feedback.preferences.syntax,
            SyntaxThemePreferences::default()
        );
        assert!(feedback.syntax_light.unsaved && feedback.syntax_dark.unsaved);
        assert_eq!(
            feedback.preferences.fonts.get(FontTarget::Unified),
            Some("Retained Font")
        );
        ui.press("Fonts");
        ui.press("Reset · Fonts");
        assert_eq!(
            ui.engine(|panel| panel.feedback.get().preferences.fonts),
            FontPreferences::default()
        );
        ui.press("Language");
        ui.press("Reset · Language");
        assert_eq!(
            ui.engine(|panel| panel.feedback.get().preferences.locale_override),
            None
        );
    }

    #[test]
    fn search_marked_text_blocks_navigation_close_reset_and_titlebar_toggle() {
        use nsh_core::PayloadValue;
        let mut ui = Ui::split(Err("offline fixture".into()));
        ui.press("Settings");
        let search = ui.target("Find a settings category");
        let composition = |composing| {
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(composing)),
                ("text", PayloadValue::Str(String::new())),
            ])
        };
        assert!(
            ui.core
                .component_event(search, EventKind::CompositionChange, &composition(true))
        );
        ui.commit();
        ui.press("Fonts");
        ui.press("Reset · Appearance");
        ui.press("Dark");
        let locale = ui.target("Interface language");
        assert!(ui.props[&locale].accessibility.state.disabled);
        assert!(
            !ui.props[&locale]
                .accessibility
                .state
                .expanded
                .unwrap_or(false)
        );
        ui.press("Transparent shell");
        ui.adjust_intensity();
        ui.press("Return to workspace");
        ui.press("Settings");
        ui.engine(|panel| panel.toggle_dark());
        assert_eq!(
            ui.engine(|panel| panel.title().get()),
            crate::i18n::SettingsMessage::SettingsAppearance.into()
        );
        assert!(ui.engine(|panel| panel.open.get()));
        assert!(!ui.engine(|panel| panel.feedback.get().appearance.unsaved));
        assert!(!ui.engine(|panel| panel.feedback.get().locale.unsaved));
        assert_eq!(
            ui.engine(|panel| panel.material_preferences().get()),
            MaterialPreferences::default()
        );
        assert!(!ui.engine(|panel| panel.feedback.get().materials.unsaved));
        assert!(
            ui.core
                .component_event(search, EventKind::CompositionChange, &composition(false))
        );
        ui.commit();
        ui.engine(|panel| panel.toggle_dark());
        assert!(ui.engine(|panel| panel.is_dark().get()));
        assert_eq!(
            ui.engine(|panel| panel.feedback.get().preferences.appearance),
            AppearancePreference::Dark
        );
        ui.engine(|panel| panel.toggle_dark());
        assert!(!ui.engine(|panel| panel.is_dark().get()));
        assert_eq!(
            ui.engine(|panel| panel.feedback.get().preferences.appearance),
            AppearancePreference::Light
        );
        ui.press("Return to workspace");
        assert!(!ui.engine(|panel| panel.open.get()));
    }

    #[test]
    fn syntax_import_cancellation_and_owner_replacement_release_navigation_pin() {
        use super::super::syntax::{SyntaxActions, SyntaxCatalogView, SyntaxOwner};
        let mut ui = Ui::new(Err("offline fixture".into()));
        ui.press("Settings");
        ui.press("Code highlighting");
        ui.engine(|panel| {
            panel.attach_syntax_resources(
                SyntaxCatalogView {
                    owner: SyntaxOwner(1),
                    themes: vec![],
                    syntax_revision: 1,
                    theme_revision: 1,
                    diagnostics: vec![],
                },
                SyntaxActions {
                    reload: Rc::new(|| Err("not started".into())),
                    import: Some(Rc::new(|| Box::pin(async { Ok(None) }))),
                },
            )
        });
        ui.press("Import resources");
        ui.core.run_component_tasks();
        ui.commit();
        assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
        assert!(!ui.has("not confirmed"));
        ui.engine(|panel| {
            let replacement = panel.clone();
            panel.attach_syntax_resources(
                SyntaxCatalogView {
                    owner: SyntaxOwner(1),
                    themes: vec![],
                    syntax_revision: 1,
                    theme_revision: 1,
                    diagnostics: vec![],
                },
                SyntaxActions {
                    reload: Rc::new(|| Err("not started".into())),
                    import: Some(Rc::new(move || {
                        let panel = replacement.clone();
                        Box::pin(async move {
                            panel.attach_syntax_resources(
                                SyntaxCatalogView {
                                    owner: SyntaxOwner(2),
                                    themes: vec![],
                                    syntax_revision: 1,
                                    theme_revision: 1,
                                    diagnostics: vec![],
                                },
                                SyntaxActions {
                                    reload: Rc::new(|| Err("not started".into())),
                                    import: None,
                                },
                            );
                            Ok(Some(SyntaxRequest(1)))
                        })
                    })),
                },
            );
        });
        ui.press("Import resources");
        ui.core.run_component_tasks();
        ui.commit();
        assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
        ui.press("Appearance");
        assert_eq!(ui.engine(|panel| panel.page.get()), Page::Appearance);
        ui.press("Code highlighting");
        ui.engine(|panel| {
            panel.actions.update(|actions| {
                actions.as_mut().unwrap().import =
                    Some(Rc::new(|| Box::pin(std::future::pending())));
            });
        });
        ui.press("Import resources");
        ui.core.run_component_tasks();
        ui.commit();
        assert!(ui.engine(|panel| panel.syntax_picker_open.get()));
        ui.engine(|panel| {
            panel
                .actions
                .update(|actions| actions.as_mut().unwrap().import = None)
        });
        ui.core.run_component_tasks();
        ui.commit();
        assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
    }

    #[test]
    fn appearance_miniature_fixed_color_preserves_role_opacity() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let [border_light, border_dark] = morino_ui_kit::design::opacity(ColorRole::Border);

        let light = fixed(ColorRole::Border, false);
        assert_eq!(light.light, light.dark);
        assert!((light.light.a - border_light).abs() <= 1e-4);

        let dark = fixed(ColorRole::Border, true);
        assert_eq!(dark.light, dark.dark);
        assert!((dark.dark.a - border_dark).abs() <= 1e-4);

        let pane_light = fixed(ColorRole::Pane, false);
        assert_eq!(pane_light.light, pane_light.dark);
        assert!((pane_light.light.a - 1.0).abs() <= 1e-4);

        let pane_dark = fixed(ColorRole::Pane, true);
        assert_eq!(pane_dark.light, pane_dark.dark);
        assert!((pane_dark.dark.a - 1.0).abs() <= 1e-4);
    }
}
