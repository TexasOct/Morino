//! One retained native editor with source-owned proposals and typed observations.
//!
//! This host has no session controller, row or command authority. A pre-workspace
//! draft can use `Source { key: None, .. }` without inventing a SessionKey; its
//! owner must still correlate every observation through the adoption binding.
use std::rc::Rc;

use morino_ui_kit::style::ColorRole;
use nsh_core::prelude::*;

use super::{ComposerOptions, Translations};
use crate::{
    composer::{
        binding::Proposal,
        protocol::{
            AttachmentPaste, CompletionEvent, CompletionPolicy, EditorEvent, EditorMeasure,
        },
    },
    style::dimension::{COMPOSER_LINE_MIN, COMPOSER_NATIVE_TOP},
};

/// Observations only, never permission to save, submit or acquire a session.
#[derive(Clone, Debug)]
pub enum SourceEditorEvent {
    Editor(EditorEvent),
    Measure(EditorMeasure),
    AttachmentPaste(Box<AttachmentPaste>),
    Completion(CompletionEvent),
    Send(EditorEvent),
}

/// The source owner supplies immutable proposals and receives their exact native
/// observations. No callback is synthesized by the non-native layout fallback.
#[derive(Clone)]
pub struct SourceEditor {
    pub proposal: Rc<dyn Fn() -> Option<Proposal>>,
    pub completion: Rc<dyn Fn() -> Option<CompletionPolicy>>,
    pub event: Rc<dyn Fn(SourceEditorEvent)>,
}

/// Mount once per retained source owner; height and styling update in place.
/// `height` includes the existing composer's asymmetric native top inset.
pub fn source_editor(
    source: SourceEditor,
    height: Memo<f32>,
    options: ComposerOptions,
    test_id: &'static str,
) -> impl IntoElement {
    source_editor_inner(source, height, options, test_id, None, None)
}

pub(super) fn source_editor_with_ref(
    source: SourceEditor,
    height: Memo<f32>,
    options: ComposerOptions,
    test_id: &'static str,
    handle: ElementRef,
    placeholder: impl Fn() -> String + 'static,
) -> impl IntoElement {
    source_editor_inner(
        source,
        height,
        options,
        test_id,
        Some(handle),
        Some(Rc::new(placeholder)),
    )
}

/// The AppKit editor (`morino_client::platform::native::composer`): the one
/// native input that owns the
/// text, selection, IME composition and attachment paste of a session.
#[cfg(target_os = "macos")]
fn source_editor_inner(
    source: SourceEditor,
    height: Memo<f32>,
    options: ComposerOptions,
    test_id: &'static str,
    handle: Option<ElementRef>,
    placeholder: Option<Rc<dyn Fn() -> String>>,
) -> impl IntoElement {
    let ComposerOptions {
        ui_font_family,
        focus,
    } = options;
    let composer_type = morino_ui_kit::style::ui_type(crate::style::typography::COMPOSER);
    let occlusion = use_context::<morino_ui_kit::occlusion::Occlusion>();
    let shortcuts = use_context::<super::ComposerShortcuts>();
    let native_ref = handle.unwrap_or_else(element_ref);
    if let Some(focus) = focus
        && let Some(target) = morino_ui_surface::frame::PanelFocus::current()
    {
        target.register(
            move || focus.ready.get(),
            move || {
                if native_ref.node().is_none() {
                    return false;
                }
                native_ref.command("restoreFocus", serde_json::Value::Null);
                true
            },
        );
        set_interval(std::time::Duration::from_millis(100), move || {
            native_ref.command("observeFocus", serde_json::Value::Null);
        });
    }
    let SourceEditor {
        proposal,
        completion,
        event,
    } = source;
    view()
        .relative()
        .flex_col()
        .flex_none()
        .w_full()
        .h(move || px(height.get()))
        .pt(px(COMPOSER_NATIVE_TOP))
        .child(morino_ui_kit::native::present(
            native(crate::composer::NATIVE_COMPONENT)
                .prop("occluded", move || {
                    serde_json::json!(occlusion.is_some_and(|o| o.blocked()))
                })
                .element_ref(&native_ref)
                .test_id(test_id)
                .prop("proposal", move || {
                    proposal()
                        .and_then(|proposal| serde_json::to_value(proposal).ok())
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("sendShortcut", move || {
                    serde_json::json!(shortcuts.and_then(|keys| {
                        keys.0
                            .get()
                            .stroke(
                                morino_domain::settings::shortcuts::Shortcut::ComposerSend,
                                morino_domain::settings::shortcuts::Platform::current(),
                            )
                            .map(str::to_owned)
                    }))
                })
                .prop("completion", move || {
                    completion()
                        .and_then(|policy| serde_json::to_value(policy).ok())
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("fontFamily", move || {
                    ui_font_family
                        .get()
                        .map(serde_json::Value::String)
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("fontSize", move || {
                    serde_json::Value::from(composer_type().size)
                })
                .prop("textColor", || native_color(ColorRole::Text))
                .prop("placeholder", move || {
                    serde_json::Value::from(placeholder.as_ref().map(|label| label()))
                })
                .prop("placeholderColor", || native_color(ColorRole::Quiet))
                .on_native_event(move |native: &NativeEvent| {
                    if !(native.name.as_ref() == "send" && occlusion.is_some_and(|o| o.blocked()))
                        && let Some(observation) = decode_event(native.name.as_ref(), &native.data)
                    {
                        event(observation);
                    }
                }),
            view()
                .w_full()
                .flex_none()
                .h(move || px(native_textarea_height(height.get()))),
            move |native| {
                native
                    .w_full()
                    .flex_none()
                    .h(move || px(native_textarea_height(height.get())))
            },
        ))
}

/// UIKit already owns the live selection when the same draft is echoed.
/// An explicit insertion or a different draft still needs a native write.
#[cfg(any(target_os = "ios", target_os = "android", test))]
fn ios_selection_write(
    same_source: bool,
    same_text: bool,
    request: &crate::composer::protocol::EditorRequest,
) -> Option<crate::composer::protocol::Selection> {
    use crate::composer::protocol::Selection;
    if request.selection.is_some() || (same_source && same_text) {
        return request.selection;
    }
    let end = request.text.encode_utf16().count();
    Some(Selection {
        anchor: end,
        head: end,
    })
}

/// UIKit has no AppKit editor view: the composer is NSH's own multiline text
/// input, and this host turns its value, selection and return key into the same
/// adoption/edit/send observations the retained binding already consumes.
#[cfg(any(target_os = "ios", target_os = "android"))]
fn source_editor_inner(
    source: SourceEditor,
    height: Memo<f32>,
    options: ComposerOptions,
    test_id: &'static str,
    handle: Option<ElementRef>,
    placeholder: Option<Rc<dyn Fn() -> String>>,
) -> impl IntoElement {
    use crate::composer::protocol::{EditorSnapshot, EventKind, Selection};

    let ComposerOptions {
        focus,
        ui_font_family,
    } = options;
    let _ = height;
    let desktop_type = morino_ui_kit::style::ui_type(crate::style::typography::COMPOSER);
    let mobile_type = morino_ui_kit::style::ui_type(crate::style::typography::MOBILE_COMPOSER);
    let composer_type = move || {
        if morino_ui_kit::style::is_mobile_layout() {
            mobile_type()
        } else {
            desktop_type()
        }
    };
    let ios_max_height = move || {
        if keyboard_height().0 > morino_ui_kit::design::breakpoint::MOBILE_TYPING_KEYBOARD {
            crate::style::dimension::MOBILE_COMPOSER_TYPING_MAX
        } else {
            crate::style::dimension::MOBILE_COMPOSER_MAX_HEIGHT
        }
    };
    let SourceEditor {
        proposal, event, ..
    } = source;
    let field = handle.unwrap_or_else(element_ref);
    // On touch iOS, auto-focusing the multiline input on cold launch or panel
    // activation raises the software keyboard immediately and hides the mobile
    // tab bar. Let the keyboard open only when the user explicitly taps input.
    let _ = focus;
    let text = signal(String::new());
    let selection = signal(Selection::default());
    let editable = signal(true);
    let composing = signal(false);
    // The one transaction this mount adopted: events name it so the binding
    // correlates them with the proposal still in flight.
    type Adoption = Option<(u64, crate::composer::binding::Source, u64)>;
    let adopted: Rc<std::cell::RefCell<Adoption>> = Rc::default();
    let adopting = adopted.clone();
    let editing = adopted.clone();
    let comp_adopted = adopted;
    let observed = move || EditorSnapshot {
        text: text.get_untracked(),
        selection: selection.get_untracked(),
        editable: editable.get_untracked(),
    };
    let adopt_event = event.clone();
    // Adopt every immutable proposal exactly once; a repeated proposal is not
    // another adoption.
    effect(move || {
        let Some(next) = proposal() else {
            return;
        };
        let request = next.request;
        if adopting
            .borrow()
            .as_ref()
            .is_some_and(|(id, ..)| *id == request.request_id)
        {
            return;
        }
        let same_source = adopting
            .borrow()
            .as_ref()
            .is_some_and(|(_, source, _)| source == &next.source);
        let same_text = text.with_untracked(|current| current == &request.text);
        let write = ios_selection_write(same_source, same_text, &request);
        let caret = write.unwrap_or_else(|| selection.get_untracked());
        untracked(|| {
            if !same_text {
                text.set(request.text.clone());
            }
            if write.is_some() {
                selection.set(caret);
            }
            editable.set(request.editable);
        });
        *adopting.borrow_mut() = Some((
            request.request_id,
            next.source.clone(),
            next.authority_request,
        ));
        let adoption = EditorEvent {
            kind: EventKind::Adopted,
            request_id: Some(request.request_id),
            current: EditorSnapshot {
                text: request.text,
                selection: caret,
                editable: request.editable,
            },
            source: Some(next.source),
            authority_request: Some(next.authority_request),
            marked: false,
        };
        let event = adopt_event.clone();
        // The observation belongs to the engine, not to the render that made
        // the proposal: report it once the commit is out, as the native host
        // does from its own callback.
        spawn(async move {
            if write.is_some()
                && selection.get_untracked() == caret
                && text.with_untracked(|value| value == &adoption.current.text)
            {
                field.set_selection(caret.anchor as u32, caret.head as u32);
            }
            event(SourceEditorEvent::Editor(adoption));
        });
    });
    let change = event.clone();
    let composition = event;
    view()
        .relative()
        .flex_col()
        .flex_none()
        .w_full()
        .px(px(crate::style::dimension::COMPOSER_INSET_X))
        .pt(px(crate::style::dimension::COMPOSER_INSET_TOP))
        .pb(px(crate::style::dimension::COMPOSER_INSET_BOTTOM))
        .min_h(px(COMPOSER_LINE_MIN))
        .max_h(move || px(ios_max_height()))
        .child(
            nsh_core::element::input()
                .value(move || text.get())
                .multiline(true)
                .keyboard_appearance(move || {
                    if dark() {
                        nsh_core::KeyboardAppearance::Dark
                    } else {
                        nsh_core::KeyboardAppearance::Light
                    }
                })
                .return_key_type(nsh_core::ReturnKeyType::Default)
                .font_family(move || ui_font_family.get().unwrap_or_else(|| "system-ui".into()))
                .text_size(move || px(composer_type().size))
                .line_height(move || px(composer_type().line_height))
                .readonly(move || !editable.get())
                .placeholder(move || {
                    placeholder
                        .as_ref()
                        .map(|label| label())
                        .unwrap_or_default()
                })
                .placeholder_color(move || input_color(ColorRole::Quiet))
                .text_color(morino_ui_kit::style::color(ColorRole::Text))
                .element_ref(&field)
                .test_id(test_id)
                .w_full()
                .flex_none()
                .min_h(move || px(composer_type().line_height))
                .max_h(move || {
                    px((ios_max_height()
                        - crate::style::dimension::COMPOSER_INSET_TOP
                        - crate::style::dimension::COMPOSER_INSET_BOTTOM)
                        .max(composer_type().line_height))
                })
                .on_composition_change(move |ev: &nsh_core::element::Composition| {
                    composing.set(ev.composing);
                    let Some((id, source, authority)) = comp_adopted.borrow().clone() else {
                        return;
                    };
                    composition(SourceEditorEvent::Editor(EditorEvent {
                        kind: EventKind::Changed,
                        request_id: Some(id),
                        current: observed(),
                        source: Some(source),
                        authority_request: Some(authority),
                        marked: ev.composing,
                    }));
                })
                .on_change(move |value: &str| {
                    text.set(value.to_owned());
                    let Some((id, source, authority)) = editing.borrow().clone() else {
                        return;
                    };
                    change(SourceEditorEvent::Editor(EditorEvent {
                        kind: EventKind::Changed,
                        request_id: Some(id),
                        current: observed(),
                        source: Some(source),
                        authority_request: Some(authority),
                        marked: composing.get_untracked(),
                    }));
                })
                .on_selection_change(move |range: &nsh_core::element::Selection| {
                    selection.set(Selection {
                        anchor: range.start as usize,
                        head: range.end as usize,
                    });
                }),
        )
}

/// The input's props take one appearance's color; the theme resolves the
/// adaptive pair against the current preset first.
#[cfg(any(target_os = "ios", target_os = "android"))]
fn input_color(role: ColorRole) -> Hsla {
    let color: AdaptiveColor = morino_ui_kit::style::color(role).into();
    if dark() { color.dark } else { color.light }
}

#[cfg(target_os = "macos")]
fn native_color(role: ColorRole) -> serde_json::Value {
    let dark = dark();
    let pair = morino_ui_kit::style::resolved_rgb(role);
    serde_json::json!({
        "rgb": if dark { pair.dark } else { pair.light },
        "alpha": morino_ui_kit::design::opacity(role)[usize::from(dark)],
    })
}

/// Decorative copy only; the native editor owns visibility and layout.
pub(super) fn editor_placeholder(
    copy: Translations,
    queue: impl Fn() -> bool + 'static,
) -> impl Fn() -> String {
    use morino_i18n::message::MessageId;
    move || {
        super::tr(
            copy,
            if queue() {
                MessageId::SessionComposerQueuePlaceholder
            } else {
                MessageId::SessionComposerPlaceholder
            },
            &[],
        )
    }
}

#[cfg(target_os = "macos")]
fn decode_event(name: &str, data: &serde_json::Value) -> Option<SourceEditorEvent> {
    match name {
        "send" => serde_json::from_value(data.clone())
            .ok()
            .map(SourceEditorEvent::Send),
        "editor" => serde_json::from_value(data.clone())
            .ok()
            .map(SourceEditorEvent::Editor),
        "measure" => serde_json::from_value(data.clone())
            .ok()
            .map(SourceEditorEvent::Measure),
        "attachmentPaste" => serde_json::from_value(data.clone())
            .ok()
            .map(SourceEditorEvent::AttachmentPaste),
        "completion" => serde_json::from_value(data.clone())
            .ok()
            .map(SourceEditorEvent::Completion),
        _ => None,
    }
}

pub(super) fn native_textarea_height(total: f32) -> f32 {
    if !total.is_finite() {
        return COMPOSER_LINE_MIN - COMPOSER_NATIVE_TOP;
    }
    (total - COMPOSER_NATIVE_TOP).max(0.0)
}

#[cfg(test)]
mod tests {
    //! The shared host preserves source custody; these are not AppKit/IME tests.
    use super::*;
    use crate::composer::{
        binding::{
            Binding,
            tests::{event, proposal},
        },
        protocol::{EditorSnapshot, EventKind, Selection},
    };

    #[test]
    fn ios_draft_echo_leaves_the_native_caret_and_range_alone() {
        let mut request = proposal("中🙂文").request;
        request.selection = None;
        assert_eq!(ios_selection_write(true, true, &request), None);
        let end = Some(Selection { anchor: 4, head: 4 });
        assert_eq!(ios_selection_write(false, true, &request), end);
        assert_eq!(ios_selection_write(true, false, &request), end);
        request.selection = Some(Selection { anchor: 1, head: 3 });
        assert_eq!(ios_selection_write(true, true, &request), request.selection);
    }

    #[test]
    fn a_keyless_source_still_requires_exact_correlated_native_adoption() {
        let mut binding = Binding::new();
        let mut original = proposal("pre-workspace 🧑‍💻 draft");
        original.source.key = None;
        original.observed_context = None;
        binding.propose(original, false).unwrap();
        let original = binding.proposal().unwrap();
        assert!(!binding.ready(&original.source));
        let adopted = event(&original);
        let Some(SourceEditorEvent::Editor(adopted)) =
            decode_event("editor", &serde_json::to_value(adopted).unwrap())
        else {
            panic!("native event lost the keyless source")
        };
        assert_eq!(adopted.source.as_ref().unwrap().key, None);
        assert_eq!(binding.receive(&adopted).adopted, Some(original.clone()));
        assert!(binding.ready(&original.source));

        let mut next = original.clone();
        next.source.restoration += 1;
        binding.propose(next, false).unwrap();
        let next = binding.proposal().unwrap();
        assert!(binding.receive(&adopted).adopted.is_none());
        assert!(!binding.ready(&next.source));
        assert_eq!(binding.receive(&event(&next)).adopted, Some(next.clone()));
        assert!(binding.ready(&next.source));
    }

    #[test]
    fn typed_native_observations_keep_marked_text_utf16_and_attachment_occurrences() {
        let mut original = proposal("中😀");
        original.source.key = None;
        let current = EditorSnapshot {
            text: "中😀".into(),
            selection: Selection { anchor: 1, head: 3 },
            editable: true,
        };
        let input = EditorEvent {
            kind: EventKind::Changed,
            request_id: Some(19),
            current: current.clone(),
            source: Some(original.source.clone()),
            authority_request: Some(31),
            marked: true,
        };
        let Some(SourceEditorEvent::Editor(observed)) =
            decode_event("editor", &serde_json::to_value(&input).unwrap())
        else {
            panic!("expected editor observation")
        };
        assert!(observed.marked);
        assert_eq!(observed.current, current);
        assert_eq!(observed.source, input.source);
        assert_eq!(observed.authority_request, Some(31));
        let paste = AttachmentPaste {
            proposal: original.clone(),
            snapshot: current,
            files: vec!["/same.txt".into(), "/same.txt".into()],
            image: Some("data:image/png;base64,unchanged".into()),
            failure: None,
        };
        let Some(SourceEditorEvent::AttachmentPaste(observed)) =
            decode_event("attachmentPaste", &serde_json::to_value(&paste).unwrap())
        else {
            panic!("expected attachment observation")
        };
        assert_eq!(observed.proposal, original);
        assert_eq!(observed.files, paste.files);
        assert_eq!(observed.image, paste.image);
    }

    #[test]
    fn malformed_or_unrelated_native_messages_do_not_synthesize_editor_authority() {
        for name in [
            "editor",
            "measure",
            "attachmentPaste",
            "completion",
            "unknown",
            "focused",
        ] {
            assert!(decode_event(name, &serde_json::Value::Null).is_none());
        }
        assert!(decode_event("editor", &serde_json::json!({"text": "not an adoption"})).is_none());
    }
}
