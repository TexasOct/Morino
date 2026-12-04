//! Generic JSON readability only, never source-schema interpretation.
//! Validation is separate from formatting: values parsed for validation are not
//! reserialized, so duplicate keys, member order and numeric/string lexemes stay
//! intact. Invalid/partial input has no derived view and remains original text.
use serde_json::Value;

pub(super) fn formatted(source: &str) -> Option<String> {
    serde_json::from_str::<Value>(source).ok()?;
    Some(format_valid(source))
}

pub(super) fn format_valid(source: &str) -> String {
    let compact = source.trim();
    let mut output = String::with_capacity(source.len());
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in compact.char_indices() {
        if quoted {
            output.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        match ch {
            '"' => {
                quoted = true;
                output.push(ch);
            }
            ch if ch.is_whitespace() => {}
            '{' | '[' => {
                output.push(ch);
                depth += 1;
                if !compact[index + ch.len_utf8()..]
                    .trim_start()
                    .starts_with(['}', ']'])
                {
                    output.push('\n');
                    output.push_str(&"  ".repeat(depth));
                }
            }
            '}' | ']' => {
                depth -= 1;
                if !output.trim_end().ends_with(['{', '[']) {
                    while output.ends_with(char::is_whitespace) {
                        output.pop();
                    }
                    output.push('\n');
                    output.push_str(&"  ".repeat(depth));
                }
                output.push(ch);
            }
            ',' => {
                output.push_str(",\n");
                output.push_str(&"  ".repeat(depth));
            }
            ':' => output.push_str(": "),
            _ => output.push(ch),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_preserves_lexemes_duplicates_unicode_and_member_order() {
        let source = r#"{ "id":9007199254740993,"id":-0,"decimal":1.00,"exponent":1e+05,"text":"a\\b\u4e2d😀","nested":[{},[],"a,:{}"] }"#;
        let view = formatted(source).unwrap();
        assert!(view.contains("9007199254740993"));
        assert!(view.contains("1.00"));
        assert!(view.contains("1e+05"));
        assert!(view.contains(r#""text": "a\\b\u4e2d😀""#));
        assert_eq!(view.matches("\"id\"").count(), 2);
        assert!(view.find("id").unwrap() < view.find("decimal").unwrap());
        assert_eq!(formatted(&view).as_deref(), Some(view.as_str()));
    }

    #[test]
    fn invalid_or_incomplete_text_never_gets_a_rewritten_view() {
        for source in ["{\"x\":", "[1,]", "before\n{\"x\":1}", "{\"x\":1e999}"] {
            assert_eq!(formatted(source), None);
        }
        assert_eq!(formatted("[{},[]]"), Some("[\n  {},\n  []\n]".into()));
    }
}
