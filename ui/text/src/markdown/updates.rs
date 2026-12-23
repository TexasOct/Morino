//! Retained cumulative source and exact document-definition freshness.
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

use nsh_core::element::SharedString;
use octarium_sync::PoisonExt;

use super::{Definitions, document_plan};

pub struct DocumentUpdates {
    source: SharedString,
    pub(super) definitions: Definitions,
    pub definition_revision: u64,
    /// Contiguous top-level source ranges; native NSH owns mounted layout.
    pub chunks: Vec<Range<usize>>,
    #[cfg(test)]
    pub definition_parses: usize,
    #[cfg(test)]
    pub source_updates: usize,
}

pub struct Update {
    pub compared: bool,
    pub changed: bool,
}

impl DocumentUpdates {
    /// Prepare a source fragment with this document's complete definitions.
    pub fn fragment_with_definitions(&self, source: &str) -> String {
        super::fragment_with_definitions(source, &self.definitions)
    }

    pub fn source(&self) -> &SharedString {
        &self.source
    }

    pub fn new(source: SharedString) -> Self {
        let (definitions, chunks) = document_plan(&source);
        let definitions = Arc::new(Mutex::new(definitions));
        Self {
            definitions,
            source,
            definition_revision: 0,
            chunks,
            #[cfg(test)]
            definition_parses: 1,
            #[cfg(test)]
            source_updates: 0,
        }
    }

    pub fn update(&mut self, source: SharedString) -> Update {
        let compared = self.source.as_ptr() != source.as_ptr() || self.source.len() != source.len();
        let changed = compared && self.source != source;
        if changed {
            let (next, chunks) = document_plan(&source);
            self.chunks = chunks;
            let mut current = self.definitions.lock_or_recover();
            if *current != next {
                *current = next;
                self.definition_revision = self.definition_revision.wrapping_add(1);
            }
            #[cfg(test)]
            {
                self.definition_parses += 1;
                self.source_updates += 1;
            }
        }
        // Adopt equal bytes in a new allocation so later frames skip scanning.
        self.source = source;
        Update { compared, changed }
    }
}

#[cfg(test)]
mod tests {
    //! Toolkit-free semantic assertions retained from the original renderer tests.
    use std::sync::Arc;

    use ::markdown::mdast::Node;

    use super::*;

    #[test]
    fn stable_and_equal_buffers_skip_definition_work() {
        let source = SharedString::from("[中文][r]\r\n\r\n[r]: https://one.example\r\n");
        let mut updates = DocumentUpdates::new(source.clone());
        let identity = updates.definitions.clone();
        for _ in 0..8 {
            let update = updates.update(source.clone());
            assert!(!update.compared && !update.changed);
        }
        let equal = SharedString::from(source.to_string());
        assert_ne!(source.as_ptr(), equal.as_ptr());
        let update = updates.update(equal.clone());
        assert!(update.compared && !update.changed);
        assert!(!updates.update(equal.clone()).compared);
        assert_eq!(updates.source.as_ptr(), equal.as_ptr());
        assert_eq!(updates.definition_parses, 1);
        assert_eq!(updates.source_updates, 0);
        assert_eq!(updates.definition_revision, 0);
        assert!(Arc::ptr_eq(&identity, &updates.definitions));
    }

    #[test]
    fn cumulative_definitions_complete_change_and_retire_exactly() {
        let initial = "[中文][r]\r\n\r\n[r]: <https://one.example";
        let mut updates = DocumentUpdates::new(initial.into());
        let identity = updates.definitions.clone();
        assert_eq!(updates.definitions.lock().unwrap().values().count(), 0);
        let complete = format!("{initial}>\r\n");
        assert!(updates.update(complete.clone().into()).changed);
        let first = updates.definitions.lock().unwrap().clone();
        assert_eq!(first.values().next().unwrap(), "[r]: <https://one.example>");
        assert_eq!(updates.definition_revision, 1);
        let appended = format!("{complete}\r\nnew [中文][r]");
        updates.update(appended.clone().into());
        assert_eq!(*updates.definitions.lock().unwrap(), first);
        assert_eq!(updates.definition_revision, 1);
        let changed = appended.replace("one.example", "two.example");
        updates.update(changed.clone().into());
        assert_eq!(updates.definition_revision, 2);
        assert!(
            updates
                .definitions
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .contains("two.example")
        );
        updates.update("[中文][r]".into());
        assert_eq!(updates.definitions.lock().unwrap().values().count(), 0);
        assert_eq!(updates.definition_revision, 3);
        assert_eq!(updates.definition_parses, 5);
        assert!(Arc::ptr_eq(&identity, &updates.definitions));
    }

    #[test]
    fn complete_source_parser_sees_new_reference_nodes() {
        fn references(node: &Node) -> usize {
            usize::from(matches!(node, Node::LinkReference(_)))
                + node
                    .children()
                    .map_or(0, |children| children.iter().map(references).sum())
        }
        let initial = "[old][r]\n\n[r]: https://target.example\n\ncommitted paragraph";
        let mut updates = DocumentUpdates::new(initial.into());
        let append = "\n\nnew [中文][r]";
        let complete = format!("{initial}{append}");
        updates.update(complete.clone().into());
        assert_eq!(updates.source.as_ref(), complete);
        assert_eq!(
            references(
                &::markdown::to_mdast(&updates.source, &::markdown::ParseOptions::gfm()).unwrap()
            ),
            2
        );
        assert_eq!(
            references(&::markdown::to_mdast(append, &::markdown::ParseOptions::gfm()).unwrap()),
            0
        );
    }
}
