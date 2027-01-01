//! Frontend preference selection and correlated save feedback. The background
//! writer is [`crate::preferences`]; this owner never performs storage IO.
//!
//! Every category keeps its own submission counter, admitted revision and
//! feedback, so one category's write cannot clear or overwrite another's.
use morino_domain::settings::{
    appearance::{AppearancePreference, ThemeIntensity, ThemePreset},
    fonts::FontTarget,
    locale::LocalePreference,
    material::MaterialIntensity,
    notifications::NotificationPreferences,
    shortcuts::ShortcutPatch,
    syntax::SyntaxThemePatch,
};

use crate::{
    SettingsIntent, SettingsPreferences, SettingsState,
    preferences::{Category, Preferences, Update},
};

#[derive(Default)]
struct Custody {
    submission: u64,
    admitted: Option<u64>,
    unsaved: bool,
    error: Option<String>,
    /// Highest revision this category has evidence was persisted. A later
    /// revision covers every earlier patch, so an older failure cannot regress it.
    last_durable: Option<u64>,
    /// An explicit Flush was admitted and its receipt is still outstanding.
    flushing: bool,
}

/// One category's visible result. Categories never share unsaved state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CategoryFeedback {
    pub unsaved: bool,
    pub error: Option<String>,
    /// An explicit Flush is outstanding, so Retry must not submit another.
    pub flushing: bool,
}

#[derive(Default)]
pub struct Selection {
    pub state: SettingsState,
    /// Local projection is usable, but grants no online write authority.
    pub local_loaded: bool,
    /// The registry-validated store is ready to accept writes.
    pub loaded: bool,
    appearance: Custody,
    preset: Custody,
    locale: Custody,
    fonts: Custody,
    shortcuts: Custody,
    shortcut_patch: ShortcutPatch,
    materials: Custody,
    notifications: Custody,
    syntax_light: Custody,
    syntax_dark: Custody,
}

impl Selection {
    fn custody(&mut self, category: Category) -> &mut Custody {
        match category {
            Category::Appearance => &mut self.appearance,
            Category::Preset => &mut self.preset,
            Category::Locale => &mut self.locale,
            Category::Fonts => &mut self.fonts,
            Category::Shortcuts => &mut self.shortcuts,
            Category::Materials => &mut self.materials,
            Category::Notifications => &mut self.notifications,
            Category::SyntaxLight => &mut self.syntax_light,
            Category::SyntaxDark => &mut self.syntax_dark,
        }
    }

    fn checked(&self, category: Category) -> &Custody {
        match category {
            Category::Appearance => &self.appearance,
            Category::Preset => &self.preset,
            Category::Locale => &self.locale,
            Category::Fonts => &self.fonts,
            Category::Shortcuts => &self.shortcuts,
            Category::Materials => &self.materials,
            Category::Notifications => &self.notifications,
            Category::SyntaxLight => &self.syntax_light,
            Category::SyntaxDark => &self.syntax_dark,
        }
    }

    /// Only this category's own result. Surface failures are reported once, by
    /// [`Self::surface_error`], never as a category's error.
    pub fn feedback(&self, category: Category) -> CategoryFeedback {
        let custody = self.checked(category);
        CategoryFeedback {
            unsaved: custody.unsaved,
            error: custody.error.clone(),
            flushing: custody.flushing,
        }
    }

    /// Worker bootstrap / validated-document failure: one surface message, not a
    /// category result.
    pub fn surface_error(&self) -> Option<String> {
        self.state.error.clone()
    }

    pub fn select(&mut self, value: AppearancePreference, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::Appearance(value), worker);
    }

    pub fn select_preset(&mut self, value: ThemePreset, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::ThemePreset(value), worker);
    }

    pub fn select_theme_intensity(&mut self, value: ThemeIntensity, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::ThemeIntensity(value), worker);
    }

    pub fn select_locale(&mut self, value: LocalePreference, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::Locale(value), worker);
    }

    pub fn select_font(
        &mut self,
        target: FontTarget,
        family: Option<String>,
        worker: Option<&Preferences>,
    ) {
        self.submit(SettingsIntent::Font(target, family), worker);
    }

    pub fn select_material_enabled(&mut self, enabled: bool, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::MaterialEnabled(enabled), worker);
    }

    pub fn select_font_size(
        &mut self,
        target: FontTarget,
        size: Option<u8>,
        worker: Option<&Preferences>,
    ) {
        self.submit(SettingsIntent::FontSize(target, size), worker);
    }

    pub fn select_material_intensity(
        &mut self,
        intensity: MaterialIntensity,
        worker: Option<&Preferences>,
    ) {
        self.submit(SettingsIntent::MaterialIntensity(intensity), worker);
    }

    pub fn reset_materials(&mut self, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::ResetMaterials, worker);
    }

    pub fn select_notifications(
        &mut self,
        notifications: NotificationPreferences,
        worker: Option<&Preferences>,
    ) {
        self.submit(SettingsIntent::Notifications(notifications), worker);
    }

    pub fn reset_notifications(&mut self, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::ResetNotifications, worker);
    }

    pub fn reset_fonts(&mut self, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::ResetFonts, worker);
    }

    pub fn select_syntax_theme(
        &mut self,
        dark: bool,
        id: Option<String>,
        worker: Option<&Preferences>,
    ) {
        self.submit(SettingsIntent::SyntaxTheme { dark, id }, worker);
    }

    pub fn select_shortcuts(&mut self, patch: ShortcutPatch, worker: Option<&Preferences>) {
        self.submit(SettingsIntent::Shortcuts(patch), worker);
    }

    fn submit(&mut self, intent: SettingsIntent, worker: Option<&Preferences>) {
        let category = category_of(&intent);
        let Some(submission) = self.checked(category).submission.checked_add(1) else {
            self.fail(category, "Preference submission sequence exhausted".into());
            return;
        };
        let Some(change) = self.state.select(intent) else {
            if !self.state.is_closing()
                && let Some(refusal) = refusal(category)
            {
                self.fail(category, refusal.into());
            }
            return;
        };
        if let SettingsIntent::Shortcuts(patch) = change.intent {
            self.shortcut_patch.extend(patch);
        }
        let custody = self.custody(category);
        custody.submission = submission;
        custody.unsaved = true;
        custody.error = None;
        // A newer choice owns the category: a receipt for the older submission is
        // stale and must not keep this one out of Retry.
        custody.flushing = false;
        if self.loaded {
            self.schedule(category, worker);
        }
    }

    fn schedule(&mut self, category: Category, worker: Option<&Preferences>) {
        let submission = self.checked(category).submission;
        let result = worker
            .ok_or_else(|| "Preference worker is unavailable".to_owned())
            .and_then(|worker| match category {
                Category::Appearance | Category::Preset | Category::Locale => {
                    worker.save(category, submission, self.state.preferences())
                }
                Category::Materials => {
                    worker.save_materials(submission, self.state.preferences().materials)
                }
                Category::Notifications => {
                    worker.save_notifications(submission, self.state.preferences().notifications)
                }
                Category::Shortcuts => {
                    worker.save_shortcuts(submission, self.shortcut_patch.clone())
                }
                Category::Fonts => {
                    worker.save_fonts(submission, self.state.preferences().fonts.clone())
                }
                Category::SyntaxLight | Category::SyntaxDark => {
                    let syntax = &self.state.preferences().syntax;
                    let patch = if category == Category::SyntaxDark {
                        SyntaxThemePatch::Dark(syntax.dark.clone())
                    } else {
                        SyntaxThemePatch::Light(syntax.light.clone())
                    };
                    worker.save_syntax_theme(category, submission, patch)
                }
            });
        match result {
            Ok(()) => {
                self.custody(category).admitted = Some(submission);
                self.clear_error(category);
            }
            Err(error) => self.fail(category, error),
        }
    }

    /// A refused Save has no retained writer payload; retry that exact choice.
    /// An admitted failed write instead retries the original revision by Flush.
    pub fn retry(&mut self, category: Category, worker: Option<&Preferences>) {
        if !self.loaded || self.state.is_closing() {
            return;
        }
        let custody = self.checked(category);
        if !custody.unsaved {
            return;
        }
        if custody.flushing {
            // A receipt for this exact flush is already outstanding.
            return;
        }
        if custody.admitted == Some(custody.submission) {
            let submission = custody.submission;
            match worker
                .ok_or_else(|| "Preference worker is unavailable".to_owned())
                .and_then(|worker| worker.flush(category, submission))
            {
                Ok(()) => self.custody(category).flushing = true,
                Err(error) => self.fail(category, error),
            }
        } else {
            self.schedule(category, worker);
        }
    }

    pub fn apply(&mut self, update: Update, worker: Option<&Preferences>) {
        match update {
            Update::LocalLoaded(result) => {
                match result {
                    Ok(local) => self.state.adopt(local),
                    Err(error) => self.state.save_failed(error),
                }
                self.local_loaded = true;
            }
            Update::Loaded(loaded) => self.adopt_online(loaded, false, worker),
            Update::Recovered(loaded) => self.adopt_online(loaded, true, worker),
            Update::Saved {
                category,
                submission,
                revision,
                result,
            } => match result {
                Ok(()) => {
                    self.raise_durable(category, revision);
                    if self.checked(category).submission == submission {
                        self.custody(category).unsaved = false;
                        self.clear_error(category);
                    }
                }
                // A failure below the durable watermark describes a revision that a
                // newer persist already covered; it must not regress this category.
                Err(_) if self.stale_failure(category, revision) => {}
                Err(error) => {
                    if self.checked(category).submission == submission {
                        self.fail(category, error);
                    }
                }
            },
            Update::Rejected {
                category,
                submission,
                error,
            } => {
                if self.checked(category).submission == submission {
                    // The writer refused this payload, so no admitted revision of it
                    // survives for Flush to retry.
                    self.custody(category).admitted = None;
                    self.fail(category, error);
                }
            }
            Update::Flushed {
                category,
                submission,
                revision,
                result,
            } => {
                if self.checked(category).submission != submission {
                    // Superseded request: its receipt neither releases nor fails the
                    // newer choice.
                    return;
                }
                self.custody(category).flushing = false;
                match result {
                    Ok(()) => {
                        if let Some(revision) = revision {
                            self.raise_durable(category, revision);
                        }
                        self.custody(category).unsaved = false;
                        self.clear_error(category);
                    }
                    // Refused before it began: nothing was written, the value stays
                    // dirty so Retry can try again.
                    Err(_) if revision.is_none() => {}
                    // A newer persist already covered the revision this flush failed
                    // to reach, so the failure is stale.
                    Err(_)
                        if revision
                            .is_some_and(|revision| self.stale_failure(category, revision)) => {}
                    Err(error) => self.fail(category, error),
                }
            }
            Update::Error(error) => self.state.save_failed(error),
        }
    }

    fn adopt_online(
        &mut self,
        loaded: SettingsPreferences,
        clear_surface_error: bool,
        worker: Option<&Preferences>,
    ) {
        if clear_surface_error {
            self.state.clear_error();
        }
        self.state.adopt(loaded);
        self.loaded = true;
        // Early explicit choices, including an explicit reset, win over the
        // late validated snapshot: only the still-dirty categories resubmit.
        for category in Category::ALL {
            if self.checked(category).unsaved {
                self.schedule(category, worker);
            }
        }
    }

    fn raise_durable(&mut self, category: Category, revision: u64) {
        let custody = self.custody(category);
        if custody
            .last_durable
            .is_none_or(|durable| revision > durable)
        {
            custody.last_durable = Some(revision);
        }
    }

    /// True when a newer persist already covers this revision's patch.
    fn stale_failure(&self, category: Category, revision: u64) -> bool {
        self.checked(category)
            .last_durable
            .is_some_and(|durable| durable >= revision)
    }

    fn fail(&mut self, category: Category, error: String) {
        self.custody(category).error = Some(error);
    }

    fn clear_error(&mut self, category: Category) {
        self.custody(category).error = None;
    }
}

fn category_of(intent: &SettingsIntent) -> Category {
    match intent {
        SettingsIntent::Appearance(_) => Category::Appearance,
        SettingsIntent::ThemePreset(_) | SettingsIntent::ThemeIntensity(_) => Category::Preset,
        SettingsIntent::MaterialEnabled(_)
        | SettingsIntent::MaterialIntensity(_)
        | SettingsIntent::ResetMaterials => Category::Materials,
        SettingsIntent::Notifications(_) | SettingsIntent::ResetNotifications => {
            Category::Notifications
        }
        SettingsIntent::Font(..) | SettingsIntent::FontSize(..) | SettingsIntent::ResetFonts => {
            Category::Fonts
        }
        SettingsIntent::Shortcuts(_) => Category::Shortcuts,
        SettingsIntent::Locale(_) => Category::Locale,
        SettingsIntent::SyntaxTheme { dark: true, .. } => Category::SyntaxDark,
        SettingsIntent::SyntaxTheme { dark: false, .. } => Category::SyntaxLight,
    }
}

/// Only these categories can refuse a value; the others accept every typed
/// choice, so a refusal there would be an invented message.
fn refusal(category: Category) -> Option<&'static str> {
    match category {
        Category::Fonts => {
            Some("Enter a font family of at most 256 bytes without control characters.")
        }
        Category::SyntaxLight | Category::SyntaxDark => {
            Some("A theme ID must be at most 4096 bytes without control characters.")
        }
        Category::Shortcuts => Some("Invalid or conflicting shortcut"),
        Category::Appearance
        | Category::Preset
        | Category::Locale
        | Category::Materials
        | Category::Notifications => None,
    }
}
