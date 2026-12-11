//! The window actions a feature may request.
//!
//! A feature never receives the window. When it needs the window to do
//! something, it calls this narrow port; when it needs another feature, it uses
//! the event bus instead.

use crate::dock::tiling::LeafId;

use super::TabItem;

/// Window actions a plugin may take while a window calls it.
pub trait WindowCommands {
    /// Make one tab the selected destination of its leaf.
    fn select(&self, item: &TabItem);
    /// Put a tab in a leaf, or in the active leaf when `leaf` is `None`.
    fn place(&self, item: TabItem, leaf: Option<LeafId>);
    /// Expand the leaf, or restore it when it is already maximized.
    fn toggle_maximized(&self, leaf: LeafId);
    /// Ask the window to close one tab.
    fn request_close(&self, item: &TabItem);
    /// Admit the native host one restored tab needs.
    fn restore_host(&self, item: &TabItem);

    /// Bring one leaf's content to the front.
    fn activate(&self, leaf: LeafId) {
        let _ = leaf;
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use octarium_ui_plugin_wire::KindId;

    use super::*;
    use crate::plugin::TabKey;

    #[derive(Default)]
    struct Recorder {
        calls: RefCell<Vec<String>>,
    }

    impl WindowCommands for Recorder {
        fn select(&self, item: &TabItem) {
            self.calls
                .borrow_mut()
                .push(format!("select {}", item.key.key));
        }

        fn place(&self, item: TabItem, leaf: Option<LeafId>) {
            self.calls
                .borrow_mut()
                .push(format!("place {} {leaf:?}", item.key.key));
        }

        fn toggle_maximized(&self, leaf: LeafId) {
            self.calls.borrow_mut().push(format!("maximize {}", leaf.0));
        }

        fn request_close(&self, item: &TabItem) {
            self.calls
                .borrow_mut()
                .push(format!("close {}", item.key.key));
        }

        fn restore_host(&self, item: &TabItem) {
            self.calls
                .borrow_mut()
                .push(format!("restore {}", item.key.key));
        }
    }

    #[test]
    fn a_feature_requests_window_actions_through_the_port() {
        let item = TabItem::bare(TabKey::new(KindId::from_static("demo"), "one"));
        let recorder = Rc::new(Recorder::default());
        let commands: Rc<dyn WindowCommands> = recorder.clone();
        commands.select(&item);
        commands.place(item.clone(), Some(LeafId(2)));
        commands.toggle_maximized(LeafId(2));
        commands.request_close(&item);
        commands.restore_host(&item);
        assert_eq!(
            *recorder.calls.borrow(),
            [
                "select one",
                "place one Some(LeafId(2))",
                "maximize 2",
                "close one",
                "restore one",
            ]
        );
    }
}
