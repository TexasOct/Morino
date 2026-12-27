//! Structural reuse keeps occurrence/source boundaries, never just equal bytes.
use morino_domain::session::message::ContentBlock;

use super::*;
use crate::message::presentation::ProseBlock;

fn prose(key: u64, text: &str) -> DisplayRow {
    DisplayRow {
        key: DisplayKey(key),
        sent_at: None,
        sources: vec![SourceRef {
            user: false,
            key: SourceKey(key),
            timeline_index: Some(key as usize),
            epoch: None,
            block_index: 0,
        }],
        body: DisplayBody::Prose {
            role: MessageRole::Assistant,
            blocks: vec![ProseBlock {
                text: Some(text.into()),
                literal_json: false,
                markdown_context: None,
                image: None,
                file: None,
            }],
        },
    }
}

#[test]
fn prepend_remove_and_group_split_keep_survivor_records_without_reusing_headers() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let first = super::sharing::tool(10);
    let last = super::sharing::tool(11);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&[first.clone(), last.clone()], |_| false);
    let before = project(73, &groups, &locale, None);
    let children = before[0].children.clone();
    let canonical = vec![
        prose(9, "prepended"),
        first.clone(),
        prose(12, "boundary"),
        last.clone(),
    ];
    groups.rebuild(&canonical, |_| false);
    let split = project_reusing(73, &groups, &locale, None, &before);
    assert_eq!(split, project(73, &groups, &locale, None));
    assert_eq!(split.len(), 4);
    assert!(!split[1].same_record(&before[0]));
    assert!(split[1].children[0].same_record(&children[0]));
    assert!(split[3].children[0].same_record(&children[1]));
    groups.rebuild(&[last], |_| false);
    let removed = project_reusing(73, &groups, &locale, None, &split);
    assert_eq!(removed, project(73, &groups, &locale, None));
    assert!(removed[0].same_record(&split[3]));
    assert!(find_row(&removed, children[0].id).is_none());
}

fn image() -> PreparedImage {
    Content::blocks(
        &[ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("AQIDBA==".into()),
        }],
        false,
    )
    .remove(0)
    .image
    .unwrap()
}

#[test]
fn equal_image_bytes_never_alias_source_occurrences_or_replacement_allocations() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let original_image = image();
    let mut canonical = vec![prose(1, ""), prose(2, "")];
    for row in &mut canonical {
        let DisplayBody::Prose { blocks, .. } = &mut row.body else {
            unreachable!()
        };
        blocks[0].image = Some(original_image.clone());
    }
    let mut groups = ActivityGroups::default();
    groups.rebuild(&canonical, |_| false);
    let before = project(74, &groups, &locale, None);
    assert_ne!(before[0].sections[0].key, before[1].sections[0].key);
    let identical = project_reusing(74, &groups, &locale, None, &before);
    assert!(before.iter().zip(&identical).all(|(a, b)| a.same_record(b)));
    let replacement = image();
    assert_eq!(replacement.bytes(), original_image.bytes());
    assert!(!Arc::ptr_eq(
        &replacement.shared_bytes(),
        &original_image.shared_bytes()
    ));
    let DisplayBody::Prose { blocks, .. } = &mut canonical[1].body else {
        unreachable!()
    };
    blocks[0].image = Some(replacement);
    groups.rebuild(&canonical, |_| false);
    let changed = project_reusing(74, &groups, &locale, None, &before);
    assert_eq!(changed, project(74, &groups, &locale, None));
    assert!(changed[0].same_record(&before[0]));
    assert!(!changed[1].same_record(&before[1]));
    assert_eq!(changed[1].sections[0].key, before[1].sections[0].key);
    // Equal content under a different source key must invalidate the record.
    canonical[0].sources[0].key = SourceKey(99);
    groups.rebuild(&canonical, |_| false);
    let replaced_source = project_reusing(74, &groups, &locale, None, &changed);
    assert!(!replaced_source[0].same_record(&changed[0]));
    assert_ne!(
        replaced_source[0].sections[0].key,
        changed[0].sections[0].key
    );
    assert!(replaced_source[1].same_record(&changed[1]));
}
