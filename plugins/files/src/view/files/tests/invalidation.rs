//! Real retained tree: composition changes admission, not its content projection.
use super::*;

#[test]
fn composition_and_unchanged_publications_do_not_rebuild_tree_rows() {
    let mut ui = Mounted::new();
    ROW_PROJECTIONS.set(0);
    for composing in [true, false, true, false] {
        ui.update(move |model| model.update(|m| m.composing = composing));
    }
    ui.update(|model| model.update(|_| {}));
    assert_eq!(
        ROW_PROJECTIONS.replace(0),
        0,
        "composition-only publications rebuilt file rows"
    );
    ui.update(|model| {
        model.update(|m| m.files.tree.as_mut().unwrap().children[0].name = "renamed".into())
    });
    assert_eq!(ROW_PROJECTIONS.replace(0), 1);
    assert!(ui.has("renamed"));
    ui.update(|model| model.update(|m| m.request += 1));
    assert!(!ui.has("renamed"), "stale scope must immediately disappear");
    ui.update(|model| model.update(|m| m.request -= 1));
    assert!(ui.has("renamed"));
}

#[test]
fn retained_tree_keeps_live_admission_and_replaces_same_content_under_new_scope() {
    let mut ui = Mounted::new();
    let folder = ui.target("Toggle directory src");
    let original_scope = Rc::new(RefCell::new(None));
    let original = original_scope.clone();
    ui.update(move |model| model.with(|m| *original.borrow_mut() = m.files.scope.clone()));
    let original_scope = original_scope.borrow_mut().take().unwrap();
    assert!(!ui.accessibility[&folder].state.disabled);
    ROW_PROJECTIONS.set(0);
    ui.update(|model| model.update(|m| m.composing = true));
    assert!(ui.accessibility[&folder].state.disabled);
    // Even a retained handler invoked directly cannot gain authority from the
    // memoized tree content while the real model says composition is active.
    ui.press(folder);
    assert!(INTENTS.with(|intents| intents.borrow().is_empty()));
    ui.update(|model| model.update(|m| m.composing = false));
    assert!(!ui.accessibility[&folder].state.disabled);
    assert_eq!(ROW_PROJECTIONS.replace(0), 0);

    ui.update(|model| model.update(|m| m.files.scope.as_mut().unwrap().incarnation += 1));
    assert_eq!(
        ROW_PROJECTIONS.replace(0),
        1,
        "equal tree under a new source is not the old tree"
    );
    let replacement = ui.target("Toggle directory src");
    assert_ne!(
        replacement, folder,
        "the full scope belongs in retained row identity"
    );
    ui.press(replacement);
    let intent = INTENTS.with(|intents| intents.borrow_mut().pop().unwrap());
    assert_eq!(intent.scope.incarnation, original_scope.incarnation + 1);
    assert_eq!(intent.scope.workspace, original_scope.workspace);

    // An unchanged published tree still disappears on a workspace withdrawal.
    ui.update(|model| model.update(|m| m.selected = None));
    assert!(!ui.has("src"));
    assert_eq!(ROW_PROJECTIONS.replace(0), 0);
    let workspace = original_scope.workspace;
    ui.update(move |model| model.update(|m| m.selected = Some(workspace)));
    assert!(ui.has("src"));
    assert_eq!(ROW_PROJECTIONS.replace(0), 1);
}
