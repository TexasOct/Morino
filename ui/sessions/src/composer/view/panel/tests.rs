//! Presentation budgets must not collapse the retained native editor.
use octarium_ui_kit::style::dimension;

use super::{native_textarea_height, textarea_height};
use crate::composer::protocol::EditorMeasure;

fn measured(height: f32) -> Option<EditorMeasure> {
    Some(EditorMeasure {
        width: 400.0,
        height,
        minimum_height: 31.0,
    })
}

mod agent;
#[test]
fn native_wrapper_preserves_total_budget_and_asymmetric_insets() {
    assert_eq!(
        dimension::COMPOSER_NATIVE_TOP + dimension::COMPOSER_INSET_BOTTOM,
        dimension::COMPOSER_INSET_TOP
    );
    for height in [
        0.0,
        64.0,
        120.0,
        240.0,
        900.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        for short in [false, true] {
            for extras in [0.0, 64.0, 180.0] {
                let total = textarea_height(measured(100.0), Some(height), short, extras);
                let native = native_textarea_height(total);
                assert!(native.is_finite() && native >= 0.0);
                assert_eq!(native + dimension::COMPOSER_NATIVE_TOP, total);
                assert!(native >= 31.0);
            }
        }
    }
    assert_eq!(native_textarea_height(0.0), 0.0);
    assert_eq!(native_textarea_height(-1.0), 0.0);
    assert_eq!(
        native_textarea_height(66.0),
        66.0 - dimension::COMPOSER_NATIVE_TOP
    );
}
#[test]
fn measured_native_content_grows_shrinks_and_caps_without_fake_line_counts() {
    let measure = |content| textarea_height(measured(content), Some(900.0), false, 15.0);
    let small = measure(38.0);
    let wrapped = measure(118.0);
    let capped = measure(800.0);
    assert!(small < wrapped && wrapped < capped);
    assert_eq!(wrapped, 118.0 + dimension::COMPOSER_NATIVE_TOP);
    assert_eq!(capped, dimension::COMPOSER_TEXTAREA_MAX);
    assert_eq!(
        measure(38.0),
        small,
        "deletion/unwrapping shrinks immediately"
    );
    for invalid in [None, measured(f32::NAN), measured(-1.0)] {
        assert_eq!(
            textarea_height(invalid, Some(900.0), false, 0.0),
            dimension::COMPOSER_LINE_MIN
        );
    }
}

#[test]
fn first_line_snaps_to_the_theme_line_box() {
    let size = |minimum_height| {
        textarea_height(
            Some(EditorMeasure {
                width: 400.0,
                height: minimum_height,
                minimum_height,
            }),
            Some(0.0),
            true,
            180.0,
        )
    };
    // AppKit observes 31 for a Latin-only face and 35 when CJK falls back to a
    // taller line fragment. Both single lines use the theme line box, so
    // typing the first glyph never changes the composer height.
    assert_eq!(size(31.0), dimension::COMPOSER_LINE_MIN);
    assert_eq!(size(35.0), dimension::COMPOSER_LINE_MIN);
    assert_eq!(size(31.0), size(35.0));
}

#[test]
fn explicit_send_hint_has_truthful_bilingual_copy() {
    use octarium_domain::settings::locale::SupportedLocale;
    use octarium_i18n::{
        I18n,
        message::{MessageId, UiValue},
    };
    for (locale, newline, submit) in [
        (
            SupportedLocale::EnUs,
            "Enter for a new line",
            "Send to submit",
        ),
        (SupportedLocale::ZhCn, "Enter 换行", "发送提交"),
    ] {
        let hint = I18n::new(locale).tr(MessageId::SessionExplicitSendHint, &[]);
        assert!(hint.contains(newline), "{hint}");
        assert!(hint.contains(submit), "{hint}");
        assert!(!hint.contains("Click"), "{hint}");
        assert!(!hint.contains("点击"), "{hint}");
    }
    for (locale, send_hint, queue_hint) in [
        (
            SupportedLocale::EnUs,
            "Enter for a new line · ⌘ Enter to send",
            "Enter for a new line · ⌘ Enter to queue without interrupting active work",
        ),
        (
            SupportedLocale::ZhCn,
            "Enter 换行 · ⌘ Enter 发送",
            "Enter 换行 · ⌘ Enter 加入队列，不中断当前工作",
        ),
    ] {
        let mut i18n = I18n::new(locale);
        let arg = [("shortcut", UiValue::Text("⌘ Enter".into()))];
        assert_eq!(i18n.tr(MessageId::SessionShortcutSendHint, &arg), send_hint);
        assert_eq!(
            i18n.tr(MessageId::SessionShortcutQueueHint, &arg),
            queue_hint
        );
    }
}

#[test]
fn short_textarea_reserves_measured_attachments_queue_and_keeps_one_native_line() {
    for height in [0.0, 64.0, 120.0, 180.0, 240.0, 400.0, 599.0] {
        let bare = textarea_height(measured(900.0), Some(height), true, 15.0);
        let attachments = textarea_height(measured(900.0), Some(height), true, 79.0);
        let queue_and_attachments = textarea_height(measured(900.0), Some(height), true, 179.0);
        assert!((32.0..=dimension::COMPOSER_TEXTAREA_MAX).contains(&bare));
        assert!(queue_and_attachments <= attachments && attachments <= bare);
        assert!(bare <= textarea_height(measured(900.0), Some(height), false, 15.0));
    }
    assert_eq!(
        textarea_height(measured(900.0), Some(0.0), true, 100.0),
        32.0
    );
    assert!(
        textarea_height(measured(900.0), Some(599.0), true, 15.0)
            > textarea_height(measured(900.0), Some(599.0), true, 79.0)
    );
}
