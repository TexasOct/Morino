//! Live, agent-advertised session controls. IDs and values are opaque and are
//! never launch preferences or inferred from labels/categories.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOptionKind {
    #[default]
    Select,
    Boolean,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SessionOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current: String,
    pub choices: Vec<SessionOptionChoice>,
    pub kind: SessionOptionKind,
}

impl SessionOption {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        current: impl Into<String>,
        choices: Vec<SessionOptionChoice>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            category: None,
            current: current.into(),
            choices,
            kind: SessionOptionKind::Select,
        }
    }

    /// Boolean values use canonical opaque values; clients localize their labels.
    pub fn boolean(id: impl Into<String>, label: impl Into<String>, current: bool) -> Self {
        let mut option = Self::new(
            id,
            label,
            current.to_string(),
            vec![
                SessionOptionChoice::new("true", "true"),
                SessionOptionChoice::new("false", "false"),
            ],
        );
        option.kind = SessionOptionKind::Boolean;
        option
    }

    pub fn with_details(mut self, description: Option<String>, category: Option<String>) -> Self {
        self.description = description;
        self.category = category;
        self
    }

    pub fn accepts(&self, value: &str) -> bool {
        self.choices.iter().any(|choice| choice.value == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SessionOptionChoice {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub group: Option<String>,
}

impl SessionOptionChoice {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: None,
            group: None,
        }
    }

    pub fn with_details(mut self, description: Option<String>, group: Option<String>) -> Self {
        self.description = description;
        self.group = group;
        self
    }
}

/// One advertised choice, validated against the inventory captured with the
/// caller's runtime lease and revision before any effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SessionOptionChange {
    pub id: String,
    pub value: String,
}

impl SessionOptionChange {
    pub fn new(id: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            value: value.into(),
        }
    }
}
