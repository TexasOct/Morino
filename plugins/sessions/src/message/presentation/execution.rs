//! Source-corresponding fences use adapter-supplied invocation evidence only.
use std::ops::Range;

pub(super) fn ranges(text: &str, evidence: &[String]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    let mut opening = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some((start, body_start, fence_len)) = opening {
            if trimmed.len() >= fence_len && trimmed.bytes().all(|byte| byte == b'`') {
                let body = text[body_start..offset].trim();
                if !body.is_empty() && evidence.iter().any(|source| source.trim() == body) {
                    let end = offset + line.len();
                    let whitespace = text[end..].len() - text[end..].trim_start().len();
                    ranges.push(start..end + whitespace);
                }
                opening = None;
            }
        } else {
            let fence_len = trimmed.bytes().take_while(|byte| *byte == b'`').count();
            if fence_len >= 3 && !trimmed[fence_len..].contains('`') {
                opening = Some((offset, offset + line.len(), fence_len));
            }
        }
        offset += line.len();
    }
    ranges
}

pub(super) fn summary(source: &str) -> String {
    super::tool_summary::bounded(
        source
            .lines()
            .skip(1)
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim(),
    )
}
