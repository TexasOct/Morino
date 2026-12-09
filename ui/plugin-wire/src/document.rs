//! What a plugin outside the process draws.
//!
//! A plugin cannot hand the host a Rust element, so it describes one: a bounded
//! tree of primitives the host renders with its own components. The vocabulary
//! is deliberately small. Every node the host renders is one it already knows how
//! to lay out and to make accessible, which is what keeps a foreign plugin from
//! inventing a look the rest of the window does not share.
//!
//! The limits are part of the contract, not tuning: a document crosses a process
//! boundary and is rendered on every frame a tab is visible.

use serde::{Deserialize, Serialize};

/// Largest number of nodes in one document.
pub const MAX_DOCUMENT_NODES: usize = 64;

/// Deepest nesting of containers.
pub const MAX_DOCUMENT_DEPTH: usize = 6;

/// Largest text any one node may carry.
pub const MAX_DOCUMENT_TEXT_BYTES: usize = 512;

/// Largest action name a button may report.
pub const MAX_ACTION_BYTES: usize = 128;

/// What a plugin is asked to render.
///
/// Owned, so the question survives a process boundary; the facts name the frame
/// the drawing belongs to, and the extent is what the host will mount into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyRequest {
    /// The kind and key of the tab the body belongs to.
    pub kind: String,
    pub key: String,
    /// The frame's observation identity, so a plugin can answer from its own
    /// snapshot instead of a stale one.
    pub request: u64,
    /// The workspace the tab is open in, when the window has one.
    pub workspace: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// One plugin's rendering of a region.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub root: Node,
}

/// One node of a [`Document`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(default)]
    pub tone: Tone,
    #[serde(flatten)]
    pub primitive: Primitive,
}

/// The primitives v1 supports.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "primitive", rename_all = "snake_case")]
pub enum Primitive {
    Text {
        text: String,
    },
    Icon {
        name: String,
    },
    Button {
        label: String,
        action: String,
        #[serde(default)]
        enabled: bool,
    },
    Row {
        gap: u16,
        children: Vec<Node>,
    },
    Column {
        gap: u16,
        children: Vec<Node>,
    },
    Separator,
}

/// The emphasis a node is drawn with. The host owns what each tone looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Default,
    Muted,
    Danger,
}

/// What a button reports when it is pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action<'a> {
    pub action: &'a str,
    /// The path from the root to the pressed node, so the plugin can tell two
    /// buttons with one action apart.
    pub path: Vec<u16>,
}

/// Why a document was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentError {
    TooManyNodes {
        nodes: usize,
    },
    TooDeep {
        depth: usize,
    },
    TextTooLong {
        bytes: usize,
    },
    ActionTooLong {
        bytes: usize,
    },
    /// A button that can be pressed must name its action.
    EmptyAction,
    EmptyText,
}

impl Document {
    /// Check the limits. Called on anything a plugin sends.
    pub fn validate(&self) -> Result<(), DocumentError> {
        let mut budget = MAX_DOCUMENT_NODES;
        self.root.validate(1, &mut budget)
    }

    /// The first button with `action`, as a path from the root.
    pub fn find_action(&self, action: &str) -> Option<Vec<u16>> {
        fn walk(node: &Node, action: &str, path: &mut Vec<u16>) -> Option<Vec<u16>> {
            match &node.primitive {
                Primitive::Button { action: name, .. } if name == action => Some(path.clone()),
                Primitive::Row { children, .. } | Primitive::Column { children, .. } => {
                    for (index, child) in children.iter().enumerate() {
                        path.push(u16::try_from(index).ok()?);
                        if let Some(found) = walk(child, action, path) {
                            return Some(found);
                        }
                        path.pop();
                    }
                    None
                }
                _ => None,
            }
        }
        walk(&self.root, action, &mut Vec::new())
    }
}

impl Node {
    fn validate(&self, depth: usize, budget: &mut usize) -> Result<(), DocumentError> {
        *budget = budget.saturating_sub(1);
        if *budget == 0 {
            return Err(DocumentError::TooManyNodes {
                nodes: MAX_DOCUMENT_NODES,
            });
        }
        if depth > MAX_DOCUMENT_DEPTH {
            return Err(DocumentError::TooDeep { depth });
        }
        let text = |value: &str| {
            if value.is_empty() {
                return Err(DocumentError::EmptyText);
            }
            if value.len() > MAX_DOCUMENT_TEXT_BYTES {
                return Err(DocumentError::TextTooLong { bytes: value.len() });
            }
            Ok(())
        };
        match &self.primitive {
            Primitive::Text { text: value } => text(value),
            Primitive::Icon { name } => text(name),
            Primitive::Button { label, action, .. } => {
                text(label)?;
                if action.is_empty() {
                    return Err(DocumentError::EmptyAction);
                }
                if action.len() > MAX_ACTION_BYTES {
                    return Err(DocumentError::ActionTooLong {
                        bytes: action.len(),
                    });
                }
                Ok(())
            }
            Primitive::Row { children, .. } | Primitive::Column { children, .. } => {
                if *budget < children.len() {
                    return Err(DocumentError::TooManyNodes {
                        nodes: MAX_DOCUMENT_NODES - *budget + children.len(),
                    });
                }
                for child in children {
                    child.validate(depth + 1, budget)?;
                }
                Ok(())
            }
            Primitive::Separator => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(primitive: Primitive) -> Node {
        Node {
            tone: Tone::Default,
            primitive,
        }
    }

    fn text(value: &str) -> Node {
        node(Primitive::Text {
            text: value.to_owned(),
        })
    }

    #[test]
    fn a_small_document_round_trips() {
        let document = Document {
            root: node(Primitive::Column {
                gap: 4,
                children: vec![
                    text("Files"),
                    node(Primitive::Separator),
                    node(Primitive::Button {
                        label: "Refresh".into(),
                        action: "refresh".into(),
                        enabled: true,
                    }),
                ],
            }),
        };
        assert_eq!(document.validate(), Ok(()));
        let decoded: Document = serde_json::from_str(&serde_json::to_string(&document).unwrap())
            .expect("a document this crate wrote decodes");
        assert_eq!(decoded, document);
        assert_eq!(document.find_action("refresh"), Some(vec![2]));
        assert_eq!(document.find_action("close"), None);
    }

    #[test]
    fn a_document_over_the_node_budget_is_refused() {
        let children = (0..MAX_DOCUMENT_NODES).map(|_| text("x")).collect();
        let document = Document {
            root: node(Primitive::Row { gap: 0, children }),
        };
        assert!(matches!(
            document.validate(),
            Err(DocumentError::TooManyNodes { .. })
        ));
    }

    #[test]
    fn nesting_past_the_depth_limit_is_refused() {
        let mut root = text("leaf");
        for _ in 0..=MAX_DOCUMENT_DEPTH {
            root = node(Primitive::Row {
                gap: 0,
                children: vec![root],
            });
        }
        assert!(matches!(
            Document { root }.validate(),
            Err(DocumentError::TooDeep { .. })
        ));
    }

    #[test]
    fn oversized_text_and_actions_are_refused() {
        assert!(matches!(
            Document {
                root: text(&"x".repeat(MAX_DOCUMENT_TEXT_BYTES + 1))
            }
            .validate(),
            Err(DocumentError::TextTooLong { .. })
        ));
        assert_eq!(
            Document {
                root: node(Primitive::Button {
                    label: "Run".into(),
                    action: String::new(),
                    enabled: true,
                })
            }
            .validate(),
            Err(DocumentError::EmptyAction)
        );
        assert!(matches!(
            Document {
                root: node(Primitive::Button {
                    label: "Run".into(),
                    action: "a".repeat(MAX_ACTION_BYTES + 1),
                    enabled: true,
                })
            }
            .validate(),
            Err(DocumentError::ActionTooLong { .. })
        ));
    }

    #[test]
    fn an_unknown_primitive_fails_instead_of_rendering_nothing() {
        assert!(
            serde_json::from_str::<Document>(r#"{"root":{"primitive":"canvas"}}"#).is_err(),
            "a primitive the host does not know is refused, not skipped"
        );
        let tone: Document =
            serde_json::from_str(r#"{"root":{"primitive":"text","text":"x"}}"#).unwrap();
        assert_eq!(tone.root.tone, Tone::Default);
    }
}
