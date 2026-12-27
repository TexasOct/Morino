use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use morino_domain::{ConversationPhase, DiagnosticOrigin, TimelineItem};

use super::*;
use crate::message::{
    input::{TranscriptRead, TranscriptRevision},
    presentation::Presentation,
};

const HEADLINE: &str = "AbortError: The operation was aborted";
const UNRELATED: &str = "agent process disconnected";

fn raw_report() -> String {
    [
        "node:events:487",
        "      throw er; // Unhandled 'error' event",
        "      ^",
        "",
        HEADLINE,
        "    at new ReadStream (node:internal/fs/streams:228:3)",
        &format!(
            "    at Execution.handleDone (file:///agent/{}/execution.js:289:14)",
            "a/".repeat(160)
        ),
        "    ... 2 lines matching cause stack trace ...",
        "    at new ReadStream (node:internal/fs/streams:228:3)",
        "Emitted 'error' event on ReadStream instance at:",
        "    at emitErrorNT (node:internal/streams/destroy:170:8) {",
        "  code: 'ABORT_ERR',",
        "  [cause]: DOMException [AbortError]: This operation was aborted",
        "      at AbortController.abort (node:internal/abort_controller:565:18)",
        "}",
        "",
        "Node.js v24.18.0",
    ]
    .join("\n")
}

fn diagnostic(message: &str) -> TimelineItem {
    TimelineItem::Diagnostic {
        message: message.into(),
        origin: DiagnosticOrigin::Unspecified,
    }
}

fn project(
    presentation: &mut Presentation,
    timeline: &[TimelineItem],
) -> (ActivityGroups, Vec<TranscriptRow>) {
    presentation.update_read(
        TranscriptRead::new(
            timeline,
            None,
            false,
            &ConversationPhase::Settled,
            &BTreeMap::new(),
            TranscriptRevision::Canonical(timeline.len() as u64),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    let rows = rows::project(429, &groups, &SessionLocale::new(Default::default()), None);
    (groups, rows)
}

#[test]
fn stack_report_keeps_source_order_and_its_first_disclosure_when_appended() {
    let raw = raw_report();
    let mut timeline = raw.lines().map(diagnostic).collect::<Vec<_>>();
    let mut presentation = Presentation::default();
    let (_, before) = project(&mut presentation, &timeline[..6]);
    timeline.push(diagnostic(UNRELATED));
    let (groups, after) = project(&mut presentation, &timeline);
    let group = &after[0];
    let report = &group.children[0];
    assert_eq!(group.status, "0 operations");
    assert_eq!(group.alert, None);
    assert_eq!(group.children.len(), 2);
    assert_eq!(group.children[1].sections[0].text.as_ref(), UNRELATED);
    assert_eq!(report.summary, HEADLINE);
    assert_eq!(report.sections.len(), 1);
    assert_eq!(report.sections[0].text.as_ref(), raw);
    assert_eq!(report.sections[0].kind, ReadingKind::Code(None));
    assert_eq!(report.id, before[0].children[0].id);
    assert_eq!(
        report.sections[0].key,
        before[0].children[0].sections[0].key
    );
    assert_eq!(
        report.sources.as_slice(),
        &group.sources[..timeline.len() - 1]
    );
    assert_eq!(
        groups.headers.values().next().unwrap().children.len(),
        timeline.len()
    );
    assert!(!super::super::super::copy_source_is_current(
        &after,
        report.sections[0].key,
        &before[0].children[0].sections[0].text,
    ));
}

#[test]
fn report_does_not_absorb_unrelated_diagnostics_or_cross_an_origin_boundary() {
    let raw = raw_report();
    let records = raw.lines().map(diagnostic).collect::<Vec<_>>();
    let mut split = records.clone();
    split.insert(
        2,
        TimelineItem::Diagnostic {
            message: "model catalog failed".into(),
            origin: DiagnosticOrigin::ModelDiscovery,
        },
    );
    let (_, rows) = project(&mut Presentation::default(), &split);
    assert_eq!(rows[0].children.len(), split.len());
    assert_eq!(rows[0].children[0].summary, "node:events:487");

    let mut interrupted = records[..6].to_vec();
    interrupted.push(diagnostic(""));
    interrupted.push(diagnostic(UNRELATED));
    interrupted.extend_from_slice(&records[6..]);
    let (_, rows) = project(&mut Presentation::default(), &interrupted);
    let children = &rows[0].children;
    assert_eq!(children[0].sources.len(), 6);
    assert_eq!(children[1].sections[0].text.as_ref(), "");
    assert_eq!(children[2].sections[0].text.as_ref(), UNRELATED);
    assert_eq!(children[3].sources.len(), 1);
}

#[derive(Clone, PartialEq, Props)]
struct ReportProps {
    child: bool,
}

#[component]
fn Report(props: ReportProps, _: Scope<NoEvent>) -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let timeline = raw_report().lines().map(diagnostic).collect::<Vec<_>>();
    let (_, projected) = project(&mut Presentation::default(), &timeline);
    let current = computed(move || projected.clone());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    each(
        move || current.get(),
        |r| r.id,
        move |r, _| {
            message_row(
                r,
                disclosures,
                current,
                if props.child {
                    RowStyle::Child
                } else {
                    RowStyle::Session
                },
                copy.read_only(),
            )
        },
    )
}

#[test]
fn mounted_report_is_one_disclosure_with_scrollable_stack_and_one_exact_copy() {
    for child in [false, true] {
        let viewport = 320.0;
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(viewport), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&Root::new::<Report>(move || ReportProps { child }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let group = m.header("0 operations");
        press(&mut core, &mut m, group);
        let report = m.header(HEADLINE);
        assert_eq!(m.expanded[&report], Some(false));
        assert_eq!(m.expanded.values().filter(|s| s.is_some()).count(), 2);
        press(&mut core, &mut m, report);
        let raw = raw_report();
        let literal = m.text("node:events:487");
        assert_eq!(m.texts[&literal].text, raw);
        let scroll = *m.scrolls.iter().find(|&&id| m.within(literal, id)).unwrap();
        assert!(m.frames[&literal].size.width > m.frames[&scroll].size.width);
        assert!(m.origin(scroll).0 + m.frames[&scroll].size.width.0 <= viewport + 0.2);
        let copies = m.copies(m.surface(report));
        assert_eq!(copies.len(), 1);
        press(&mut core, &mut m, copies[0]);
        assert_eq!(clipboard.text().as_deref(), Some(raw.as_str()));
    }
}
