//! Layout-only summaries. Agent adapters own tool names and argument semantics.
use octarium_domain::session::tool::{ToolCategory, ToolPresentation};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ToolSummary {
    pub category: ToolCategory,
    pub target: Option<String>,
    pub preview: String,
}

pub fn bounded(text: &str) -> String {
    let visible = octarium_ui_text::ansi::visible_text(text);
    let normalized = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let prefix: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

pub fn presentation(facts: Option<&ToolPresentation>) -> ToolSummary {
    facts
        .map(|facts| ToolSummary {
            category: facts.category,
            target: facts.target.clone(),
            preview: bounded(&facts.preview),
        })
        .unwrap_or_default()
}

pub(crate) fn value_preview(value: &Value) -> String {
    fn collect(value: &Value, parts: &mut Vec<String>) {
        match value {
            Value::String(text) if !text.trim().is_empty() => parts.push(text.clone()),
            Value::Number(_) | Value::Bool(_) => parts.push(value.to_string()),
            Value::Object(map) => {
                for value in map.values() {
                    collect(value, parts);
                }
            }
            Value::Array(values) => {
                for value in values {
                    collect(value, parts);
                }
            }
            _ => {}
        }
    }
    let mut parts = Vec::new();
    collect(value, &mut parts);
    bounded(&parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::tool::{ToolCategory, ToolPresentation};

    use super::{bounded, presentation};

    #[test]
    fn source_owned_facts_keep_category_and_target_without_interpreting_names() {
        let mut facts = ToolPresentation::default();
        facts.category = ToolCategory::Read;
        facts.target = Some("/repo/src/main.rs".into());
        facts.preview = "12".into();
        let header = presentation(Some(&facts));
        assert_eq!(header.category, ToolCategory::Read);
        assert_eq!(header.target, facts.target);
        assert_eq!(header.preview, "12");
        assert_eq!(presentation(None).category, ToolCategory::Generic);
        assert!(presentation(None).target.is_none());
    }

    #[test]
    fn arbitrary_agent_facts_support_commands_and_multiple_targets() {
        let mut command = ToolPresentation::default();
        command.category = ToolCategory::Execute;
        command.preview = "printf '文'".into();
        assert_eq!(presentation(Some(&command)).preview, "printf '文'");
        let mut files = ToolPresentation::default();
        files.category = ToolCategory::Edit;
        files.target = Some("a.rs, b.rs".into());
        let summary = presentation(Some(&files));
        assert_eq!(summary.target.as_deref(), Some("a.rs, b.rs"));
        assert!(summary.preview.is_empty());
    }

    #[test]
    fn summaries_preserve_punctuation_and_unicode() {
        assert_eq!(
            bounded("  [done]  \"quoted\"\n\tvalue"),
            "[done] \"quoted\" value"
        );
        assert_eq!(bounded(&"界".repeat(61)), format!("{}…", "界".repeat(60)));
    }

    #[test]
    fn ansi_summaries_clean_before_truncating_and_preserve_literal_brackets() {
        let source = format!("\x1b[2m\x1b[31m{}\x1b[0m", "界".repeat(61));
        assert_eq!(bounded(&source), format!("{}…", "界".repeat(60)));
        assert_eq!(
            bounded("\x1b]52;c;secret\x07\x1b[31mERROR\x1b[0m\n detail"),
            "ERROR detail"
        );
        assert_eq!(bounded(r"[31m literal \x1b[0m"), r"[31m literal \x1b[0m");
        let mut facts = ToolPresentation::default();
        facts.preview = "\x1b[32mok\x1b[0m".into();
        assert_eq!(presentation(Some(&facts)).preview, "ok");
        assert_eq!(facts.preview, "\x1b[32mok\x1b[0m");
    }
}
