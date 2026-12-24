//! Bounded unified-patch projection, independent of rendering and Git execution.
use std::{ops::Range, sync::Arc};

pub(crate) const ROW_LIMIT: usize = 2_000;
const EXPANDED_LIMIT: usize = 20_000;
const LINE_LIMIT: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Header,
    Context,
    Add,
    Delete,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub old: Option<u64>,
    pub new: Option<u64>,
    pub kind: Kind,
    pub text: String,
    pub inline: Vec<Range<usize>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Patch {
    pub rows: Vec<Arc<Row>>,
    pub limited: bool,
}

pub(crate) fn parse_hunks(patch: &str, expanded: bool) -> Patch {
    if !expanded && patch.lines().take(ROW_LIMIT + 1).count() > ROW_LIMIT {
        return Patch {
            limited: true,
            ..Patch::default()
        };
    }
    let mut rows = Vec::new();
    let mut cursors = None;
    let mut limited = false;
    for line in patch.split_terminator('\n') {
        if !expanded && line.len() > LINE_LIMIT {
            return Patch {
                limited: true,
                ..Patch::default()
            };
        }
        let (kind, old, new, content) = if let Some((old, new)) = header(line) {
            cursors = Some((old, new));
            (Kind::Header, None, None, line)
        } else if let Some((old, new)) = cursors.as_mut() {
            match line.as_bytes().first() {
                Some(b' ') if old.left > 0 && new.left > 0 => (
                    Kind::Context,
                    Some(old.take()),
                    Some(new.take()),
                    &line[1..],
                ),
                Some(b'+') if new.left > 0 => (Kind::Add, None, Some(new.take()), &line[1..]),
                Some(b'-') if old.left > 0 => (Kind::Delete, Some(old.take()), None, &line[1..]),
                Some(b'\\') => (Kind::Note, None, None, line),
                _ => {
                    cursors = None;
                    continue;
                }
            }
        } else {
            continue;
        };
        if rows.len() == EXPANDED_LIMIT {
            limited = true;
            break;
        }
        let end = content.floor_char_boundary(LINE_LIMIT);
        let text = if content.len() > end {
            limited = true;
            format!("{}…", &content[..end])
        } else {
            content.to_owned()
        };
        rows.push(Row {
            old,
            new,
            kind,
            text,
            inline: vec![],
        });
    }
    let mut index = 0;
    while index < rows.len() {
        let start = index;
        while rows.get(index).is_some_and(|row| row.kind == Kind::Delete) {
            index += 1;
        }
        let add = index;
        while rows.get(index).is_some_and(|row| row.kind == Kind::Add) {
            index += 1;
        }
        for offset in 0..(add - start).min(index - add) {
            let (old, new) = rows.split_at_mut(add);
            let (a, b) = compute_inline_diff(&old[start + offset].text, &new[offset].text);
            old[start + offset].inline = a;
            new[offset].inline = b;
        }
        if index == start {
            index += 1;
        }
    }
    Patch {
        rows: rows.into_iter().map(Arc::new).collect(),
        limited,
    }
}

struct Cursor {
    number: u64,
    left: u64,
}

impl Cursor {
    fn take(&mut self) -> u64 {
        self.left -= 1;
        let number = self.number;
        self.number = number.saturating_add(1);
        number
    }
}

fn header(line: &str) -> Option<(Cursor, Cursor)> {
    fn cursor(range: &str) -> Option<Cursor> {
        let (number, left) = range.split_once(',').unwrap_or((range, "1"));
        Some(Cursor {
            number: number.parse().ok()?,
            left: left.parse().ok()?,
        })
    }
    let mut fields = line.strip_prefix("@@ ")?.split_ascii_whitespace();
    let old = cursor(fields.next()?.strip_prefix('-')?)?;
    let new = cursor(fields.next()?.strip_prefix('+')?)?;
    (fields.next()? == "@@").then_some((old, new))
}

/// Token LCS yields UTF-8 byte ranges; bound its matrix independently of the
/// file size so pathological long or punctuation-heavy lines remain cheap.
pub(crate) fn compute_inline_diff(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len().max(new.len()) >= LINE_LIMIT || old == new {
        return (vec![], vec![]);
    }
    let a = tokens(old);
    let b = tokens(new);
    let stride = b.len() + 1;
    if (a.len() + 1) * stride > 1_024 {
        return (vec![], vec![]);
    }
    let matches = |i: usize, j: usize| old[a[i].clone()] == new[b[j].clone()];
    let mut lcs = vec![0u16; (a.len() + 1) * stride];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * stride + j] = if matches(i, j) {
                1 + lcs[(i + 1) * stride + j + 1]
            } else {
                lcs[(i + 1) * stride + j].max(lcs[i * stride + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let (mut removed, mut added) = (vec![], vec![]);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && matches(i, j) {
            i += 1;
            j += 1;
        } else if i < a.len()
            && (j == b.len() || lcs[(i + 1) * stride + j] >= lcs[i * stride + j + 1])
        {
            append(&mut removed, &a[i]);
            i += 1;
        } else {
            append(&mut added, &b[j]);
            j += 1;
        }
    }
    (removed, added)
}

fn append(ranges: &mut Vec<Range<usize>>, token: &Range<usize>) {
    if let Some(last) = ranges.last_mut()
        && last.end == token.start
    {
        last.end = token.end;
    } else {
        ranges.push(token.clone());
    }
}

fn tokens(value: &str) -> Vec<Range<usize>> {
    let mut previous = None;
    let mut result = Vec::new();
    for (index, ch) in value.char_indices() {
        let class = if ch.is_alphanumeric() || ch == '_' {
            Some(true)
        } else if ch.is_whitespace() {
            Some(false)
        } else {
            None
        };
        let token = index..index + ch.len_utf8();
        if class.is_some() && class == previous {
            append(&mut result, &token);
        } else {
            result.push(token);
        }
        previous = class;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_numbers_insertion_replacement_and_no_final_newline() {
        let patch = parse_hunks(
            "--- a/x\n+++ b/x\n@@ -0,0 +1 @@\n+one\n@@ -5,2 +6,2 @@ f\n ctx\n-foo 红 x\n+foo 蓝 x\n\\ No newline at end of file\n",
            false,
        );
        let nums = patch
            .rows
            .iter()
            .map(|r| (r.kind, r.old, r.new))
            .collect::<Vec<_>>();
        assert_eq!(
            nums,
            [
                (Kind::Header, None, None),
                (Kind::Add, None, Some(1)),
                (Kind::Header, None, None),
                (Kind::Context, Some(5), Some(6)),
                (Kind::Delete, Some(6), None),
                (Kind::Add, None, Some(7)),
                (Kind::Note, None, None)
            ]
        );
        assert_eq!(&patch.rows[4].text[patch.rows[4].inline[0].clone()], "红");
    }

    #[test]
    fn hunk_counts_exclude_file_headers_and_keep_final_newline_note() {
        let patch = parse_hunks(
            "@@ -4 +3,0 @@\n-gone\n\\ No newline at end of file\n--- a/y\n+++ b/y\n@@ -0,0 +1 @@\n+new\n",
            false,
        );
        assert_eq!(patch.rows.len(), 5);
        assert_eq!((patch.rows[1].old, patch.rows[1].new), (Some(4), None));
        assert_eq!(patch.rows[2].kind, Kind::Note);
        assert_eq!((patch.rows[4].old, patch.rows[4].new), (None, Some(1)));
    }

    #[test]
    fn row_cap_only_reports_truncation_when_a_row_is_omitted() {
        let patch = format!(
            "@@ -0,0 +1,{} @@\n{}diff --git a/y b/y\n",
            EXPANDED_LIMIT - 1,
            "+a\n".repeat(EXPANDED_LIMIT - 1)
        );
        assert!(parse_hunks(&patch, false).limited);
        let exact = parse_hunks(&patch, true);
        assert_eq!(exact.rows.len(), EXPANDED_LIMIT);
        assert!(!exact.limited);
        let more = parse_hunks(&(patch + "@@ -0,0 +1 @@\n+next\n"), true);
        assert_eq!(more.rows.len(), EXPANDED_LIMIT);
        assert!(more.limited);
    }

    #[test]
    fn inline_lcs_keeps_unchanged_words_between_edits() {
        let (a, b) = compute_inline_diff("red x cat", "blue x dog");
        assert_eq!(a, [0..3, 6..9]);
        assert_eq!(b, [0..4, 7..10]);
    }

    #[test]
    fn oversized_line_requires_opt_in_and_preserves_utf8() {
        let input = format!("@@ -0,0 +1 @@\n+{}", "界".repeat(LINE_LIMIT));
        let safe = parse_hunks(&input, false);
        assert!(safe.limited && safe.rows.is_empty());
        let expanded = parse_hunks(&input, true);
        assert!(expanded.limited && expanded.rows[1].text.ends_with('…'));
        assert!(expanded.rows[1].inline.is_empty());
    }
}
