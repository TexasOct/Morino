//! Retained settings destination. Visual authority: modern.html settings page.
//! Native controls use the original neutral selection and preference writer.
use std::rc::Rc;

use nsh_core::{platform::Appearance, prelude::*};
use octarium_domain::settings::{
    appearance::{AppearancePreference, ThemePreset},
    fonts::FontTarget,
    locale::LocalePreference,
    material::{MaterialIntensity, MaterialPreferences},
    syntax::SyntaxThemePreferences,
};
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, shape, space};

use super::{
    copy::{Copy, MessageId as T, SettingsCopy},
    navigation::Page,
    syntax::{
        SyntaxActions, SyntaxCatalogView, SyntaxOperation, SyntaxOperationKind, SyntaxPreview,
        SyntaxRequest, SyntaxResourcePicker, SyntaxResourceState, resources,
    },
};
use crate::{
    SettingsPreferences,
    preferences::{Category, Preferences, Update},
    selection::{CategoryFeedback, Selection},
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
            locale: selection.feedback(Category::Locale),
            syntax_light: selection.feedback(Category::SyntaxLight),
            syntax_dark: selection.feedback(Category::SyntaxDark),
            surface: selection.surface_error(),
        }
    }

    pub(super) fn can_save(&self) -> bool {
        self.loaded
            && [
                &self.appearance,
                &self.preset,
                &self.fonts,
                &self.shortcuts,
                &self.materials,
                &self.locale,
                &self.syntax_light,
                &self.syntax_dark,
            ]
            .into_iter()
            .any(|category| category.unsaved && !category.flushing)
    }
}

#[derive(Clone)]
pub struct SettingsPanel {
    open: Signal<bool>,
    pub(super) page: Signal<Page>,
    pub(super) document: super::navigation::document::Document,
    pub(super) detail: Signal<bool>,
    pub(super) composing: Signal<bool>,
    pub(super) search: Signal<String>,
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
    pub(super) updates: Signal<super::updates::UpdateView>,
    pub(super) app_version: Option<&'static str>,
    worker: Option<Rc<Preferences>>,
}
impl SettingsPanel {
    pub fn with_app_version(mut self, version: &'static str) -> Self {
        self.app_version = Some(version);
        self
    }

    /// Mount the destination over the injected worker. A worker that could not
    /// start is a surface failure: choices stay unsaved and say so.
    pub fn new(worker: Result<Preferences, String>) -> Self {
        let mut selection = Selection::default();
        let worker = match worker {
            Ok(worker) => Some(Rc::new(worker)),
            Err(error) => {
                selection.state.save_failed(error);
                None
            }
        };
        let panel = Self {
            open: signal(false),
            search: signal(String::new()),
            search_composing: signal(false),
            font_picker_open: signal(false),
            syntax_picker_open: signal(false),
            syntax_preview: signal_with(None, SignalEquals::Never),
            page: signal(Page::Appearance),
            document: super::navigation::document::Document::new(),
            detail: signal(false),
            composing: signal(false),
            copy: Copy::new(),
            feedback: signal(Feedback::of(&selection)),
            selection: stored(selection),
            catalog: signal(None),
            syntax_resource_error: signal(None),
            font_catalog: signal(Err(String::new())),
            actions: signal_with(None, SignalEquals::Never),
            updates: signal_with(Default::default(), SignalEquals::Never),
            app_version: None,
            syntax: signal(SyntaxResourceState::default()),
            worker,
        };
        let page = panel.page;
        let active = panel.document.active;
        effect(move || page.set(active.get().page()));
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
                    all.locale.error.clone(),
                    all.syntax_light.error.clone(),
                    all.syntax_dark.error.clone(),
                ],
            );
            let mut messages = all.surface.clone().into_iter().collect::<Vec<_>>();
            for (category, title) in [
                (&all.appearance, T::SettingsAppearance),
                (&all.preset, T::SettingsThemeColors),
                (&all.fonts, T::SettingsFonts),
                (&all.shortcuts, T::SettingsShortcuts),
                (&all.materials, T::SettingsMaterial),
                (&all.locale, T::LocaleAccessibility),
                (&all.syntax_light, T::SyntaxLightTheme),
                (&all.syntax_dark, T::SyntaxDarkTheme),
            ] {
                if let Some(reason) = &category.error {
                    messages.push(untracked(|| {
                        copy.format(
                            T::SettingsPreferencesFailed,
                            &[("title", copy.text(title)), ("reason", reason.clone())],
                        )
                    }));
                }
            }
            (
                key,
                messages
                    .into_iter()
                    .map(|text| (text, octarium_ui_theme::design::FeedbackLevel::Error))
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
            use octarium_ui_theme::design::FeedbackLevel;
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
                    vec![untracked(|| copy.text(T::SettingsFontCatalogUnavailable))]
                }
                Ok(names) if names.is_empty() => {
                    vec![untracked(|| copy.text(T::SettingsFontCatalogUnavailable))]
                }
                _ => Vec::new(),
            };
            (
                value,
                messages
                    .into_iter()
                    .map(|text| (text, octarium_ui_theme::design::FeedbackLevel::Warning))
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
    pub fn shortcuts(&self) -> Memo<octarium_domain::settings::shortcuts::ShortcutPreferences> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.shortcuts.clone())
    }

    pub fn theme_preset(&self) -> Memo<ThemePreset> {
        let feedback = self.feedback;
        computed(move || feedback.get().preferences.theme_preset)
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
            let fallback = match target {
                FontTarget::File | FontTarget::Terminal => "monospace",
                FontTarget::Unified | FontTarget::Ui => "system-ui",
            };
            feedback
                .get()
                .preferences
                .fonts
                .resolve(target)
                .map_or_else(
                    || fallback.to_owned(),
                    |family| format!("{family}, {fallback}"),
                )
        })
    }
    /// Live terminal typography in points and relative line-height ticks.
    pub fn terminal_typography(
        &self,
    ) -> Memo<(u8, octarium_domain::settings::fonts::TerminalLineHeight)> {
        let feedback = self.feedback;
        computed(move || {
            let fonts = feedback.get().preferences.fonts;
            (
                fonts.terminal_size(octarium_ui_theme::design::typography::CODE.size as u8),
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
    pub fn client_preferences(&self) -> octarium_ui_surface::plugin::ClientPreferencesService {
        octarium_ui_surface::plugin::ClientPreferencesService {
            ui_font_family: self.font_family(FontTarget::Ui),
            resolved_ui_font_family: self.resolved_ui_font_family(),
            editor_font_family: self.font_family(FontTarget::File),
            mono_font_family: self.font_family(FontTarget::Terminal),
            mono_typography: self.terminal_typography(),
            shortcuts: self.shortcuts(),
        }
    }
    pub(super) fn choose_shortcuts(
        &self,
        patch: octarium_domain::settings::shortcuts::ShortcutPatch,
    ) {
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
        octarium_ui_component::button::labeled_button(
            octarium_ui_component::button::ButtonTone::Secondary,
            octarium_ui_component::button::ButtonSize::Default,
            "settings",
        )
        .disabled_style(move |s| {
            s.opacity(move || style::availability_opacity(unavailable_style(), 1.0))
        })
        .disabled(move || unavailable() || interaction_blocked.get())
        .accessibility_label(move || Some(copy.text(T::SettingsTitle).into()))
        .selected(move || open.get())
        .on_press(move || {
            if !blocked() && !interaction_blocked.get() {
                open.update(|open| *open = !*open);
            }
        })
        .child(text(move || copy.text(T::SettingsTitle)))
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
    pub fn title(&self) -> Memo<octarium_i18n::message::MessageId> {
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
    pub(super) fn reset_category(&self, category: Page) {
        match category {
            Page::Appearance => {
                self.choose(AppearancePreference::default());
                self.choose_preset(ThemePreset::default());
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
            Page::Shortcuts => self.choose_shortcuts(
                octarium_domain::settings::shortcuts::Shortcut::EDITABLE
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
        view()
            .flex_col()
            .child(octarium_ui_component::row::setting_row(
                move || copy.text(T::SettingsTheme),
                Some(move || copy.text(T::SettingsAppearanceHint)),
                view()
                    .flex_row()
                    .flex_wrap()
                    .w(px(dimension::SETTINGS_CHOICES))
                    .max_w(percentage(1.0))
                    .gap(px(10.0))
                    .style_when(
                        || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
                        |s| s.w_full(),
                    )
                    .child(self.option(AppearancePreference::Light, T::AppearanceLight))
                    .child(self.option(AppearancePreference::Dark, T::AppearanceDark))
                    .child(self.option(AppearancePreference::System, T::AppearanceSystem)),
            ))
    }
    fn option(&self, value: AppearancePreference, label: T) -> impl IntoElement {
        let feedback = self.feedback;
        let copy = self.copy;
        let choose = self.clone();
        let composing = self.interaction_blocked();
        style::selectable_card()
            .min_w(px(0.0))
            .bg(style::surface_fill(style::SurfaceRole::Card))
            .border_color(style::surface_edge(style::SurfaceRole::Card))
            .px(px(6.0))
            .py(px(6.0))
            .rounded(px(shape::CONTROL))
            .modern_type(style::typography::SETTINGS_ROW)
            .hover(|s| {
                s.bg(style::hover_surface())
                    .border_color(style::color(ColorRole::Muted))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || composing.get())
            .selected(move || feedback.get().preferences.appearance == value)
            .selected_style(|s| {
                s.bg(style::selection_surface())
                    .text_color(style::color(ColorRole::Text))
                    .border_color(style::color(ColorRole::Accent))
            })
            .accessibility_label(move || Some(copy.text(label).into()))
            .on_press(move || {
                if !composing.get() {
                    choose.choose(value);
                }
            })
            .child(
                view().flex_col().w_full().child(miniature(value)).child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(space::XS))
                        .child(text(move || copy.text(label)).flex_1().min_w(px(0.0)))
                        .child(
                            view()
                                .size(px(16.0))
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(style::color(ColorRole::Accent))
                                .style_when(
                                    move || feedback.get().preferences.appearance != value,
                                    |s| s.opacity(0.0),
                                )
                                .child(
                                    style::icon("check")
                                        .size(px(12.0))
                                        .text_color(style::color(ColorRole::OnAccent)),
                                ),
                        ),
                ),
            )
    }
}
fn fixed(role: ColorRole, dark: bool) -> AdaptiveColor {
    let pair = octarium_ui_theme::design::color(role);
    let value = if dark { pair.dark } else { pair.light };
    AdaptiveColor::rgb(value, value)
}
fn miniature(value: AppearancePreference) -> impl IntoElement {
    let pane = |dark| {
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .bg(fixed(ColorRole::Pane, dark))
            .child(
                view()
                    .w(percentage(0.25))
                    .h_full()
                    .bg(fixed(ColorRole::Shell, dark)),
            )
            .child(
                view()
                    .flex_col()
                    .flex_1()
                    .m(px(space::XS))
                    .gap(px(3.0))
                    .child(
                        view()
                            .h(px(4.0))
                            .rounded(px(shape::INLINE))
                            .bg(fixed(ColorRole::Raised, dark)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .rounded(px(shape::INLINE))
                            .bg(fixed(ColorRole::Chrome, dark))
                            .border(px(dimension::BORDER))
                            .border_color(fixed(ColorRole::Border, dark)),
                    ),
            )
    };
    view()
        .flex_row()
        .w_full()
        .h(px(dimension::SETTINGS_MODE_PREVIEW))
        .mb(px(space::SM))
        .rounded(px(shape::CONTROL))
        .overflow_hidden()
        .border(px(dimension::BORDER))
        .border_color(style::surface_border())
        .child(pane(value == AppearancePreference::Dark))
        .children((value == AppearancePreference::System).then(|| pane(true)))
}

#[cfg(test)]
mod tests;
