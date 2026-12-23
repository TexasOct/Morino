//! Replace the host, not the editor: mount Octarium's Composer in a GPUI NativeView.
use std::{cell::RefCell, ptr::NonNull, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use nsh_platform_gpui::{
    App, AppOptions, AppView, Components, NativeComponent, Root,
    gpui::{self, AppContext as _, Focusable as _, IntoElement as _},
};
use objc2::{msg_send, rc::Retained};
use objc2_app_kit::{
    NSEventModifierFlags, NSResponder, NSScrollView, NSTextInputClient, NSTextView,
};
use objc2_foundation::{NSPoint, NSRange, NSString};
use octarium_client::nsh::native::{NativeView, composer};
use octarium_domain::session::DraftMode;
use octarium_ui_sessions::composer::{
    binding::{Binding, Proposal, Source},
    protocol::{EditorEvent, EditorRequest, Selection},
};
use serde_json::Value;

use super::nsh_probe::{
    appkit_click_at_window_point, appkit_ime, appkit_key, appkit_key_equivalent, appkit_mark,
};

struct Composer {
    // Drop the native attachment before releasing the retained editor.
    attachment: Option<gpui::NativeView>,
    editor: Box<dyn NativeView>,
}

impl NativeComponent for Composer {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<gpui::AnyElement> {
        let native = self.attachment.get_or_insert_with(|| {
            let root = self.editor.view();
            // SAFETY: each component owns one unparented AppKit root on the main thread.
            // GPUI retains it and places it in the NSH slot for the attachment's lifetime.
            unsafe { gpui::NativeView::new(NonNull::from(&*root).cast(), window, cx) }
                .expect("attach Composer NativeView")
        });
        Some(native.clone().into_any_element())
    }

    fn set_prop(
        &mut self,
        name: &str,
        value: Option<&Value>,
        _: &mut gpui::Window,
        _: &mut gpui::App,
    ) {
        self.editor.set_prop(name, value);
    }

    fn command(&mut self, name: &str, args: &Value, window: &mut gpui::Window, cx: &mut gpui::App) {
        if name == "restoreFocus" {
            let Some(native) = &self.attachment else {
                return;
            };
            window.focus(&native.focus_handle(cx), cx);
        }
        self.editor.command(name, args);
    }
}

fn proposal() -> Proposal {
    Proposal {
        request: EditorRequest {
            text: "draft".into(),
            selection: Some(Selection { anchor: 5, head: 5 }),
            editable: true,
            ..Default::default()
        },
        source: Source {
            key: None,
            slot: DraftMode::Prompt,
            binding: 11,
            restoration: 1,
        },
        authority_request: 13,
        observed_context: None,
        predecessor: None,
    }
}

fn draft_binding() -> Binding {
    let mut binding = Binding::new();
    binding.propose(proposal(), false).unwrap();
    binding
}

struct Fixture;
impl Component for Fixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        view().size_full().relative().child(
            view()
                .absolute()
                .left(px(24.))
                .top(px(24.))
                .w(px(280.))
                .h(px(120.))
                .rounded(px(12.))
                .overflow_hidden()
                .child(
                    native(composer::NATIVE_COMPONENT)
                        .w_full()
                        .h_full()
                        .prop("proposal", || {
                            serde_json::to_value(draft_binding().proposal().unwrap()).unwrap()
                        })
                        .prop("sendShortcut", || "cmd-enter".to_string()),
                ),
        )
    }
}

#[derive(Default)]
struct Observed {
    view: Option<Retained<NSTextView>>,
    events: Vec<EditorEvent>,
    sends: usize,
}

fn components(observed: Rc<RefCell<Observed>>) -> Components {
    let components = Components::default();
    components.register(
        composer::NATIVE_COMPONENT,
        Rc::new(move |context| {
            let out = observed.clone();
            let editor = composer::native_host(move |name, value| {
                if name == "editor" {
                    out.borrow_mut()
                        .events
                        .push(serde_json::from_value(value.clone()).unwrap());
                }
                if name == "send" {
                    out.borrow_mut().sends += 1;
                }
                context.emit(name, value);
            });
            let scroll = editor
                .view()
                .downcast::<NSScrollView>()
                .expect("Composer root scroll view");
            let text = scroll
                .documentView()
                .expect("Composer document view")
                .downcast::<NSTextView>()
                .expect("Composer text view");
            observed.borrow_mut().view = Some(text);
            Box::new(Composer {
                attachment: None,
                editor,
            })
        }),
    );
    components
}

fn type_into(editor: &NSTextView) {
    let window = editor.window().expect("mounted Composer");
    let bounds = editor.bounds();
    let y = if editor.isFlipped() {
        bounds.origin.y + 14.
    } else {
        bounds.origin.y + bounds.size.height - 14.
    };
    // Click beyond the end of the line to set the insertion point after "draft".
    let location = editor.convertPoint_toView(NSPoint::new(bounds.origin.x + 140., y), None);
    appkit_click_at_window_point(&window, location);
    let responder: &NSResponder = editor;
    if !window
        .firstResponder()
        .is_some_and(|r| std::ptr::eq(&*r, responder))
    {
        let described = window.firstResponder().map(|r| {
            // SAFETY: the responder is a live NSObject on this thread.
            let text: Retained<NSString> = unsafe { msg_send![&*r, description] };
            text.to_string()
        });
        eprintln!(
            "Composer click did not reach the NativeView editor: responder={described:?} point={location:?} window={:?} key={} active={}",
            window.windowNumber(),
            window.isKeyWindow(),
            window.isMainWindow(),
        );
        std::process::exit(1);
    }
    appkit_key(&window, "x", 7);
    assert_eq!(editor.string().to_string(), "draftx");
    appkit_ime(&window, "ni", "你");
    assert_eq!(editor.string().to_string(), "draftx你");
    assert!(!editor.hasMarkedText());
}

/// The shortcuts a native editor owns, sent as real AppKit key equivalents:
/// the window's routing answers before the menu or `keyDown:` see them.
fn shortcuts(editor: &NSTextView, observed: &Rc<RefCell<Observed>>) {
    let window = editor.window().expect("mounted Composer");
    // Cmd+A selects the draft instead of falling through to GPUI's text.
    appkit_key_equivalent(&window, "a", 0, NSEventModifierFlags::empty());
    let all = editor.string().length();
    assert_eq!(
        editor.selectedRange(),
        NSRange::new(0, all),
        "Cmd+A must select the composer's own text"
    );
    let end = NSRange::new(all, 0);
    editor.setSelectedRange(end);
    // Cmd+Enter sends through the editor's own shortcut, never a newline.
    appkit_key_equivalent(&window, "\r", 36, NSEventModifierFlags::empty());
    assert_eq!(observed.borrow().sends, 1, "Cmd+Enter must send the draft");
    assert_eq!(editor.string().to_string(), "draftx你");
    // An active input method keeps the shortcut: sending would commit the
    // marked text as typed (raw pinyin), never the chosen characters.
    appkit_mark(&window, "ni");
    assert!(editor.hasMarkedText(), "composition must be active");
    appkit_key_equivalent(&window, "\r", 36, NSEventModifierFlags::empty());
    assert!(
        editor.hasMarkedText(),
        "Cmd+Enter must not end the composition"
    );
    assert_eq!(
        observed.borrow().sends,
        1,
        "Cmd+Enter must not send a pending composition"
    );
    appkit_ime(&window, "ni", "你");
    assert!(!editor.hasMarkedText());
    assert_eq!(editor.string().to_string(), "draftx你你");
    let end = NSRange::new(editor.string().length(), 0);
    editor.setSelectedRange(end);
    appkit_key_equivalent(&window, "\r", 36, NSEventModifierFlags::empty());
    assert_eq!(
        observed.borrow().sends,
        2,
        "Cmd+Enter sends once the composition is committed"
    );
    assert_eq!(editor.string().to_string(), "draftx你你");
    // Cmd+A ends the composition and selects all: it must not swallow the
    // marked text as raw letters either, but it does commit it as typed, so
    // the draft keeps what the editor showed.
    appkit_mark(&window, "hao");
    assert!(editor.hasMarkedText());
    appkit_key_equivalent(&window, "a", 0, NSEventModifierFlags::empty());
    assert!(!editor.hasMarkedText(), "Cmd+A must end the composition");
    assert_eq!(editor.string().to_string(), "draftx你你hao");
    assert_eq!(
        editor.selectedRange(),
        NSRange::new(0, editor.string().length()),
        "Cmd+A after a composition selects all"
    );
}

fn check_events(events: &[EditorEvent]) {
    let mut binding = draft_binding();
    let adopted = binding.proposal().unwrap();
    // AppKit may report both text and selection changes for a single edit.
    let routed = events.iter().map(|event| binding.receive(event));
    let mut saw_adoption = false;
    let mut edits = Vec::new();
    for effect in routed {
        saw_adoption |= effect.adopted.as_ref() == Some(&adopted);
        if let Some((source, text)) = effect.edit {
            assert_eq!(source, adopted.source);
            edits.push(text);
        }
    }
    assert!(saw_adoption, "the binding must accept the native adoption");
    assert_eq!(
        edits,
        ["draftx", "draftx你"],
        "the binding must deliver one edit per commit"
    );
}

pub(super) fn run() {
    gpui_platform::application().run(|cx| {
        cx.set_activation_policy(gpui::ActivationPolicy::Regular);
        cx.activate(true);
        let observed = Rc::new(RefCell::new(Observed::default()));
        let components = components(observed.clone());
        let opened = cx.open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(gpui::px(40.), gpui::px(40.)),
                        gpui::size(gpui::px(360.), gpui::px(240.)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    cx.new(|cx| {
                        let view = AppView::new(
                            AppOptions {
                                components,
                                ..Default::default()
                            },
                            window,
                            cx,
                        );
                        view.load(App::Rust(Root::new::<Fixture>(|| ())));
                        view
                    })
                },
        );
        let window = cx.foreground_executor().block_on(opened).unwrap();
        cx.spawn(async move |cx| {
            let mut editor = None;
            for _ in 0..120 {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                if let Some(view) = observed.borrow().view.as_ref()
                    && view.isEditable()
                    && view.window().is_some()
                    && view.visibleRect().size.width > 150.
                    && view.visibleRect().size.height > 20.
                {
                    editor = Some(view.clone());
                    break;
                }
            }
            let editor =
                editor.expect("editable Composer must be visible in a nonzero NativeView slot");
            let win = editor.window().unwrap();
            win.makeKeyAndOrderFront(None);
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            assert!(win.isKeyWindow(), "probe window is not key");
            type_into(&editor);
            check_events(&observed.borrow().events);
            shortcuts(&editor, &observed);
            println!("Composer NativeView: draft adoption, click, typing, IME commit and shortcuts passed");
            window
                .update(cx, |_, window, cx| {
                    window.remove_window();
                    cx.quit();
                })
                .unwrap();
        })
        .detach();
    });
}
