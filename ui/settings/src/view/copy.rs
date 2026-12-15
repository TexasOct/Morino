//! Reactive presentation adapter to the application's MessageId catalog.
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

use nsh_core::prelude::*;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::message::MessageId;
use octarium_i18n::{I18n, message::UiValue};

/// The callback reads the window's resolved locale reactively. Arguments are
/// backend diagnostics or values; MessageId remains the only copy authority.
pub type SettingsCopy = Rc<dyn Fn(MessageId, &[(&'static str, String)]) -> String>;

#[derive(Clone, Copy)]
pub(super) struct Copy(pub(super) Signal<SettingsCopy>);
impl Copy {
    pub(super) fn new() -> Self {
        let fallback = Fallback::default();
        Self(signal_with(
            Rc::new(move |id, args: &[(&'static str, String)]| fallback.format(id, args))
                as SettingsCopy,
            SignalEquals::Never,
        ))
    }

    pub(super) fn text(self, id: MessageId) -> String {
        self.format(id, &[])
    }

    pub(super) fn format(self, id: MessageId, args: &[(&'static str, String)]) -> String {
        self.0.get()(id, args)
    }
}

/// Most callers replace the default callback with the window's catalog before
/// rendering. Keep the standalone formatter lazy, including logger capture.
#[derive(Default)]
struct Fallback {
    catalog: OnceCell<RefCell<I18n>>,
}

impl Fallback {
    fn format(&self, id: MessageId, args: &[(&'static str, String)]) -> String {
        let catalog = self
            .catalog
            .get_or_init(|| RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let args = args
            .iter()
            .map(|(key, value)| (*key, UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        catalog.borrow_mut().tr(id, &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_does_not_construct_a_catalog_until_first_use_and_then_reuses_it() {
        let fallback = Fallback::default();
        assert!(fallback.catalog.get().is_none());
        assert_eq!(
            fallback.format(MessageId::LocaleTooltip, &[]),
            "Choose language"
        );
        let initial = fallback.catalog.get().unwrap().as_ptr();
        assert_eq!(
            fallback.format(MessageId::SettingsFontEntry, &[]),
            "Enter a family name"
        );
        assert_eq!(fallback.catalog.get().unwrap().as_ptr(), initial);
    }
}
