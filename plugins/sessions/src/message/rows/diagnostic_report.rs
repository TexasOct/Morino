//! Presentation-only folding of Node's fatal EventEmitter report. Stderr
//! arrives as physical lines; canonical rows and operation counts stay intact.
use std::{sync::Arc, time::Instant};

use morino_domain::DiagnosticOrigin;
use morino_ui_text::native::ReadingKind;

use super::{ActivityVisual, SectionPresentation, TranscriptRow, native_row, user_visible};
use crate::message::{
    content::ContentKind,
    locale::SessionLocale,
    presentation::{DisplayBody, DisplayRow, InformationKind, SectionKind},
};

pub(super) fn project_children(
    namespace: u64,
    children: &[DisplayRow],
    locale: &SessionLocale,
    started: Option<Instant>,
) -> Vec<TranscriptRow> {
    let mut projected = Vec::new();
    let mut remaining = children;
    while let Some(first) = remaining.first() {
        if let Some(report) = node_report(remaining) {
            let mut row = native_row(namespace, first, locale, started);
            let native = Arc::get_mut(&mut row.0).expect("newly projected row");
            native.activity_visual = ActivityVisual::DiagnosticReport;
            native.summary = crate::message::tool_summary::bounded(report.headline);
            native.accessibility_label = format!("{} · {}", native.title, native.summary);
            let sources = &remaining[..report.len];
            // Retain the first disclosure/section owner even as new frames
            // arrive. Every source can still pin the combined reading row.
            native.sources.extend(
                sources[1..]
                    .iter()
                    .map(|child| (namespace, child.sources[0].key.0)),
            );
            let raw = sources
                .iter()
                .map(|child| diagnostic_line(child).expect("recognized diagnostic line"))
                .collect::<Vec<_>>()
                .join("\n");
            native.sections[0].text = raw.into();
            native.sections[0].kind = ReadingKind::Code(None);
            native.sections[0].presentation = SectionPresentation::Code;
            projected.push(row);
            remaining = &remaining[report.len..];
        } else {
            if user_visible(first) {
                projected.push(native_row(namespace, first, locale, started));
            }
            remaining = &remaining[1..];
        }
    }
    projected
}

struct NodeReport<'a> {
    headline: &'a str,
    len: usize,
}

fn diagnostic_line(row: &DisplayRow) -> Option<&str> {
    let DisplayBody::Information(info) = &row.body else {
        return None;
    };
    if info.kind != InformationKind::Diagnostic(DiagnosticOrigin::Unspecified) {
        return None;
    }
    let [section] = info.sections.as_slice() else {
        return None;
    };
    let [content] = section.contents.as_slice() else {
        return None;
    };
    (section.kind == SectionKind::Detail
        && content.kind == ContentKind::Text
        && !content.text.contains('\n'))
    .then_some(content.text.as_ref())
}

fn node_report(rows: &[DisplayRow]) -> Option<NodeReport<'_>> {
    let location = diagnostic_line(rows.first()?)?.strip_prefix("node:events:")?;
    if !decimal(location) {
        return None;
    }
    let [source] = rows[0].sources.as_slice() else {
        return None;
    };
    let start = source.timeline_index?;
    let mut lines = rows.iter().enumerate().map_while(|(i, row)| {
        let [next] = row.sources.as_slice() else {
            return None;
        };
        // Do not cross a reordered source, a hidden record, a notice, or a
        // known epoch boundary, even when the displayed children touch.
        if next.user || next.timeline_index? != start.checked_add(i)? || next.epoch != source.epoch
        {
            return None;
        }
        diagnostic_line(row)
    });
    lines.next()?;
    if lines.next()?.trim() != "throw er; // Unhandled 'error' event"
        || lines.next()?.trim() != "^"
        || !lines.next()?.trim().is_empty()
    {
        return None;
    }
    let headline = lines.next()?;
    let first_frame = lines.next()?.trim_end();
    if headline.trim().is_empty() || !is_frame(first_frame) {
        return None;
    }

    // A complete prologue and first frame are sufficient while the report is
    // streaming. Only admit recognizable continuation syntax. Blank lines are
    // retained inside the report, but not consumed after the last known line.
    let mut len = 6;
    let mut metadata = first_frame.ends_with(" {");
    for (i, line) in lines.enumerate() {
        let end = i + 7;
        let trimmed = line.trim_end();
        if node_version(trimmed) {
            len = end;
            break;
        } else if trimmed.is_empty() {
            continue;
        } else if is_frame(trimmed) || cause_elision(trimmed) {
            metadata |= trimmed.ends_with(" {");
        } else if trimmed.starts_with("Emitted 'error' event on ")
            && trimmed.ends_with(" instance at:")
        {
            // Node prints a second stack for the emitter.
        } else if metadata && trimmed == "}" {
            metadata = false;
        } else if !(metadata
            && (trimmed.starts_with("  code: ") || trimmed.starts_with("  [cause]: ")))
        {
            break;
        }
        len = end;
    }
    Some(NodeReport { headline, len })
}

fn is_frame(line: &str) -> bool {
    line.starts_with("    ") && line.trim_start().starts_with("at ")
}

fn cause_elision(line: &str) -> bool {
    line.strip_prefix("    ... ")
        .and_then(|rest| rest.strip_suffix(" lines matching cause stack trace ..."))
        .is_some_and(decimal)
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn node_version(line: &str) -> bool {
    let Some(version) = line.strip_prefix("Node.js v") else {
        return false;
    };
    let release = version
        .split_once('-')
        .map_or(version, |(release, _)| release);
    let mut parts = release.split('.');
    (0..3).all(|_| parts.next().is_some_and(decimal))
        && parts.next().is_none()
        && !version.contains(char::is_whitespace)
}
