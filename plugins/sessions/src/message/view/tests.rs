use std::time::{Duration, Instant};

use morino_domain::session::message::MessageRole;
use nsh_core::{ApproxTextEngine, Core, Points, element::Root};

use super::*;
use crate::message::{
    groups::ActivityGroups,
    locale::SessionLocale,
    presentation::{DisplayBody, DisplayKey, DisplayRow, ProseBlock, SourceKey, SourceRef},
    rows,
};

fn row(namespace: u64, source: u64, raw: &str) -> TranscriptRow {
    prose_row(namespace, source, raw, MessageRole::User, None)
}

fn prose_row(
    namespace: u64,
    source: u64,
    raw: &str,
    role: MessageRole,
    timeline_index: Option<usize>,
) -> TranscriptRow {
    let mut groups = ActivityGroups::default();
    groups.rows.push(DisplayRow {
        sent_at: None,
        key: DisplayKey(source),
        sources: vec![SourceRef {
            user: false,
            key: SourceKey(source),
            timeline_index,
            epoch: None,
            block_index: 0,
        }],
        body: DisplayBody::Prose {
            role,
            blocks: vec![ProseBlock {
                text: Some(raw.into()),
                literal_json: false,
                markdown_context: None,
                image: None,
                file: None,
            }],
        },
    });
    rows::project(
        namespace,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    )
    .remove(0)
}

mod compact_items;
mod documents;
mod media;
mod mounted;
mod stream_code;
mod stream_fade;
mod streaming_markdown;
mod tool_states;
mod work_clock;

#[test]
fn disclosure_accessible_name_keeps_real_command_status_duration_and_count() {
    let mut tool = row(rows::next_namespace(), 1, "body");
    tool.title = "Run command".into();
    tool.summary = "cargo nextest run".into();
    tool.status = "Complete".into();
    tool.execution_duration = Some(Duration::from_millis(2300));
    assert_eq!(
        header::accessible_facts(&tool),
        "Run command · cargo nextest run · Complete · 2.3s"
    );
    tool.title = "Operations".into();
    tool.summary.clear();
    tool.status = "3 operations".into();
    tool.execution_duration = None;
    assert_eq!(header::accessible_facts(&tool), "Operations · 3 operations");
}

#[test]
fn ansi_code_and_terminal_own_one_native_frame_rich_code_owns_its_own() {
    let ansi = morino_ui_text::ansi::project("\u{1b}[31mfailure\u{1b}[0m").is_some();
    assert!(ansi);
    assert!(native_payload_frame(&ReadingKind::Code(None), ansi));
    assert!(native_payload_frame(&ReadingKind::Terminal, false));
    assert!(native_payload_frame(&ReadingKind::Terminal, true));
    assert!(!native_payload_frame(&ReadingKind::Code(None), false));
    assert!(!native_payload_frame(&ReadingKind::Markdown, false));
    assert!(!native_payload_frame(&ReadingKind::Plain, false));
}

#[test]
fn markdown_file_link_projection_preserves_native_reading_blocks() {
    use nsh_base::text_view::{Alert, Block, Inline};
    let prepared = morino_ui_text::markdown::prepare(
        "## Heading [safe](https://example.test)\n\n> quote **strong**\n>\n> ## Nested\n>\n> ```rust\n> let x = 1;\n> ```\n\n> [!NOTE]\n> Keep alert\n\n- item\n\n  > nested quote\n".into(),
    );
    let original = prepared.document();
    let mut projected = original.clone();
    reading::file_links::link_files(&mut projected);
    assert_eq!(projected.plain_text(), original.plain_text());
    assert_eq!(projected.blocks[0], original.blocks[0]);
    let Block::Heading {
        level: 2,
        content,
        anchor: Some(_),
        ..
    } = &projected.blocks[0]
    else {
        panic!("native heading with anchor")
    };
    assert!(
        content.iter().any(
            |inline| matches!(inline, Inline::Link { url, .. } if url == "https://example.test")
        )
    );
    let Block::Blockquote {
        children,
        alert: None,
    } = &projected.blocks[1]
    else {
        panic!("native quote")
    };
    assert!(
        children
            .iter()
            .any(|block| matches!(block, Block::Heading { level: 2, .. }))
    );
    assert!(
        children.iter().any(
            |block| matches!(block, Block::CodeBlock(code) if code.code.contains("let x = 1;"))
        )
    );
    assert!(projected.blocks.iter().any(|block| matches!(
        block,
        Block::Blockquote {
            alert: Some(Alert::Note),
            ..
        }
    )));
    let Block::List { items, .. } = projected.blocks.last().unwrap() else {
        panic!("list")
    };
    assert!(
        items[0]
            .children
            .iter()
            .any(|block| matches!(block, Block::Blockquote { alert: None, .. }))
    );
}

#[test]
fn modern_disclosure_has_true_expanded_state_and_stable_three_state_icon() {
    for expanded in [false, true] {
        let state = header::disclosure_state(expanded);
        assert_eq!(state.expanded, Some(expanded));
        assert!(!state.selected);
        assert_eq!(state.pressed, None);
    }
    assert_eq!(header::activity_icon(false, false), "list");
    assert_eq!(header::activity_icon(false, true), "chevron-right");
    assert_eq!(header::activity_icon(true, false), "chevron-down");
    assert_eq!(header::activity_icon(true, true), "chevron-down");
}

#[test]
fn activity_visuals_are_typed_and_never_invent_success() {
    use rows::ActivityVisual;
    for (visual, icon) in [
        (ActivityVisual::Thinking, "brain"),
        (ActivityVisual::Tool, "wrench"),
        (ActivityVisual::Code, "code"),
        (ActivityVisual::Group, "layers"),
        (ActivityVisual::Other, "list"),
    ] {
        assert_eq!(header::visual_icon(visual, false, false), icon);
        assert_eq!(header::visual_icon(visual, false, true), "chevron-right");
        assert_eq!(header::visual_icon(visual, true, false), "chevron-down");
        assert_eq!(header::visual_icon(visual, true, true), "chevron-down");
        assert_ne!(icon, "check");
    }
}

#[test]
fn queued_disclosure_revalidates_identity_capability_and_descendant_state() {
    let namespace = rows::next_namespace();
    let mut parent = row(namespace, 1, "parent");
    parent.group = true;
    let mut child = row(namespace, 2, "child");
    child.disclosure = true;
    let child_id = child.id;
    parent.children.push(child);
    let id = parent.id;
    let mut states = HashMap::from([(child_id, true)]);
    header::toggle_current(std::slice::from_ref(&parent), id, &mut states);
    assert_eq!(states.get(&id), Some(&true));
    header::toggle_current(std::slice::from_ref(&parent), id, &mut states);
    assert_eq!(states.get(&id), Some(&false));
    assert_eq!(states.get(&child_id), Some(&true));

    parent.group = false;
    header::toggle_current(std::slice::from_ref(&parent), id, &mut states);
    assert_eq!(states.get(&id), Some(&false));
    let before = states.clone();
    header::toggle_current(&[], id, &mut states);
    header::toggle_current(&[row(rows::next_namespace(), 1, "parent")], id, &mut states);
    assert_eq!(states, before);
}

#[test]
fn transcript_copy_has_bilingual_matching_arguments() {
    use morino_domain::settings::locale::SupportedLocale;
    use morino_plugin_sdk::i18n::message::UiValue;
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut copy = I18n::new(locale);
        for id in [
            crate::i18n::SessionsMessage::SessionExpandDetails,
            crate::i18n::SessionsMessage::SessionCollapseDetails,
        ] {
            let label = copy.tr_ref(
                id,
                &[("title", UiValue::Text("native-source-identity".into()))],
            );
            assert!(label.contains("native-source-identity"));
            assert!(!label.contains(id.key()));
        }
        assert!(
            !copy
                .tr_ref(crate::i18n::SessionsMessage::SessionWorking, &[])
                .contains(crate::i18n::SessionsMessage::SessionWorking.key())
        );
    }
}

#[component]
fn ModernStylesProbe() -> impl IntoElement {
    let styles = reading::styles_in_context(false, false);
    assert!(styles.root.is_some());
    assert!(styles.heading1.is_some());
    assert!(styles.heading2.is_some());
    assert!(styles.heading3.is_some());
    assert!(styles.heading4.is_some());
    assert!(styles.heading5.is_some());
    assert!(styles.heading6.is_some());
    assert!(styles.table_grid.is_some());
    assert!(styles.table_head.is_some());
    assert!(styles.table_cell.is_some());
    assert!(styles.table_header_cell.is_some());
    assert!(styles.code.is_some());
    assert!(styles.code_block.is_some());
    assert!(styles.blockquote.is_some());
    assert!(styles.link.is_some());
    assert!(styles.code_block_header.is_none());
    view()
}

#[test]
fn modern_document_parts_cover_reading_hierarchy_without_copy_claims() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ModernStylesProbe>(|| ()));
    let _ = core.commit();
}

#[test]
fn copy_revalidates_exact_source_key_and_original_text() {
    let namespace = rows::next_namespace();
    let original = row(namespace, 1, "{\"answer\":42}");
    let section = &original.sections[0];
    let key = section.key;
    let raw = section.text.clone();
    assert!(copy_source_is_current(
        std::slice::from_ref(&original),
        key,
        &raw
    ));
    assert!(!copy_source_is_current(
        &[original],
        key,
        "{ \"answer\": 42 }"
    ));
    assert!(!copy_source_is_current(
        &[row(namespace, 1, "replacement")],
        key,
        &raw
    ));
    assert!(!copy_source_is_current(
        &[row(namespace, 2, &raw)],
        key,
        &raw
    ));
    assert!(!copy_source_is_current(
        &[row(rows::next_namespace(), 1, &raw)],
        key,
        &raw
    ));
    assert!(!copy_source_is_current(&[], key, &raw));
}

#[test]
fn copy_revalidates_sections_inside_collapsed_group_children() {
    let namespace = rows::next_namespace();
    let child = row(namespace, 2, "child source");
    let section = child.sections[0].clone();
    let mut group = row(namespace, 1, "group");
    group.group = true;
    group.sections.clear();
    group.children.push(child);
    assert!(copy_source_is_current(
        std::slice::from_ref(&group),
        section.key,
        &section.text
    ));
    group.children.clear();
    assert!(!copy_source_is_current(
        &[group],
        section.key,
        &section.text
    ));
}

#[test]
fn reply_copy_has_one_work_footer_across_commentary_final_without_private_payloads() {
    let namespace = rows::next_namespace();
    let assistant = |source, text| {
        let mut r = row(namespace, source, text);
        r.presentation = RowPresentation::Assistant;
        r
    };
    let mut tool = row(namespace, 4, "private tool output");
    tool.presentation = RowPresentation::Inset;
    tool.activity_visual = rows::ActivityVisual::Thinking;
    let mut footer = row(namespace, 6, "");
    footer.presentation = RowPresentation::Notice;
    footer.sections.clear();
    footer.work_footer = true;
    let mut reading = vec![
        row(namespace, 1, "user prompt"),
        assistant(2, "commentary"),
        tool,
        assistant(5, "final answer"),
        footer,
    ];
    let replies = |rows: &[TranscriptRow]| {
        rows.iter()
            .filter_map(|r| reply::for_owner(rows, r.id))
            .collect::<Vec<_>>()
    };
    let expected = replies(&reading);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].owner, reading[4].id);
    assert_eq!(
        expected[0]
            .sections
            .iter()
            .map(|(_, text)| text.as_ref())
            .collect::<Vec<_>>(),
        ["commentary", "final answer"]
    );
    reading[4].work_started_at = Some(Instant::now());
    assert_eq!(
        replies(&reading),
        expected,
        "live and settled footer policy agrees"
    );
    reading[4].work_started_at = None;
    reading[4].title = "工作了 43.6s".into();
    assert_eq!(
        replies(&reading),
        expected,
        "locale/title never identifies a work footer"
    );
    reading[3].sections[0].text = "updated final".into();
    assert_ne!(
        replies(&reading),
        expected,
        "stale aggregate must fail exact-source revalidation"
    );
    assert!(
        reply::for_owner(&reading[4..], reading[4].id).is_none(),
        "empty work has no fake copy"
    );
}

#[test]
fn reply_without_duration_uses_one_bottom_fallback_per_user_segment_and_skips_empty_prose() {
    let ns = rows::next_namespace();
    let mut a = row(ns, 2, "first");
    a.presentation = RowPresentation::Assistant;
    let mut b = row(ns, 3, "second");
    b.presentation = RowPresentation::Assistant;
    let mut empty = row(ns, 4, "");
    empty.presentation = RowPresentation::Assistant;
    let mut c = row(ns, 6, "last");
    c.presentation = RowPresentation::Assistant;
    let rows = vec![row(ns, 1, "user"), a, b, empty, row(ns, 5, "next user"), c];
    let replies = rows
        .iter()
        .filter_map(|r| reply::for_owner(&rows, r.id))
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].owner, rows[2].id);
    assert_eq!(replies[0].sections.len(), 2);
    assert_eq!(replies[1].owner, rows[5].id);
}

#[test]
fn sync_tail_detects_fresh_user_even_when_assistant_lands_in_same_batch() {
    let ns = rows::next_namespace();
    let initial = row(ns, 1, "earlier");
    let mut user = row(ns, 2, "just sent");
    user.presentation = RowPresentation::User;
    let mut assistant = row(ns, 3, "working");
    assistant.presentation = RowPresentation::Assistant;

    let tracker = RefCell::new(TailTracker {
        initialized: true,
        last_len: 1,
        last_tail: Some(initial.id),
        fresh_user: None,
        fresh_assistant: None,
    });
    let next = vec![initial, user.clone(), assistant.clone()];
    sync_tail(&next, &tracker, true);
    let state = tracker.borrow();
    assert_eq!(state.fresh_user, Some(user.id));
    assert_eq!(state.fresh_assistant, Some(assistant.id));
}

#[test]
fn only_a_lower_half_disclosure_header_reveals_upward() {
    assert!(!reveal_is_upward(150.0, 100.0, 100.0));
    assert!(reveal_is_upward(151.0, 100.0, 100.0));
    assert!(reveal_is_upward(820.0, 100.0, 900.0));
    assert!(!reveal_is_upward(400.0, 100.0, 900.0));
}
