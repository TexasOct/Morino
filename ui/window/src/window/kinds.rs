//! The window's registered tab kinds.
//!
//! Registration order is evaluation order: the host walks kinds in the order
//! they were registered when it resolves a primary tab or collects close
//! summaries. Nothing here names a feature or a concrete kind.
use super::tab::TabKind;

/// Every tab kind the window knows, in registration order.
#[derive(Default)]
pub struct TabRegistry {
    kinds: Vec<Box<dyn TabKind>>,
}

impl TabRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, kind: Box<dyn TabKind>) {
        self.kinds.push(kind);
    }

    pub fn get(&self, kind: &str) -> Option<&dyn TabKind> {
        self.kinds
            .iter()
            .map(Box::as_ref)
            .find(|known| known.id() == kind)
    }

    pub fn iter(&self) -> impl Iterator<Item = &dyn TabKind> + '_ {
        self.kinds.iter().map(Box::as_ref)
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pane::PaneItem,
        window::tab::{Tab, TabHost},
    };

    struct Kind(&'static str);

    impl TabKind for Kind {
        fn id(&self) -> &'static str {
            self.0
        }

        fn tab<'a>(
            &self,
            _host: &dyn TabHost,
            _item: &'a PaneItem,
            _status: Option<nsh_core::prelude::Memo<octarium_ui_theme::style::StatusLight>>,
            _copy: Option<crate::dock::tabs::DockCopy>,
        ) -> Option<Box<dyn Tab + 'a>> {
            None
        }

        fn requires_backend(&self) -> bool {
            self.0 != "local"
        }

        fn pre_close(&self, _host: &dyn TabHost, _item: &PaneItem) -> bool {
            self.0 == "local"
        }
    }

    #[test]
    fn kinds_are_found_by_id_and_iterated_in_registration_order() {
        let mut registry = TabRegistry::new();
        assert!(registry.is_empty());
        registry.register(Box::new(Kind("one")));
        registry.register(Box::new(Kind("local")));
        registry.register(Box::new(Kind("two")));

        assert_eq!(registry.get("local").map(|kind| kind.id()), Some("local"));
        assert!(registry.get("absent").is_none());
        assert!(
            registry
                .get("local")
                .is_some_and(|kind| !kind.requires_backend())
        );
        let ids: Vec<_> = registry.iter().map(|kind| kind.id()).collect();
        assert_eq!(ids, ["one", "local", "two"]);
    }
}
