//! Source-byte heading destinations; native scrolling remains the host's.
use super::{Node, inline_label};

pub fn decode_fragment(fragment: &str) -> Option<String> {
    let mut bytes = fragment.bytes();
    let mut decoded = Vec::with_capacity(fragment.len());
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    let decoded = String::from_utf8(decoded).ok()?;
    (!decoded.chars().any(char::is_control)).then_some(decoded)
}

pub fn destinations(source: &str) -> std::collections::HashMap<String, usize> {
    fn collect(node: &Node, out: &mut std::collections::HashMap<String, usize>) {
        if let Node::Heading(_) = node {
            let slug = inline_label(node)
                .to_lowercase()
                .chars()
                .filter_map(|c| {
                    if c.is_whitespace() {
                        Some('-')
                    } else if c.is_alphanumeric() || c == '-' || c == '_' {
                        Some(c)
                    } else {
                        None
                    }
                })
                .collect::<String>();
            let mut key = slug.clone();
            let mut suffix = 0;
            while out.contains_key(&key) {
                suffix += 1;
                key = format!("{slug}-{suffix}");
            }
            if let Some(position) = node.position() {
                out.insert(key, position.start.offset);
            }
        }
        // These containers preserve heading offsets in the maintained list renderer.
        if matches!(node, Node::Root(_) | Node::List(_) | Node::ListItem(_))
            && let Some(children) = node.children()
        {
            for child in children {
                collect(child, out);
            }
        }
    }
    let mut out = std::collections::HashMap::new();
    if let Ok(root) = ::markdown::to_mdast(source, &::markdown::ParseOptions::gfm()) {
        collect(&root, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    //! Fragment decoding and heading destinations behind anchor jumps.
    use super::{decode_fragment, destinations};

    #[test]
    fn fragments_decode_once_with_strict_utf8_and_percent_validation() {
        assert_eq!(
            decode_fragment("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98").as_deref(),
            Some("中文-标题")
        );
        assert_eq!(decode_fragment("a+b").as_deref(), Some("a+b"));
        assert_eq!(decode_fragment("%2520").as_deref(), Some("%20"));
        for invalid in ["%", "%2", "%GG", "%FF", "%C0%AF", "%ED%A0%80", "%00", "%0A"] {
            assert_eq!(decode_fragment(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn list_heading_offsets_share_document_slug_order() {
        let source = "# 中文 标题\n\n- # 中文 标题\n  - ## Nested\n\n> # Quoted\n";
        let headings = destinations(source);
        assert_eq!(headings.len(), 3);
        assert_eq!(
            headings["中文-标题-1"],
            source.find("# 中文 标题\n  -").unwrap()
        );
        assert_eq!(headings["nested"], source.find("## Nested").unwrap());
        assert!(!headings.contains_key("quoted"));
    }

    #[test]
    fn heading_destinations_use_ast_labels_and_unique_document_offsets() {
        let source = "# Hello *world*!\n\n```md\n# fake\n```\n\n## Hello world!\n\n# 中文 标题\n";
        let headings = destinations(source);
        assert_eq!(headings.len(), 3);
        assert_eq!(headings["hello-world"], 0);
        assert_eq!(headings["hello-world-1"], source.find("## Hello").unwrap());
        assert_eq!(headings["中文-标题"], source.find("# 中文").unwrap());
    }
}
